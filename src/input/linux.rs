use super::RawInputInjector;
use crate::protocol::RawInputPacket;
use anyhow::Result;
use evdev::{
    AbsInfo, AbsoluteAxisCode, AttributeSet, EventType, InputEvent, KeyCode, RelativeAxisCode,
    UinputAbsSetup, uinput::VirtualDevice,
};

pub struct LinuxRawInputInjector {
    mouse_kbd: VirtualDevice,
    gamepad: VirtualDevice,
}

impl LinuxRawInputInjector {
    pub fn new() -> Result<Self> {
        let mut keys = AttributeSet::<KeyCode>::new();
        keys.insert(KeyCode::BTN_LEFT);
        keys.insert(KeyCode::BTN_RIGHT);
        keys.insert(KeyCode::BTN_MIDDLE);
        keys.insert(KeyCode::BTN_SIDE);
        keys.insert(KeyCode::BTN_EXTRA);

        let mut rel_axes = AttributeSet::<RelativeAxisCode>::new();
        rel_axes.insert(RelativeAxisCode::REL_X);
        rel_axes.insert(RelativeAxisCode::REL_Y);
        rel_axes.insert(RelativeAxisCode::REL_WHEEL);
        rel_axes.insert(RelativeAxisCode::REL_HWHEEL);

        let mouse_kbd = VirtualDevice::builder()?
            .name("Streamu Virtual Raw Input")
            .with_keys(&keys)?
            .with_relative_axes(&rel_axes)?
            .build()?;

        let mut gp_keys = AttributeSet::<KeyCode>::new();
        for k in [
            KeyCode::BTN_SOUTH,
            KeyCode::BTN_EAST,
            KeyCode::BTN_NORTH,
            KeyCode::BTN_WEST,
            KeyCode::BTN_TL,
            KeyCode::BTN_TR,
            KeyCode::BTN_SELECT,
            KeyCode::BTN_START,
            KeyCode::BTN_THUMBL,
            KeyCode::BTN_THUMBR,
            KeyCode::BTN_DPAD_UP,
            KeyCode::BTN_DPAD_DOWN,
            KeyCode::BTN_DPAD_LEFT,
            KeyCode::BTN_DPAD_RIGHT,
        ] {
            gp_keys.insert(k);
        }

        let stick_info = AbsInfo::new(0, -32768, 32767, 16, 128, 0);
        let trig_info = AbsInfo::new(0, 0, 255, 0, 0, 0);
        let gamepad = VirtualDevice::builder()?
            .name("Streamu Virtual Gamepad")
            .with_keys(&gp_keys)?
            .with_absolute_axis(&UinputAbsSetup::new(AbsoluteAxisCode::ABS_X, stick_info))?
            .with_absolute_axis(&UinputAbsSetup::new(AbsoluteAxisCode::ABS_Y, stick_info))?
            .with_absolute_axis(&UinputAbsSetup::new(AbsoluteAxisCode::ABS_RX, stick_info))?
            .with_absolute_axis(&UinputAbsSetup::new(AbsoluteAxisCode::ABS_RY, stick_info))?
            .with_absolute_axis(&UinputAbsSetup::new(AbsoluteAxisCode::ABS_Z, trig_info))?
            .with_absolute_axis(&UinputAbsSetup::new(AbsoluteAxisCode::ABS_RZ, trig_info))?
            .build()?;

        Ok(Self { mouse_kbd, gamepad })
    }
}

