use serde::{Deserialize, Serialize};

/// Outbound messages sent from Streamu host -> JellyEmu server.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostToServerMessage {
    Register {
        host_id: String,
        name: String,
        os: String,
        arch: String,
        max_instances: usize,
        active_instances: usize,
        encoders: Vec<String>,
        apps: Vec<AppSummary>,
    },
    Heartbeat {
        host_id: String,
        active_instances: usize,
    },
    InstanceStarted {
        instance_id: String,
        app_id: String,
        user_id: String,
        item_id: String,
    },
    InstanceStopped {
        instance_id: String,
        reason: String,
    },
    WebRtcAnswer {
        instance_id: String,
        sdp: String,
    },
    WebRtcIceCandidate {
        instance_id: String,
        candidate: String,
        sdp_mid: Option<String>,
        sdp_mline_index: Option<u16>,
    },
    Error {
        instance_id: Option<String>,
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSummary {
    pub id: String,
    pub name: String,
}

/// Inbound commands sent from JellyEmu server -> Streamu host.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerToHostMessage {
    Registered {
        accepted: bool,
        message: Option<String>,
    },
    LaunchInstance {
        instance_id: String,
        #[serde(default)]
        app_id: String,
        user_id: String,
        item_id: String,
        #[serde(default)]
        executable: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        working_dir: String,
        #[serde(default)]
        ice_servers: Vec<String>,
    },
    StopInstance {
        instance_id: String,
        reason: Option<String>,
    },
    WebRtcOffer {
        instance_id: String,
        sdp: String,
    },
    WebRtcIceCandidate {
        instance_id: String,
        candidate: String,
        sdp_mid: Option<String>,
        sdp_mline_index: Option<u16>,
    },
}

/// Low-latency raw input packets received over the WebRTC `input` DataChannel.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RawInputPacket {
    /// Hardware scancode keyboard event (preserves physical layout for games).
    Key {
        scancode: u16,
        extended: bool,
        pressed: bool,
    },
    /// Raw relative mouse delta (for pointer-locked FPS/3D games).
    MouseMove { dx: i32, dy: i32 },
    /// Absolute mouse position normalized [0..65535] (for windowed/desktop UI).
    MouseAbs { x: u16, y: u16 },
    /// Mouse button press/release (0=Left, 1=Right, 2=Middle, 3=X1, 4=X2).
    MouseButton { button: u8, pressed: bool },
    /// Mouse wheel delta (vertical & horizontal).
    MouseWheel { dx: i16, dy: i16 },
    /// Standard gamepad state frame (bitmask + analog sticks/triggers).
    Gamepad {
        controller_index: u8,
        buttons: u16,
        left_trigger: u8,
        right_trigger: u8,
        thumb_lx: i16,
        thumb_ly: i16,
        thumb_rx: i16,
        thumb_ry: i16,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_raw_mouse_move() {
        let json = r#"{"kind":"mouse_move","dx":-12,"dy":7}"#;
        let pkt: RawInputPacket = serde_json::from_str(json).expect("valid raw mouse packet");
        match pkt {
            RawInputPacket::MouseMove { dx, dy } => {
                assert_eq!(dx, -12);
                assert_eq!(dy, 7);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn roundtrip_server_launch_command() {
        let json = r#"{"type":"launch_instance","instance_id":"i1","app_id":"doom","user_id":"u1","item_id":"g1","executable":"D:\\Games\\doom.exe","args":[],"working_dir":"D:\\Games","ice_servers":["stun:stun.l.google.com:19302"]}"#;
        let msg: ServerToHostMessage = serde_json::from_str(json).expect("valid launch command");
        match msg {
            ServerToHostMessage::LaunchInstance {
                instance_id,
                app_id,
                executable,
                ..
            } => {
                assert_eq!(instance_id, "i1");
                assert_eq!(app_id, "doom");
                assert_eq!(executable, r"D:\Games\doom.exe");
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }
}
