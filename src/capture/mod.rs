use anyhow::Result;
use bytes::Bytes;
use tokio::sync::mpsc;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(windows)]
pub mod windows;

#[derive(Debug, Clone)]
pub struct EncodedVideoFrame {
    pub data: Bytes,
    pub duration_ms: u32,
    #[allow(dead_code)]
    pub is_keyframe: bool,
}

#[derive(Debug, Clone)]
pub struct EncodedAudioFrame {
    pub data: Bytes,
    pub duration_ms: u32,
}

/// Captures video for a single isolated instance (HWND/virtual display) and encodes frames.
pub trait VideoCapturer: Send + Sync {
    fn start(&mut self, pid: u32, tx: mpsc::Sender<EncodedVideoFrame>) -> Result<()>;
    #[allow(dead_code)]
    fn request_keyframe(&mut self);
    fn stop(&mut self);
}

/// Captures isolated per-instance audio (Process Loopback on Windows, PipeWire sink on Linux).
pub trait AudioCapturer: Send + Sync {
    fn start(&mut self, pid: u32, tx: mpsc::Sender<EncodedAudioFrame>) -> Result<()>;
    fn stop(&mut self);
}

pub fn detect_available_encoders() -> Vec<String> {
    #[cfg(windows)]
    {
        windows::detect_encoders()
    }
    #[cfg(target_os = "linux")]
    {
        linux::detect_encoders()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        vec!["software".to_string()]
    }
}
