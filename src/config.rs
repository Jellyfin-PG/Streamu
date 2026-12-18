use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamuConfig {
    pub host: HostConfig,
    pub jellyemu: JellyEmuConfig,
    #[serde(default)]
    pub video: VideoConfig,
    #[serde(default)]
    pub audio: AudioConfig,
    #[serde(default)]
    pub apps: Vec<AppEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostConfig {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default = "default_max_instances")]
    pub max_instances: usize,
    #[serde(default = "default_idle_timeout")]
    pub idle_timeout_secs: u64,
    #[serde(default)]
    pub allowed_roots: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JellyEmuConfig {
    pub server_url: String,
    #[serde(default = "default_ws_path")]
    pub ws_path: String,
    #[serde(default)]
    pub pairing_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoConfig {
    #[serde(default = "default_encoder")]
    pub encoder: String,
    #[serde(default = "default_codec")]
    pub codec: String,
    #[serde(default = "default_max_bitrate")]
    pub max_bitrate_kbps: u32,
    #[serde(default = "default_fps")]
    pub target_fps: u32,
}

impl Default for VideoConfig {
    fn default() -> Self {
        Self {
            encoder: default_encoder(),
            codec: default_codec(),
            max_bitrate_kbps: default_max_bitrate(),
            target_fps: default_fps(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioConfig {
    #[serde(default = "default_audio_bitrate")]
    pub bitrate_kbps: u32,
    #[serde(default = "default_sample_rate")]
    pub sample_rate: u32,
    #[serde(default = "default_channels")]
    pub channels: u16,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            bitrate_kbps: default_audio_bitrate(),
            sample_rate: default_sample_rate(),
            channels: default_channels(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppEntry {
    pub id: String,
    pub name: String,
    pub executable: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub working_dir: String,
}

fn default_max_instances() -> usize {
    4
}
fn default_idle_timeout() -> u64 {
    60
}
fn default_ws_path() -> String {
    "/jellyemu/stream/ws".to_string()
}
fn default_encoder() -> String {
    "auto".to_string()
}
fn default_codec() -> String {
    "h264".to_string()
}
fn default_max_bitrate() -> u32 {
    20000
}
fn default_fps() -> u32 {
    60
}
fn default_audio_bitrate() -> u32 {
    128
}
fn default_sample_rate() -> u32 {
    48000
}
fn default_channels() -> u16 {
    2
}

impl StreamuConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let mut cfg = if path.exists() {
            let raw = std::fs::read_to_string(path)
                .with_context(|| format!("Failed to read config file {}", path.display()))?;
            toml::from_str(&raw)
                .with_context(|| format!("Failed to parse TOML config {}", path.display()))?
        } else if std::env::var("STREAMU_SERVER_URL")
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false)
        {
            Self {
                host: HostConfig {
                    id: String::new(),
                    name: "Streamu Sidecar".to_string(),
                    max_instances: default_max_instances(),
                    idle_timeout_secs: default_idle_timeout(),
                    allowed_roots: Vec::new(),
                },
                jellyemu: JellyEmuConfig {
                    server_url: String::new(),
                    ws_path: default_ws_path(),
                    pairing_token: String::new(),
                },
                video: VideoConfig::default(),
                audio: AudioConfig::default(),
                apps: Vec::new(),
            }
        } else {
            anyhow::bail!(
                "Config file {} not found and STREAMU_SERVER_URL is not set",
                path.display()
            );
        };

        cfg.apply_env_overrides();

        if cfg.jellyemu.server_url.trim().is_empty() {
            anyhow::bail!("jellyemu.server_url (or STREAMU_SERVER_URL) must not be empty");
        }
        if cfg.host.id.trim().is_empty() {
            cfg.host.id = Uuid::new_v4().to_string();
        }
        Ok(cfg)
    }

    pub fn apply_env_overrides(&mut self) {
        if let Ok(val) = std::env::var("STREAMU_SERVER_URL") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                self.jellyemu.server_url = trimmed.to_string();
            }
        }
        if let Ok(val) = std::env::var("STREAMU_WS_PATH") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                self.jellyemu.ws_path = trimmed.to_string();
            }
        }
        if let Ok(val) = std::env::var("STREAMU_PAIRING_TOKEN") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                self.jellyemu.pairing_token = trimmed.to_string();
            }
        }
        if let Ok(val) = std::env::var("STREAMU_HOST_NAME") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                self.host.name = trimmed.to_string();
            }
        }
        if let Ok(val) = std::env::var("STREAMU_HOST_ID") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                self.host.id = trimmed.to_string();
            }
        }
        if let Ok(val) = std::env::var("STREAMU_MAX_INSTANCES") {
            if let Ok(parsed) = val.trim().parse::<usize>() {
                if parsed > 0 {
                    self.host.max_instances = parsed;
                }
            }
        }
        if let Ok(val) = std::env::var("STREAMU_ALLOWED_ROOTS") {
            let roots: Vec<String> = val
                .split([';', ','])
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if !roots.is_empty() {
                self.host.allowed_roots = roots;
            }
        }
        if let Ok(val) = std::env::var("STREAMU_ENCODER") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                self.video.encoder = trimmed.to_string();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_example_toml() {
        let cfg: StreamuConfig =
            toml::from_str(include_str!("../streamu.example.toml")).expect("valid example toml");
        assert_eq!(cfg.host.max_instances, 4);
        assert_eq!(cfg.jellyemu.ws_path, "/jellyemu/stream/ws");
        assert_eq!(cfg.apps.len(), 1);
    }

    #[test]
    fn loads_from_env_without_toml() {
        unsafe {
            std::env::set_var("STREAMU_SERVER_URL", "http://jellyfin:8096");
            std::env::set_var("STREAMU_PAIRING_TOKEN", "test-token-123");
            std::env::set_var("STREAMU_HOST_NAME", "Docker Sidecar");
            std::env::set_var("STREAMU_MAX_INSTANCES", "2");
        }
        let missing = Path::new("nonexistent-streamu-test.toml");
        let cfg = StreamuConfig::load(missing).expect("loads from env");
        assert_eq!(cfg.jellyemu.server_url, "http://jellyfin:8096");
        assert_eq!(cfg.jellyemu.pairing_token, "test-token-123");
        assert_eq!(cfg.host.name, "Docker Sidecar");
        assert_eq!(cfg.host.max_instances, 2);
        assert!(!cfg.host.id.is_empty());
        unsafe {
            std::env::remove_var("STREAMU_SERVER_URL");
            std::env::remove_var("STREAMU_PAIRING_TOKEN");
            std::env::remove_var("STREAMU_HOST_NAME");
            std::env::remove_var("STREAMU_MAX_INSTANCES");
        }
    }
}
