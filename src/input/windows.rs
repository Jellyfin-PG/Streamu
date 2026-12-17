use super::RawInputInjector;
use crate::protocol::RawInputPacket;
use anyhow::Result;
use tracing::debug;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL,
    MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT, SendInput,
};

pub struct WindowsRawInputInjector;

impl WindowsRawInputInjector {
    pub fn new() -> Self {
        Self
    }

    fn send_mouse(flags: u32, dx: i32, dy: i32, mouse_data: u32) {
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: mouse_data,
                    dwFlags: windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        unsafe {
            SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
        }
    }

    fn send_key(scancode: u16, extended: bool, pressed: bool) {
        let mut flags = KEYEVENTF_SCANCODE;
        if extended {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        if !pressed {
            flags |= KEYEVENTF_KEYUP;
        }
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: Default::default(),
                    wScan: scancode,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        unsafe {
            SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
        }
    }
}

impl RawInputInjector for WindowsRawInputInjector {
    fn inject(&mut self, packet: &RawInputPacket) -> Result<()> {
        match packet {
            RawInputPacket::Key {
                scancode,
                extended,
                pressed,
            } => {
                Self::send_key(*scancode, *extended, *pressed);
            }
            RawInputPacket::MouseMove { dx, dy } => {
                Self::send_mouse(MOUSEEVENTF_MOVE.0, *dx, *dy, 0);
            }
            RawInputPacket::MouseAbs { x, y } => {
                Self::send_mouse(
                    MOUSEEVENTF_MOVE.0 | MOUSEEVENTF_ABSOLUTE.0,
                    *x as i32,
                    *y as i32,
                    0,
                );
            }
            RawInputPacket::MouseButton { button, pressed } => {
                let (flag, data) = match (button, pressed) {
                    (0, true) => (MOUSEEVENTF_LEFTDOWN.0, 0),
                    (0, false) => (MOUSEEVENTF_LEFTUP.0, 0),
                    (1, true) => (MOUSEEVENTF_RIGHTDOWN.0, 0),
                    (1, false) => (MOUSEEVENTF_RIGHTUP.0, 0),
                    (2, true) => (MOUSEEVENTF_MIDDLEDOWN.0, 0),
                    (2, false) => (MOUSEEVENTF_MIDDLEUP.0, 0),
                    (3, true) => (MOUSEEVENTF_XDOWN.0, 1),
                    (3, false) => (MOUSEEVENTF_XUP.0, 1),
                    (4, true) => (MOUSEEVENTF_XDOWN.0, 2),
                    (4, false) => (MOUSEEVENTF_XUP.0, 2),
                    _ => return Ok(()),
                };
                Self::send_mouse(flag, 0, 0, data);
            }
            RawInputPacket::MouseWheel { dx, dy } => {
                if *dy != 0 {
                    Self::send_mouse(MOUSEEVENTF_WHEEL.0, 0, 0, *dy as i32 as u32);
                }
                if *dx != 0 {
                    Self::send_mouse(MOUSEEVENTF_HWHEEL.0, 0, 0, *dx as i32 as u32);
                }
            }
            RawInputPacket::Gamepad {
                controller_index, ..
            } => {
                // Phase 2: Route to per-instance ViGEmBus virtual XInput/DS4 target.
                debug!(controller_index, "Gamepad frame queued for ViGEmBus");
            }
        }
        Ok(())
    }
}
