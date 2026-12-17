use crate::protocol::RawInputPacket;
use anyhow::Result;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(windows)]
pub mod windows;

/// Injects raw keyboard, relative/absolute mouse, and gamepad events for a stream instance.
pub trait RawInputInjector: Send + Sync {
    fn inject(&mut self, packet: &RawInputPacket) -> Result<()>;
    #[allow(dead_code)]
    fn release_all(&mut self) {}
}

pub fn create_injector() -> Result<Box<dyn RawInputInjector>> {
    #[cfg(windows)]
    {
        Ok(Box::new(windows::WindowsRawInputInjector::new()))
    }
    #[cfg(target_os = "linux")]
    {
        Ok(Box::new(linux::LinuxRawInputInjector::new()?))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Ok(Box::new(NoopInputInjector))
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
struct NoopInputInjector;

#[cfg(not(any(windows, target_os = "linux")))]
impl RawInputInjector for NoopInputInjector {
    fn inject(&mut self, _packet: &RawInputPacket) -> Result<()> {
        Ok(())
    }
}
