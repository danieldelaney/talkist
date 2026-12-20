// Microphone capture actor.
//
// `cpal::Stream` is `!Send` on Linux, so one dedicated thread owns the active
// stream and forwards finished 16 kHz mono utterances to the ASR worker.
use anyhow::{anyhow, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::SampleFormat;
use sherpa_onnx::LinearResampler;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Safety cap so a missed key-release (focus hiccup, unplug, compositor bug)
/// can never keep the microphone open or grow RAM unboundedly.
const MAX_RECORDING_DURATION: Duration = Duration::from_secs(5 * 60);
const MIN_UTTERANCE_SAMPLES: usize = 3200; // 0.2 s at 16 kHz

pub enum Cmd {
    Start,
    StopSend,
    Toggle,
    /// Abort any active recording without transcribing (e.g. on system sleep).
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Idle,
    Recording,
    Transcribing,
    Downloading,
}

/// Spawn the capture actor. Returns a command sender; finished 16 kHz mono
/// utterances are queued on `asr_tx`.
pub fn spawn_actor(asr_tx: SyncSender<Vec<f32>>, status_tx: Sender<Status>) -> Sender<Cmd> {
    let (tx, rx) = channel::<Cmd>();
    std::thread::Builder::new()
        .name("audio-capture".into())
        .spawn(move || {
            let mut slot: Option<(Recorder, Instant)> = None;
            loop {
                let cmd = if let Some((_, started)) = &slot {
                    let remaining = MAX_RECORDING_DURATION.saturating_sub(started.elapsed());
                    if remaining.is_zero() {
                        eprintln!("max recording duration reached; stopping");
                        stop_and_send(&mut slot, &asr_tx, &status_tx);
                        continue;
                    }
                    match rx.recv_timeout(remaining.min(Duration::from_millis(500))) {
                        Ok(cmd) => cmd,
                        Err(RecvTimeoutError::Timeout) => continue,
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                } else {
                    match rx.recv() {
                        Ok(cmd) => cmd,
                        Err(_) => break,
                    }
                };

                match cmd {
                    Cmd::Start => {
                        if slot.is_none() {
                            start_slot(&mut slot, &status_tx);
                        }
                    }
                    Cmd::StopSend => stop_and_send(&mut slot, &asr_tx, &status_tx),
                    Cmd::Toggle if slot.is_some() => stop_and_send(&mut slot, &asr_tx, &status_tx),
                    Cmd::Toggle => start_slot(&mut slot, &status_tx),
                    Cmd::Cancel => {
                        if slot.take().is_some() {
                            let _ = status_tx.send(Status::Idle);
                        }
                    }
                }
            }
        })
        .expect("failed to spawn audio capture thread");
    tx
}

fn start_slot(slot: &mut Option<(Recorder, Instant)>, status_tx: &Sender<Status>) {
    match Recorder::start() {
        Ok(r) => {
            *slot = Some((r, Instant::now()));
            let _ = status_tx.send(Status::Recording);
        }
        Err(e) => eprintln!("mic start failed: {e:#}"),
    }
}

fn stop_and_send(
    slot: &mut Option<(Recorder, Instant)>,
    asr_tx: &SyncSender<Vec<f32>>,
    status_tx: &Sender<Status>,
) {
    let Some((rec, _)) = slot.take() else { return };
    match rec.stop() {
        Ok(samples) => {
            if samples.len() < MIN_UTTERANCE_SAMPLES {
                let _ = status_tx.send(Status::Idle);
                return;
            }
            let _ = status_tx.send(Status::Transcribing);
            if asr_tx.try_send(samples).is_err() {
                eprintln!("asr queue full, utterance dropped");
                let _ = status_tx.send(Status::Idle);
            }
        }
        Err(e) => {
            eprintln!("recorder stop failed: {e:#}");
            let _ = status_tx.send(Status::Idle);
        }
    }
}

pub struct Recorder {
    _stream: cpal::Stream,
    buffer: Arc<Mutex<Vec<f32>>>,
    input_rate: i32,
}

impl Recorder {
    pub fn start() -> Result<Self> {
        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .context("no default input device")?;
        let supported = device.default_input_config()?;
        let cfg = supported.config();
        let ch = cfg.channels as usize;
        let rate = cfg.sample_rate.0;
        let format = supported.sample_format();
        let max_raw_samples = (rate as usize).saturating_mul(MAX_RECORDING_DURATION.as_secs() as usize);

        let buffer = Arc::new(Mutex::new(Vec::<f32>::new()));
        let sink = buffer.clone();
        let err_fn = move |e| eprintln!("audio: {e}");

        let stream = match format {
            SampleFormat::F32 => device.build_input_stream(
                &cfg,
                move |d: &[f32], _| {
                    if d.is_empty() {
                        return;
                    }
                    let mut buf = sink.lock().unwrap();
                    if buf.len() >= max_raw_samples {
                        return;
                    }
                    buf.extend(
                        d.chunks(ch).map(|f| f.iter().copied().sum::<f32>() / ch as f32),
                    );
                },
                err_fn,
                None,
            )?,
            SampleFormat::I16 => device.build_input_stream(
                &cfg,
                move |d: &[i16], _| {
                    if d.is_empty() {
                        return;
                    }
                    let mut buf = sink.lock().unwrap();
                    if buf.len() >= max_raw_samples {
                        return;
                    }
                    buf.extend(d.chunks(ch).map(|f| {
                        f.iter().map(|&s| s as f32 / 32768.0).sum::<f32>() / ch as f32
                    }));
                },
                err_fn,
                None,
            )?,
            SampleFormat::U16 => device.build_input_stream(
                &cfg,
                move |d: &[u16], _| {
                    if d.is_empty() {
                        return;
                    }
                    let mut buf = sink.lock().unwrap();
                    if buf.len() >= max_raw_samples {
                        return;
                    }
                    buf.extend(d.chunks(ch).map(|f| {
                        f.iter()
                            .map(|&s| (s as f32 - 32768.0) / 32768.0)
                            .sum::<f32>()
                            / ch as f32
                    }));
                },
                err_fn,
                None,
            )?,
            other => return Err(anyhow!("unsupported sample format {other:?}")),
        };

        stream.play()?;
        Ok(Self {
            _stream: stream,
            buffer,
            input_rate: rate as i32,
        })
    }

    /// Stop capturing and return mono samples resampled to 16 kHz.
    pub fn stop(self) -> Result<Vec<f32>> {
        drop(self._stream);
        let raw = std::mem::take(&mut *self.buffer.lock().unwrap());
        if self.input_rate == 16000 || raw.is_empty() {
            return Ok(raw);
        }
        let resampler = LinearResampler::create(self.input_rate, 16000)
            .context("failed to create resampler")?;
        Ok(resampler.resample(&raw, true))
    }
}
