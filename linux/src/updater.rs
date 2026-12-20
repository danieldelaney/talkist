// Opt-in updater for native `.deb` and `.rpm` installs.
//
// Checks a minisign-verified manifest once per day and exposes a manual
// "Update to X.Y.Z" row in the tray menu. Installing requires the user to click
// the row and approve Polkit's graphical password prompt via PackageKit D-Bus
// (`interactive=true`). Flatpak updates are managed by Flatpak/Flathub instead.
use crate::state::App;
use anyhow::{anyhow, Context, Result};
use futures_util::future::{select, Either};
use futures_util::StreamExt;
use minisign_verify::{PublicKey, Signature};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::io::{BufWriter, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;
use zbus::proxy;
use zbus::zvariant::OwnedObjectPath;

const DEB_MANIFEST_URL: &str =
    "https://github.com/danieldelaney/talkist/releases/latest/download/update.json";
const DEB_SIGNATURE_URL: &str =
    "https://github.com/danieldelaney/talkist/releases/latest/download/update.json.minisig";
const DEB_ARM64_MANIFEST_URL: &str =
    "https://github.com/danieldelaney/talkist/releases/latest/download/update-arm64.json";
const DEB_ARM64_SIGNATURE_URL: &str =
    "https://github.com/danieldelaney/talkist/releases/latest/download/update-arm64.json.minisig";
const RPM_X86_64_MANIFEST_URL: &str =
    "https://github.com/danieldelaney/talkist/releases/latest/download/update-rpm.json";
const RPM_X86_64_SIGNATURE_URL: &str =
    "https://github.com/danieldelaney/talkist/releases/latest/download/update-rpm.json.minisig";
const RPM_AARCH64_MANIFEST_URL: &str =
    "https://github.com/danieldelaney/talkist/releases/latest/download/update-rpm-aarch64.json";
const RPM_AARCH64_SIGNATURE_URL: &str =
    "https://github.com/danieldelaney/talkist/releases/latest/download/update-rpm-aarch64.json.minisig";
const PUBLIC_KEY: &str = "RWTQDdQS8ZXehztOCrKTWpM0dKGPzAUzfLlMJ7lZNEhWS0VPSqNuf+UW";
const ALLOWED_URL_PREFIX: &str = "https://github.com/danieldelaney/talkist/releases/download/";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PackageFormat {
    Deb,
    Rpm,
}

impl PackageFormat {
    fn manifest_url(self) -> &'static str {
        match (self, std::env::consts::ARCH) {
            (PackageFormat::Deb, "aarch64") => DEB_ARM64_MANIFEST_URL,
            (PackageFormat::Deb, _) => DEB_MANIFEST_URL,
            (PackageFormat::Rpm, "aarch64") => RPM_AARCH64_MANIFEST_URL,
            (PackageFormat::Rpm, _) => RPM_X86_64_MANIFEST_URL,
        }
    }

    fn signature_url(self) -> &'static str {
        match (self, std::env::consts::ARCH) {
            (PackageFormat::Deb, "aarch64") => DEB_ARM64_SIGNATURE_URL,
            (PackageFormat::Deb, _) => DEB_SIGNATURE_URL,
            (PackageFormat::Rpm, "aarch64") => RPM_AARCH64_SIGNATURE_URL,
            (PackageFormat::Rpm, _) => RPM_X86_64_SIGNATURE_URL,
        }
    }

    fn architecture(self) -> &'static str {
        match (self, std::env::consts::ARCH) {
            (PackageFormat::Deb, "x86_64") => "amd64",
            (PackageFormat::Deb, "aarch64") => "arm64",
            (PackageFormat::Deb, other) => other,
            (PackageFormat::Rpm, other) => other,
        }
    }
}