impl RawInputInjector for LinuxRawInputInjector {
    fn inject(&mut self, packet: &RawInputPacket) -> Result<()> {
        match packet {
            RawInputPacket::Key {
                scancode, pressed, ..
            } => {
                let ev = InputEvent::new(EventType::KEY.0, *scancode, if *pressed { 1 } else { 0 });
                self.mouse_kbd.emit(&[ev])?;
            }
            RawInputPacket::MouseMove { dx, dy } => {
                let events = [
                    InputEvent::new(EventType::RELATIVE.0, RelativeAxisCode::REL_X.0, *dx),
                    InputEvent::new(EventType::RELATIVE.0, RelativeAxisCode::REL_Y.0, *dy),
                ];
                self.mouse_kbd.emit(&events)?;
            }
            RawInputPacket::MouseButton { button, pressed } => {
                let code = match button {
                    0 => KeyCode::BTN_LEFT,
                    1 => KeyCode::BTN_RIGHT,
                    2 => KeyCode::BTN_MIDDLE,
                    3 => KeyCode::BTN_SIDE,
                    4 => KeyCode::BTN_EXTRA,
                    _ => return Ok(()),
                };
                let ev = InputEvent::new(EventType::KEY.0, code.0, if *pressed { 1 } else { 0 });
                self.mouse_kbd.emit(&[ev])?;
            }
            RawInputPacket::MouseWheel { dx, dy } => {
                let mut events = Vec::new();
                if *dy != 0 {
                    events.push(InputEvent::new(
                        EventType::RELATIVE.0,
                        RelativeAxisCode::REL_WHEEL.0,
                        *dy as i32,
                    ));
                }
                if *dx != 0 {
                    events.push(InputEvent::new(
                        EventType::RELATIVE.0,
                        RelativeAxisCode::REL_HWHEEL.0,
                        *dx as i32,
                    ));
                }
                if !events.is_empty() {
                    self.mouse_kbd.emit(&events)?;
                }
            }
            RawInputPacket::Gamepad {
                buttons,
                left_trigger,
                right_trigger,
                thumb_lx,
                thumb_ly,
                thumb_rx,
                thumb_ry,
                ..
            } => {
                let btn_map = [
                    (0, KeyCode::BTN_SOUTH),
                    (1, KeyCode::BTN_EAST),
                    (2, KeyCode::BTN_WEST),
                    (3, KeyCode::BTN_NORTH),
                    (4, KeyCode::BTN_TL),
                    (5, KeyCode::BTN_TR),
                    (8, KeyCode::BTN_SELECT),
                    (9, KeyCode::BTN_START),
                    (10, KeyCode::BTN_THUMBL),
                    (11, KeyCode::BTN_THUMBR),
                    (12, KeyCode::BTN_DPAD_UP),
                    (13, KeyCode::BTN_DPAD_DOWN),
                    (14, KeyCode::BTN_DPAD_LEFT),
                    (15, KeyCode::BTN_DPAD_RIGHT),
                ];
                let mut events = Vec::with_capacity(btn_map.len() + 6);
                for (bit, code) in btn_map {
                    let pressed = ((buttons >> bit) & 1) != 0;
                    events.push(InputEvent::new(
                        EventType::KEY.0,
                        code.0,
                        if pressed { 1 } else { 0 },
                    ));
                }
                events.push(InputEvent::new(
                    EventType::ABSOLUTE.0,
                    AbsoluteAxisCode::ABS_X.0,
                    *thumb_lx as i32,
                ));
                events.push(InputEvent::new(
                    EventType::ABSOLUTE.0,
                    AbsoluteAxisCode::ABS_Y.0,
                    *thumb_ly as i32,
                ));
                events.push(InputEvent::new(
                    EventType::ABSOLUTE.0,
                    AbsoluteAxisCode::ABS_RX.0,
                    *thumb_rx as i32,
                ));
                events.push(InputEvent::new(
                    EventType::ABSOLUTE.0,
                    AbsoluteAxisCode::ABS_RY.0,
                    *thumb_ry as i32,
                ));
                events.push(InputEvent::new(
                    EventType::ABSOLUTE.0,
                    AbsoluteAxisCode::ABS_Z.0,
                    *left_trigger as i32,
                ));
                events.push(InputEvent::new(
                    EventType::ABSOLUTE.0,
                    AbsoluteAxisCode::ABS_RZ.0,
                    *right_trigger as i32,
                ));
                self.gamepad.emit(&events)?;
            }
            RawInputPacket::MouseAbs { .. } => {}
        }
        Ok(())
    }
}
