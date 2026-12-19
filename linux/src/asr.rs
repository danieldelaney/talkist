// Offline Parakeet decode worker. One thread owns the recognizer; utterances
// arrive as 16 kHz mono f32 buffers and get inserted at the cursor.
use crate::paste;
use anyhow::{Context, Result};
use sherpa_onnx::{OfflineRecognizer, OfflineRecognizerConfig};
use std::path::PathBuf;
use std::sync::mpsc::{sync_channel, SyncSender};

/// Bounded FIFO depth so rapid back-to-back dictations queue cleanly instead
/// of silently dropping while the previous utterance finishes decoding.
const UTTERANCE_QUEUE_DEPTH: usize = 4;

pub fn spawn(
    model_dir: PathBuf,
    num_threads: i32,
    status_tx: std::sync::mpsc::Sender<crate::audio::Status>,
    wayland_paster: Option<paste::WaylandPasteHandle>,
) -> Result<SyncSender<Vec<f32>>> {
    let mut cfg = OfflineRecognizerConfig::default();
    let mc = &mut cfg.model_config;
    mc.transducer.encoder = Some(model_dir.join("encoder.int8.onnx").display().to_string());
    mc.transducer.decoder = Some(model_dir.join("decoder.int8.onnx").display().to_string());
    mc.transducer.joiner = Some(model_dir.join("joiner.int8.onnx").display().to_string());
    mc.tokens = Some(model_dir.join("tokens.txt").display().to_string());
    mc.model_type = Some("nemo_transducer".into());
    mc.num_threads = num_threads;

    // Load synchronously on the caller's setup thread so a corrupt or missing
    // model fails visibly and can be retried in the UI.
    let recognizer =
        OfflineRecognizer::create(&cfg).context("failed to load the Parakeet model")?;
    eprintln!("asr ready");

    let debug_transcripts = std::env::var("TALKIST_DEBUG_TRANSCRIPTS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);

    let (tx, rx) = sync_channel::<Vec<f32>>(UTTERANCE_QUEUE_DEPTH);
    std::thread::Builder::new()
        .name("asr-worker".into())
        .spawn(move || {
            let mut paster = match paste::Paster::new(wayland_paster) {
                Ok(p) => Some(p),
                Err(e) => {
                    eprintln!("clipboard unavailable, transcription will not paste: {e:#}");
                    None
                }
            };

            while let Ok(samples) = rx.recv() {
                let started = std::time::Instant::now();
                let stream = recognizer.create_stream();
                stream.accept_waveform(16000, &samples);
                recognizer.decode(&stream);
                if let Some(res) = stream.get_result() {
                    let text = res.text.trim();
                    if debug_transcripts {
                        eprintln!(
                            "decode: {:.2}s, text={text:?}",
                            started.elapsed().as_secs_f32()
                        );
                    } else {
                        eprintln!(
                            "decode: {:.2}s ({} chars)",
                            started.elapsed().as_secs_f32(),
                            text.chars().count()
                        );
                    }
                    if !text.is_empty() {
                        if let Some(p) = paster.as_mut() {
                            if let Err(e) = p.paste(text) {
                                eprintln!("paste failed: {e:#}");
                            }
                        }
                    }
                }
                let _ = status_tx.send(crate::audio::Status::Idle);
            }
        })
        .expect("failed to spawn ASR worker thread");

    Ok(tx)
}