fn host_format() -> PackageFormat {
    let installed_with_rpm = Command::new("rpm")
        .args(["-q", "--qf", "%{VERSION}", "talkist"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if installed_with_rpm {
        return PackageFormat::Rpm;
    }
    let installed_with_deb = Command::new("dpkg-query")
        .args(["-W", "-f=${Version}", "talkist"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if installed_with_deb {
        return PackageFormat::Deb;
    }
    if Path::new("/usr/bin/dpkg").exists() {
        PackageFormat::Deb
    } else {
        PackageFormat::Rpm
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateManifest {
    pub version: String,
    pub package: String,
    pub architecture: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

pub fn spawn_checks(app: Arc<App>) {
    if crate::portal::is_flatpak() {
        return;
    }
    std::thread::Builder::new()
        .name("update-check".into())
        .spawn(move || loop {
            if let Ok(Some(update)) = check() {
                app.set_update_available(update);
            }
            std::thread::sleep(Duration::from_secs(24 * 60 * 60));
        })
        .expect("failed to spawn update checker thread");
}

fn check() -> Result<Option<UpdateManifest>> {
    let format = host_format();
    let (manifest_url, signature_url) = match std::env::var("TALKIST_UPDATE_MANIFEST_URL")
        .ok()
        .filter(|s| !s.is_empty())
    {
        Some(url) => {
            let sig = format!("{url}.minisig");
            (url, sig)
        }
        None => (
            format.manifest_url().to_string(),
            format.signature_url().to_string(),
        ),
    };
    let manifest_bytes = fetch_small(&manifest_url, 64 * 1024)?;
    let signature_text = String::from_utf8(fetch_small(&signature_url, 16 * 1024)?)?;
    verify_and_parse_manifest(
        &manifest_bytes,
        &signature_text,
        PUBLIC_KEY,
        format.architecture(),
        env!("CARGO_PKG_VERSION"),
    )
}

fn verify_and_parse_manifest(
    manifest_bytes: &[u8],
    signature_text: &str,
    public_key: &str,
    expected_arch: &str,
    current_version: &str,
) -> Result<Option<UpdateManifest>> {
    let key = PublicKey::from_base64(public_key).map_err(|e| anyhow!("invalid update key: {e}"))?;
    let signature =
        Signature::decode(signature_text).map_err(|e| anyhow!("invalid signature: {e}"))?;
    key.verify(manifest_bytes, &signature, false)
        .map_err(|e| anyhow!("update signature failed: {e}"))?;

    let manifest: UpdateManifest = serde_json::from_slice(manifest_bytes)?;
    validate_manifest(&manifest, expected_arch, current_version)
}

fn validate_manifest(
    manifest: &UpdateManifest,
    expected_arch: &str,
    current_version: &str,
) -> Result<Option<UpdateManifest>> {
    if manifest.package != "talkist" || manifest.architecture != expected_arch {
        return Err(anyhow!("update manifest targets another package"));
    }
    if !manifest.url.starts_with(ALLOWED_URL_PREFIX) {
        return Err(anyhow!("update manifest has an unexpected URL"));
    }
    let available = Version::parse(&manifest.version)?;
    let current = Version::parse(current_version)?;
    Ok((available > current).then(|| manifest.clone()))
}

fn fetch_small(url: &str, limit: usize) -> Result<Vec<u8>> {
    let response = ureq::get(url).timeout(Duration::from_secs(10)).call()?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(anyhow!("update metadata is too large"));
    }
    Ok(bytes)
}

pub fn start_install(app: Arc<App>) {
    let Some(manifest) = app.begin_update_install() else {
        return;
    };
    std::thread::Builder::new()
        .name("update-install".into())
        .spawn(move || {
            if let Err(error) = download_and_install(&app, &manifest) {
                eprintln!("update failed: {error:#}");
                app.fail_update_install(&manifest.version);
            }
        })
        .expect("failed to spawn update installer thread");
}

fn download_and_install(app: &Arc<App>, manifest: &UpdateManifest) -> Result<()> {
    let format = manifest_format(manifest);
    let dir = dirs::cache_dir()
        .context("cannot find cache directory")?
        .join("talkist");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(match format {
        PackageFormat::Deb => format!("talkist_{}_{}.deb", manifest.version, manifest.architecture),
        PackageFormat::Rpm => format!("talkist-{}-1.{}.rpm", manifest.version, manifest.architecture),
    });

    let response = ureq::get(&manifest.url)
        .timeout(Duration::from_secs(30))
        .call()?;
    let mut reader = response.into_reader();
    let mut file = BufWriter::new(std::fs::File::create(&path)?);
    let mut hasher = Sha256::new();
    let mut written = 0u64;
    let mut last_pct: i64 = -1;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        written += n as u64;
        if written > manifest.size {
            let _ = std::fs::remove_file(&path);
            return Err(anyhow!("update exceeded expected size"));
        }
        file.write_all(&buffer[..n])?;
        hasher.update(&buffer[..n]);
        if manifest.size > 0 {
            let pct = (written * 100 / manifest.size) as i64;
            if pct != last_pct {
                last_pct = pct;
                app.set_update_status(format!("Downloading {pct}%"), false);
            }
        }
    }
    file.flush()?;
    if written != manifest.size || format!("{:x}", hasher.finalize()) != manifest.sha256 {
        let _ = std::fs::remove_file(&path);
        return Err(anyhow!("downloaded update failed verification"));
    }

    verify_package(&path, manifest, format)?;
    app.set_update_status("Installing…".into(), false);
    install_with_packagekit(&path)?;

    let installed = match format {
        PackageFormat::Deb => Command::new("dpkg-query")
            .args(["-W", "-f=${Version}", "talkist"])
            .output()?,
        PackageFormat::Rpm => Command::new("rpm")
            .args(["-q", "--qf", "%{VERSION}", "talkist"])
            .output()?,
    };
    if String::from_utf8_lossy(&installed.stdout).trim() != manifest.version {
        return Err(anyhow!("installed version could not be verified"));
    }
    let _ = std::fs::remove_file(path);

    // Schedule an in-place `exec` relaunch on the main thread after GTK exits
    // and the single-instance socket is removed. On Linux, `/proc/self/exe`
    // gains a ` (deleted)` suffix once rpm/dpkg replaces the binary on disk, so
    // strip it before relaunching.
    let current = std::env::current_exe().ok();
    let exe = resolve_relaunch_path(current.as_deref(), Path::new("/usr/bin/talkist"));
    app.request_restart(exe);
    Ok(())
}

fn strip_deleted_suffix(path: &Path) -> PathBuf {
    const DELETED_SUFFIX: &[u8] = b" (deleted)";
    let bytes = path.as_os_str().as_bytes();
    match bytes.strip_suffix(DELETED_SUFFIX) {
        Some(stripped) => PathBuf::from(OsString::from_vec(stripped.to_vec())),
        None => path.to_path_buf(),
    }
}

fn resolve_relaunch_path(current_exe: Option<&Path>, system_bin: &Path) -> PathBuf {
    if let Some(exe) = current_exe {
        let cleaned = strip_deleted_suffix(exe);
        if cleaned != exe && cleaned.exists() {
            return cleaned;
        }
    }
    if system_bin.exists() {
        return system_bin.to_path_buf();
    }
    current_exe
        .map(strip_deleted_suffix)
        .unwrap_or_else(|| system_bin.to_path_buf())
}

fn manifest_format(manifest: &UpdateManifest) -> PackageFormat {
    if manifest.url.ends_with(".rpm") {
        PackageFormat::Rpm
    } else {
        PackageFormat::Deb
    }
}

fn verify_package(path: &Path, manifest: &UpdateManifest, format: PackageFormat) -> Result<()> {
    match format {
        PackageFormat::Deb => verify_deb(path, manifest),
        PackageFormat::Rpm => verify_rpm(path, manifest),
    }
}

fn verify_deb(path: &Path, manifest: &UpdateManifest) -> Result<()> {
    for (field, expected) in [
        ("Package", manifest.package.as_str()),
        ("Version", manifest.version.as_str()),
        ("Architecture", manifest.architecture.as_str()),
    ] {
        let output = Command::new("dpkg-deb")
            .args(["--field"])
            .arg(path)
            .arg(field)
            .output()?;
        if !output.status.success() || String::from_utf8_lossy(&output.stdout).trim() != expected {
            return Err(anyhow!("update has incorrect {field}"));
        }
    }
    Ok(())
}

fn verify_rpm(path: &Path, manifest: &UpdateManifest) -> Result<()> {
    let output = Command::new("rpm")
        .args(["-qp", "--qf", "%{NAME} %{VERSION} %{ARCH}"])
        .arg(path)
        .output()?;
    let expected = format!(
        "{} {} {}",
        manifest.package, manifest.version, manifest.architecture
    );
    if !output.status.success() || String::from_utf8_lossy(&output.stdout).trim() != expected {
        return Err(anyhow!("update has incorrect rpm metadata"));
    }
    Ok(())
}

/// Install a local `.deb` or `.rpm` via PackageKit's D-Bus API with
/// `interactive=true` so Polkit triggers the desktop's graphical password
/// prompt (never `pkcon -y`, which implies `--noninteractive` and fails auth).
fn install_with_packagekit(path: &Path) -> Result<()> {
    const PK_EXIT_SUCCESS: u32 = 1;
    const PK_TRANSACTION_FLAG_NONE: u64 = 0;

    #[proxy(
        interface = "org.freedesktop.PackageKit",
        default_service = "org.freedesktop.PackageKit",
        default_path = "/org/freedesktop/PackageKit"
    )]
    trait PackageKit {
        fn create_transaction(&self) -> zbus::Result<OwnedObjectPath>;
    }

    #[proxy(
        interface = "org.freedesktop.PackageKit.Transaction",
        default_service = "org.freedesktop.PackageKit"
    )]
    trait PackageKitTransaction {
        fn set_hints(&self, hints: &[&str]) -> zbus::Result<()>;
        fn install_files(&self, transaction_flags: u64, full_paths: &[&str]) -> zbus::Result<()>;

        #[zbus(signal)]
        fn error_code(&self, code: u32, details: String) -> zbus::Result<()>;

        #[zbus(signal)]
        fn finished(&self, exit: u32, runtime: u32) -> zbus::Result<()>;
    }

    let path_str = path
        .to_str()
        .context("update package path is not valid UTF-8")?;

    async_io::block_on(async {
        let conn = zbus::Connection::system()
            .await
            .context("cannot connect to system bus for PackageKit")?;
        let pk = PackageKitProxy::new(&conn)
            .await
            .context("PackageKit is unavailable")?;
        let tx_path = pk
            .create_transaction()
            .await
            .context("PackageKit CreateTransaction failed")?;
        let tx = PackageKitTransactionProxy::builder(&conn)
            .path(tx_path)?
            .build()
            .await?;

        tx.set_hints(&["interactive=true"])
            .await
            .context("PackageKit SetHints failed")?;

        let mut errors = tx.receive_error_code().await?;
        let mut finished = tx.receive_finished().await?;

        tx.install_files(PK_TRANSACTION_FLAG_NONE, &[path_str])
            .await
            .context("PackageKit InstallFiles failed")?;

        let mut last_error: Option<(u32, String)> = None;
        loop {
            match select(Box::pin(finished.next()), Box::pin(errors.next())).await {
                Either::Left((Some(sig), _)) => {
                    let args = sig.args()?;
                    if args.exit == PK_EXIT_SUCCESS {
                        return Ok(());
                    }
                    if let Some((code, details)) = last_error {
                        return Err(anyhow!(
                            "PackageKit install failed (exit {}, error {code}): {details}",
                            args.exit
                        ));
                    }
                    return Err(anyhow!(
                        "PackageKit did not install the update (exit {})",
                        args.exit
                    ));
                }
                Either::Left((None, _)) => {
                    return Err(anyhow!("PackageKit transaction stream ended unexpectedly"));
                }
                Either::Right((Some(sig), _)) => {
                    if let Ok(args) = sig.args() {
                        eprintln!("PackageKit error {}: {}", args.code, args.details);
                        last_error = Some((args.code, args.details));
                    }
                }
                Either::Right((None, _)) => {
                    if let Some(sig) = finished.next().await {
                        let args = sig.args()?;
                        if args.exit == PK_EXIT_SUCCESS {
                            return Ok(());
                        }
                        if let Some((code, details)) = last_error {
                            return Err(anyhow!(
                                "PackageKit install failed (exit {}, error {code}): {details}",
                                args.exit
                            ));
                        }
                        return Err(anyhow!(
                            "PackageKit did not install the update (exit {})",
                            args.exit
                        ));
                    }
                    return Err(anyhow!("PackageKit transaction stream ended unexpectedly"));
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_manifest(version: &str, url: &str) -> UpdateManifest {
        UpdateManifest {
            version: version.into(),
            package: "talkist".into(),
            architecture: "aarch64".into(),
            url: url.into(),
            size: 1234,
            sha256: "deadbeef".into(),
        }
    }

    #[test]
    fn validates_version_arch_and_url() {
        let valid = sample_manifest(
            "1.1.0",
            "https://github.com/danieldelaney/talkist/releases/download/v1.1.0/talkist-1.1.0-1.aarch64.rpm",
        );
        assert_eq!(
            validate_manifest(&valid, "aarch64", "1.0.0").unwrap(),
            Some(valid.clone())
        );
        assert_eq!(validate_manifest(&valid, "aarch64", "1.1.0").unwrap(), None);
        assert_eq!(validate_manifest(&valid, "aarch64", "1.2.0").unwrap(), None);
        assert!(validate_manifest(&valid, "x86_64", "1.0.0").is_err());

        let bad_url = sample_manifest("1.1.0", "https://evil.example/talkist.rpm");
        assert!(validate_manifest(&bad_url, "aarch64", "1.0.0").is_err());
    }

    #[test]
    fn rejects_invalid_minisign_signature() {
        let bytes = br#"{"version":"1.1.0","package":"talkist","architecture":"aarch64","url":"https://github.com/danieldelaney/talkist/releases/download/v1.1.0/a.rpm","size":1,"sha256":"00"}"#;
        assert!(verify_and_parse_manifest(bytes, "not a signature", PUBLIC_KEY, "aarch64", "1.0.0").is_err());
    }

    #[test]
    fn strips_linux_deleted_suffix_from_current_exe() {
        assert_eq!(
            strip_deleted_suffix(Path::new("/usr/bin/talkist (deleted)")),
            PathBuf::from("/usr/bin/talkist")
        );
        assert_eq!(
            strip_deleted_suffix(Path::new("/usr/bin/talkist")),
            PathBuf::from("/usr/bin/talkist")
        );
    }

    #[test]
    fn resolves_relaunch_path_after_package_replacement() {
        let dir = std::env::temp_dir().join(format!("talkist-relaunch-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let system_bin = dir.join("usr-bin-talkist");
        let custom_bin = dir.join("opt-talkist");
        let dev_bin = dir.join("target-talkist");
        std::fs::write(&system_bin, b"").unwrap();
        std::fs::write(&custom_bin, b"").unwrap();
        std::fs::write(&dev_bin, b"").unwrap();

        // Standard packaged install replaced in place by rpm/dpkg.
        let deleted_sys = PathBuf::from(format!("{} (deleted)", system_bin.display()));
        assert_eq!(
            resolve_relaunch_path(Some(&deleted_sys), &system_bin),
            system_bin
        );

        // Custom-prefix packaged install replaced in place.
        let deleted_custom = PathBuf::from(format!("{} (deleted)", custom_bin.display()));
        assert_eq!(
            resolve_relaunch_path(Some(&deleted_custom), &system_bin),
            custom_bin
        );

        // Unreplaced dev binary prefers the newly installed system binary.
        assert_eq!(
            resolve_relaunch_path(Some(&dev_bin), &system_bin),
            system_bin
        );

        // Missing current_exe falls back to system binary.
        assert_eq!(resolve_relaunch_path(None, &system_bin), system_bin);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
