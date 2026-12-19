// Speech model readiness check, resumable download, SHA-256 verification, and
// atomic extraction.
use anyhow::{anyhow, Context, Result};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, ErrorKind, Read, Write};
use std::path::Path;
use std::time::Duration;

const MODEL_URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2";
const MODEL_SHA256: &str = "1495e91b59d7fc53ddca91f3431758ec99f8fa253fdb0e1e851be0f72b14b0f9";
const MAX_ATTEMPTS: usize = 3;

pub fn model_ready(dir: &Path) -> bool {
    has_size(dir, "encoder.int8.onnx", 500 * 1024 * 1024)
        && has_size(dir, "decoder.int8.onnx", 1024 * 1024)
        && has_size(dir, "joiner.int8.onnx", 512 * 1024)
        && has_size(dir, "tokens.txt", 1024)
}

/// Resolve the model URL and mandatory expected SHA-256 digest.
fn resolve_source(
    custom_url: Option<String>,
    custom_sha: Option<String>,
) -> Result<(String, String)> {
    match custom_url.filter(|s| !s.trim().is_empty()) {
        Some(url) => {
            let sha = custom_sha
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    anyhow!("PARAKEET_MODEL_SHA256 must be set when PARAKEET_MODEL_URL is set")
                })?;
            Ok((url, sha.trim().to_ascii_lowercase()))
        }
        None => Ok((
            MODEL_URL.to_string(),
            custom_sha
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_else(|| MODEL_SHA256.to_string()),
        )),
    }
}

