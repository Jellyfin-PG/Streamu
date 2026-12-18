use super::{AudioCapturer, EncodedAudioFrame, EncodedVideoFrame, VideoCapturer};
use anyhow::Result;
use audiopus::{
    Application as OpusApp, Channels as OpusChannels, SampleRate as OpusSampleRate,
    coder::Encoder as OpusEncoder,
};
use bytes::Bytes;
use openh264::encoder::Encoder;
use openh264::formats::YUVBuffer;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

pub fn detect_encoders() -> Vec<String> {
    vec![
        "openh264".to_string(),
        "vaapi".to_string(),
        "nvenc".to_string(),
    ]
}

/// Captures an isolated X11/Xvfb display via `ffmpeg` rawvideo yuv420p and encodes with OpenH264.
pub struct LinuxVideoCapturer {
    running: Arc<AtomicBool>,
    keyframe_req: Arc<AtomicBool>,
}

impl LinuxVideoCapturer {
    pub fn new() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
            keyframe_req: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl VideoCapturer for LinuxVideoCapturer {
    fn start(&mut self, pid: u32, tx: mpsc::Sender<EncodedVideoFrame>) -> Result<()> {
        self.running.store(true, Ordering::SeqCst);
        let running = Arc::clone(&self.running);
        let keyframe_req = Arc::clone(&self.keyframe_req);

        thread::Builder::new()
            .name(format!("streamu-vid-{pid}"))
            .spawn(move || {
                let mut encoder = match Encoder::new() {
                    Ok(enc) => enc,
                    Err(err) => {
                        warn!(pid, error = %err, "Failed to initialize OpenH264 encoder");
                        return;
                    }
                };

                let width = 1280usize;
                let height = 720usize;
                let frame_bytes = width * height * 3 / 2;
                let display = std::env::var("DISPLAY").unwrap_or_else(|_| ":0".to_string());

                let mut child = match Command::new("ffmpeg")
                    .args([
                        "-loglevel",
                        "error",
                        "-f",
                        "x11grab",
                        "-framerate",
                        "60",
                        "-video_size",
                        "1280x720",
                        "-i",
                        &display,
                        "-pix_fmt",
                        "yuv420p",
                        "-f",
                        "rawvideo",
                        "pipe:1",
                    ])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                {
                    Ok(c) => c,
                    Err(err) => {
                        warn!(pid, error = %err, "Failed to spawn ffmpeg x11grab");
                        return;
                    }
                };

                let mut stdout = match child.stdout.take() {
                    Some(s) => s,
                    None => return,
                };

                let mut yuv_buf = vec![0u8; frame_bytes];
                while running.load(Ordering::SeqCst) {
                    if stdout.read_exact(&mut yuv_buf).is_err() {
                        break;
                    }
                    if keyframe_req.swap(false, Ordering::SeqCst) {
                        encoder.force_intra_frame();
                    }
                    let yuv = YUVBuffer::from_vec(yuv_buf.clone(), width, height);
                    match encoder.encode(&yuv) {
                        Ok(bitstream) => {
                            let data = bitstream.to_vec();
                            if !data.is_empty()
                                && tx
                                    .blocking_send(EncodedVideoFrame {
                                        data: Bytes::from(data),
                                        duration_ms: 16,
                                        is_keyframe: false,
                                    })
                                    .is_err()
                            {
                                break;
                            }
                        }
                        Err(err) => debug!(pid, error = %err, "OpenH264 encode skipped"),
                    }
                }

                let _ = child.kill();
                info!(pid, "LinuxVideoCapturer stopped");
            })?;

        info!(pid, "LinuxVideoCapturer started (x11grab + OpenH264)");
        Ok(())
    }

    fn request_keyframe(&mut self) {
        self.keyframe_req.store(true, Ordering::SeqCst);
    }

    fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
    }
}

/// Captures isolated PipeWire/PulseAudio monitor audio and encodes 20ms Opus frames.
pub struct LinuxAudioCapturer {
    running: Arc<AtomicBool>,
}

impl LinuxAudioCapturer {
    pub fn new() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl AudioCapturer for LinuxAudioCapturer {
    fn start(&mut self, pid: u32, tx: mpsc::Sender<EncodedAudioFrame>) -> Result<()> {
        self.running.store(true, Ordering::SeqCst);
        let running = Arc::clone(&self.running);

        thread::Builder::new()
            .name(format!("streamu-aud-{pid}"))
            .spawn(move || {
                let opus = match OpusEncoder::new(
                    OpusSampleRate::Hz48000,
                    OpusChannels::Stereo,
                    OpusApp::LowDelay,
                ) {
                    Ok(enc) => enc,
                    Err(err) => {
                        warn!(pid, error = %err, "Failed to initialize Opus encoder");
                        return;
                    }
                };

                let mut child = match Command::new("parec")
                    .args(["--format=float32le", "--rate=48000", "--channels=2"])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                {
                    Ok(c) => c,
                    Err(err) => {
                        warn!(pid, error = %err, "Failed to spawn parec for Linux audio capture");
                        return;
                    }
                };

                let mut stdout = match child.stdout.take() {
                    Some(s) => s,
                    None => return,
                };

                // 960 stereo samples * 4 bytes/f32 = 7680 bytes per 20ms frame
                const CHUNK_BYTES: usize = 960 * 2 * 4;
                let mut raw_buf = vec![0u8; CHUNK_BYTES];
                let mut floats = vec![0.0f32; 960 * 2];
                let mut opus_out = vec![0u8; 4000];

                while running.load(Ordering::SeqCst) {
                    if stdout.read_exact(&mut raw_buf).is_err() {
                        break;
                    }
                    for (i, chunk) in raw_buf.chunks_exact(4).enumerate() {
                        floats[i] = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                    }
                    if let Ok(len) = opus.encode_float(&floats, &mut opus_out) {
                        if tx
                            .blocking_send(EncodedAudioFrame {
                                data: Bytes::copy_from_slice(&opus_out[..len]),
                                duration_ms: 20,
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                }

                let _ = child.kill();
                info!(pid, "LinuxAudioCapturer stopped");
            })?;

        info!(
            pid,
            "LinuxAudioCapturer started (PipeWire/PulseAudio + Opus)"
        );
        Ok(())
    }

    fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
    }
}