/// Downloads, verifies, and atomically extracts the speech model synchronously
/// on the calling thread. Resumes partial downloads with HTTP `Range` across
/// transient network failures.
pub fn download_and_extract<FProg, FStage>(
    dir: &Path,
    mut on_progress: FProg,
    mut on_stage: FStage,
) -> Result<()>
where
    FProg: FnMut(u8),
    FStage: FnMut(&str),
{
    let (url, expected_sha) = resolve_source(
        std::env::var("PARAKEET_MODEL_URL").ok(),
        std::env::var("PARAKEET_MODEL_SHA256").ok(),
    )?;
    let data_dir = dir.parent().context("model dir has no parent")?;
    let dir_name = dir.file_name().context("model dir has no name")?;
    std::fs::create_dir_all(data_dir)?;
    let part = data_dir.join("model.tar.bz2.part");

    download_resumable(&url, &part, &mut on_progress)?;

    on_stage("Verifying speech model…");
    let actual = sha256_file(&part)?;
    if actual != expected_sha {
        let _ = std::fs::remove_file(&part);
        return Err(anyhow!("downloaded model failed its checksum"));
    }

    on_stage("Extracting speech model…");
    let staging = data_dir.join(format!("model-extract-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;

    let extract_res = (|| -> Result<()> {
        let status = std::process::Command::new("tar")
            .args([
                "-xjf",
                &part.display().to_string(),
                "-C",
                &staging.display().to_string(),
            ])
            .status()
            .context("failed to run tar")?;
        if !status.success() {
            return Err(anyhow!("model extraction failed"));
        }
        let extracted = staging.join(dir_name);
        if !model_ready(&extracted) {
            return Err(anyhow!("archive did not contain the expected model files"));
        }
        let backup = data_dir.join(format!("model-old-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&backup);
        if dir.exists() {
            std::fs::rename(dir, &backup)?;
        }
        if let Err(e) = std::fs::rename(&extracted, dir) {
            if backup.exists() {
                let _ = std::fs::rename(&backup, dir);
            }
            return Err(e.into());
        }
        let _ = std::fs::remove_dir_all(&backup);
        Ok(())
    })();

    let _ = std::fs::remove_dir_all(&staging);
    let _ = std::fs::remove_file(&part);
    extract_res
}

fn download_resumable<FProg>(url: &str, part: &Path, on_progress: &mut FProg) -> Result<()>
where
    FProg: FnMut(u8),
{
    let mut last_err = None;
    let mut last_pct: i64 = -1;

    for attempt in 1..=MAX_ATTEMPTS {
        let existing = part.metadata().map(|m| m.len()).unwrap_or(0);
        match download_attempt(url, part, existing, &mut last_pct, on_progress) {
            Ok(()) => return Ok(()),
            Err(e) => {
                let msg = format!("{e:#}").to_ascii_lowercase();
                // Do not retry non-transient local failures like disk full.
                if msg.contains("no space left") || msg.contains("disk full") {
                    return Err(e);
                }
                eprintln!("model download attempt {attempt}/{MAX_ATTEMPTS} failed: {e:#}");
                last_err = Some(e);
                if attempt < MAX_ATTEMPTS {
                    std::thread::sleep(Duration::from_secs(attempt as u64 * 2));
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow!("download failed")))
}

fn download_attempt<FProg>(
    url: &str,
    part: &Path,
    existing: u64,
    last_pct: &mut i64,
    on_progress: &mut FProg,
) -> Result<()>
where
    FProg: FnMut(u8),
{
    let mut req = ureq::get(url).timeout(Duration::from_secs(60));
    if existing > 0 {
        req = req.set("Range", &format!("bytes={existing}-"));
    }

    let resp = match req.call() {
        Ok(r) => r,
        Err(ureq::Error::Status(416, _)) => {
            // Stale partial file larger than remote size; restart clean.
            let _ = std::fs::remove_file(part);
            return Err(anyhow!("download range reset"));
        }
        Err(e) => return Err(anyhow!("download failed: {e}")),
    };

    let status = resp.status();
    let resumed = status == 206 && existing > 0;
    let content_len: u64 = resp
        .header("Content-Length")
        .and_then(|h| h.parse().ok())
        .unwrap_or(0);
    let total = if resumed {
        parse_content_range_total(resp.header("Content-Range"))
            .unwrap_or_else(|| existing.saturating_add(content_len))
    } else {
        content_len
    };

    let file = if resumed {
        OpenOptions::new().append(true).open(part)?
    } else {
        File::create(part)?
    };
    let mut writer = BufWriter::new(file);
    let mut written = if resumed { existing } else { 0 };
    let mut reader = resp.into_reader();
    let mut buf = [0u8; 64 * 1024];

    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n])?;
        written += n as u64;
        if total > 0 {
            let pct = ((written * 100) / total).min(100) as i64;
            if pct != *last_pct {
                *last_pct = pct;
                on_progress(pct as u8);
            }
        }
    }
    writer.flush()?;

    // ureq's reader can end early without erroring when the connection drops
    // mid-stream; reject short transfers so the retry loop resumes cleanly.
    if total > 0 && written != total {
        return Err(anyhow!(
            "download incomplete: got {written} of {total} bytes"
        ));
    }
    Ok(())
}

fn parse_content_range_total(header: Option<&str>) -> Option<u64> {
    let (_, total) = header?.rsplit_once('/')?;
    total.trim().parse().ok()
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Condenses a model download/extraction error into a short UI-friendly label.
pub fn short_error(err: &anyhow::Error) -> String {
    for cause in err.chain() {
        if let Some(io_err) = cause.downcast_ref::<std::io::Error>() {
            if io_err.kind() == ErrorKind::TimedOut {
                return "Download timed out".into();
            }
            if io_err.raw_os_error() == Some(28) {
                return "Disk full".into();
            }
        }
    }

    let full = format!("{err:#}");
    let lower = full.to_ascii_lowercase();
    if lower.contains("checksum") || lower.contains("parakeet_model_sha256") {
        return "Checksum mismatch".into();
    }
    if lower.contains("extraction failed") || lower.contains("failed to run tar") {
        return "Extract failed".into();
    }
    if lower.contains("expected model files") || lower.contains("download incomplete") {
        return "Incomplete model".into();
    }
    if lower.contains("no space left") || lower.contains("disk full") {
        return "Disk full".into();
    }
    if lower.contains("timed out") || lower.contains("timeout") {
        return "Download timed out".into();
    }
    if lower.contains("network is unreachable")
        || lower.contains("no route to host")
        || lower.contains("temporary failure in name resolution")
    {
        return "Offline".into();
    }
    if lower.contains("dns")
        || lower.contains("failed to lookup")
        || lower.contains("connection refused")
        || lower.contains("cannot connect")
        || lower.contains("connect:")
    {
        return "Can’t reach server".into();
    }

    let first = full.lines().next().unwrap_or(&full).trim();
    if first.chars().count() > 44 {
        let prefix: String = first.chars().take(43).collect();
        format!("{prefix}…")
    } else {
        first.to_string()
    }
}

fn has_size(dir: &Path, name: &str, minimum: u64) -> bool {
    dir.join(name)
        .metadata()
        .map(|m| m.is_file() && m.len() >= minimum)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::{parse_content_range_total, resolve_source, short_error, MODEL_SHA256, MODEL_URL};
    use anyhow::anyhow;

    #[test]
    fn maps_common_errors() {
        assert_eq!(
            short_error(&anyhow!("downloaded model failed its checksum")),
            "Checksum mismatch"
        );
        assert_eq!(
            short_error(&anyhow!("model extraction failed")),
            "Extract failed"
        );
        assert_eq!(
            short_error(&anyhow!("archive did not contain the expected model files")),
            "Incomplete model"
        );
        assert_eq!(
            short_error(&anyhow!("download failed: Network is unreachable")),
            "Offline"
        );
        assert_eq!(
            short_error(&anyhow!("download failed: timed out reading body")),
            "Download timed out"
        );
        assert_eq!(
            short_error(&anyhow::Error::new(std::io::Error::from_raw_os_error(28))),
            "Disk full"
        );
    }

    #[test]
    fn custom_url_requires_sha256() {
        assert!(resolve_source(Some("https://example.com/m.tar.bz2".into()), None).is_err());
        assert!(resolve_source(Some("https://example.com/m.tar.bz2".into()), Some(" ".into())).is_err());

        let (url, sha) = resolve_source(
            Some("https://example.com/m.tar.bz2".into()),
            Some("ABCDEF".into()),
        )
        .unwrap();
        assert_eq!(url, "https://example.com/m.tar.bz2");
        assert_eq!(sha, "abcdef");

        let (def_url, def_sha) = resolve_source(None, None).unwrap();
        assert_eq!(def_url, MODEL_URL);
        assert_eq!(def_sha, MODEL_SHA256);
    }

    #[test]
    fn parses_content_range_totals() {
        assert_eq!(parse_content_range_total(Some("bytes 100-199/500")), Some(500));
        assert_eq!(parse_content_range_total(Some("bytes 0-10/*")), None);
        assert_eq!(parse_content_range_total(None), None);
    }
}
