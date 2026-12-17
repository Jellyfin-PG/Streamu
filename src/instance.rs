use crate::capture::{AudioCapturer, EncodedAudioFrame, EncodedVideoFrame, VideoCapturer};
use crate::config::StreamuConfig;
use crate::input;
use crate::protocol::HostToServerMessage;
use crate::webrtc_peer::WebRtcPeerSession;
use anyhow::{Result, anyhow, bail};
use std::collections::HashMap;
#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
use std::process::{Child, Command};
use std::sync::{Arc, Mutex};
use tokio::sync::{RwLock, mpsc};
use tracing::{info, warn};
#[cfg(windows)]
use windows::Win32::Foundation::{CloseHandle, HANDLE};
#[cfg(windows)]
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};

#[allow(dead_code)]
pub struct StreamInstance {
    pub instance_id: String,
    pub app_id: String,
    pub user_id: String,
    pub item_id: String,
    pub child: Child,
    #[cfg(windows)]
    pub job_handle: Option<isize>,
    pub peer: Arc<WebRtcPeerSession>,
    pub video_capturer: Box<dyn VideoCapturer>,
    pub audio_capturer: Box<dyn AudioCapturer>,
}

pub struct InstanceManager {
    config: StreamuConfig,
    instances: RwLock<HashMap<String, StreamInstance>>,
}

pub struct LaunchSpec {
    pub instance_id: String,
    pub app_id: String,
    pub user_id: String,
    pub item_id: String,
    pub executable: String,
    pub args: Vec<String>,
    pub working_dir: String,
    pub ice_servers: Vec<String>,
}

impl InstanceManager {
    pub fn new(config: StreamuConfig) -> Self {
        Self {
            config,
            instances: RwLock::new(HashMap::new()),
        }
    }

    pub async fn active_count(&self) -> usize {
        self.instances.read().await.len()
    }

    pub async fn launch(
        &self,
        spec: LaunchSpec,
        outbound_tx: mpsc::Sender<HostToServerMessage>,
    ) -> Result<()> {
        let LaunchSpec {
            instance_id,
            app_id,
            user_id,
            item_id,
            executable,
            args,
            working_dir,
            ice_servers,
        } = spec;
        {
            let guard = self.instances.read().await;
            if guard.len() >= self.config.host.max_instances {
                bail!(
                    "Host capacity reached ({}/{})",
                    guard.len(),
                    self.config.host.max_instances
                );
            }
            if guard.contains_key(&instance_id) {
                bail!("Instance {instance_id} already exists");
            }
        }

        let (resolved_exe, resolved_args, resolved_cwd) = if !executable.trim().is_empty() {
            let exe_path = std::path::PathBuf::from(executable.trim());
            if !self.config.host.allowed_roots.is_empty() {
                let canon_exe = std::fs::canonicalize(&exe_path)
                    .map_err(|e| anyhow!("Executable not found '{}': {e}", exe_path.display()))?;
                let allowed = self.config.host.allowed_roots.iter().any(|root| {
                    std::fs::canonicalize(root)
                        .map(|r| canon_exe.starts_with(r))
                        .unwrap_or(false)
                });
                if !allowed {
                    bail!(
                        "Executable '{}' is outside configured host.allowed_roots",
                        canon_exe.display()
                    );
                }
            }
            (executable, args, working_dir)
        } else {
            let app = self
                .config
                .apps
                .iter()
                .find(|a| a.id == app_id)
                .ok_or_else(|| anyhow!("Unknown app_id '{app_id}' and no executable provided"))?
                .clone();
            (app.executable, app.args, app.working_dir)
        };

        let mut cmd = Command::new(&resolved_exe);
        cmd.args(&resolved_args);
        if !resolved_cwd.trim().is_empty() {
            cmd.current_dir(&resolved_cwd);
        }

        let child = cmd.spawn()?;
        let pid = child.id();

        #[cfg(windows)]
        let job_handle = unsafe {
            let job = CreateJobObjectW(None, None).ok();
            if let Some(j) = job {
                let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let _ = SetInformationJobObject(
                    j,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const _,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                let proc_handle = HANDLE(child.as_raw_handle());
                let _ = AssignProcessToJobObject(j, proc_handle);
                Some(j.0 as isize)
            } else {
                None
            }
        };

        info!(%instance_id, %app_id, pid, "Spawned isolated native application instance");

        let injector = Arc::new(Mutex::new(input::create_injector()?));
        let peer = Arc::new(
            WebRtcPeerSession::new(
                instance_id.clone(),
                ice_servers,
                outbound_tx.clone(),
                injector,
            )
            .await?,
        );

        let (v_tx, v_rx) = mpsc::channel::<EncodedVideoFrame>(64);
        let (a_tx, a_rx) = mpsc::channel::<EncodedAudioFrame>(64);

        let mut video_capturer: Box<dyn VideoCapturer> = {
            #[cfg(windows)]
            {
                Box::new(crate::capture::windows::WindowsVideoCapturer::new())
            }
            #[cfg(target_os = "linux")]
            {
                Box::new(crate::capture::linux::LinuxVideoCapturer::new())
            }
            #[cfg(not(any(windows, target_os = "linux")))]
            {
                bail!("Unsupported OS for video capture");
            }
        };

        let mut audio_capturer: Box<dyn AudioCapturer> = {
            #[cfg(windows)]
            {
                Box::new(crate::capture::windows::WindowsAudioCapturer::new())
            }
            #[cfg(target_os = "linux")]
            {
                Box::new(crate::capture::linux::LinuxAudioCapturer::new())
            }
            #[cfg(not(any(windows, target_os = "linux")))]
            {
                bail!("Unsupported OS for audio capture");
            }
        };

        video_capturer.start(pid, v_tx)?;
        audio_capturer.start(pid, a_tx)?;

        tokio::spawn(WebRtcPeerSession::pump_video(
            Arc::clone(&peer.video_track),
            v_rx,
        ));
        tokio::spawn(WebRtcPeerSession::pump_audio(
            Arc::clone(&peer.audio_track),
            a_rx,
        ));

        let inst = StreamInstance {
            instance_id: instance_id.clone(),
            app_id: app_id.clone(),
            user_id: user_id.clone(),
            item_id: item_id.clone(),
            child,
            #[cfg(windows)]
            job_handle,
            peer,
            video_capturer,
            audio_capturer,
        };

        self.instances
            .write()
            .await
            .insert(instance_id.clone(), inst);

        let _ = outbound_tx
            .send(HostToServerMessage::InstanceStarted {
                instance_id,
                app_id,
                user_id,
                item_id,
            })
            .await;

        Ok(())
    }

    pub async fn handle_offer(&self, instance_id: &str, sdp: String) -> Result<String> {
        let guard = self.instances.read().await;
        let inst = guard
            .get(instance_id)
            .ok_or_else(|| anyhow!("Instance '{instance_id}' not found"))?;
        inst.peer.handle_offer(sdp).await
    }

    pub async fn add_ice_candidate(
        &self,
        instance_id: &str,
        candidate: String,
        sdp_mid: Option<String>,
        sdp_mline_index: Option<u16>,
    ) -> Result<()> {
        let guard = self.instances.read().await;
        let inst = guard
            .get(instance_id)
            .ok_or_else(|| anyhow!("Instance '{instance_id}' not found"))?;
        inst.peer
            .add_ice_candidate(candidate, sdp_mid, sdp_mline_index)
            .await
    }

    pub async fn stop(&self, instance_id: &str, reason: &str) -> Result<()> {
        let removed = self.instances.write().await.remove(instance_id);
        if let Some(mut inst) = removed {
            inst.video_capturer.stop();
            inst.audio_capturer.stop();
            if let Err(err) = inst.peer.pc.close().await {
                warn!(%instance_id, error = %err, "Error closing WebRTC PeerConnection");
            }
            if let Err(err) = inst.child.kill() {
                warn!(%instance_id, error = %err, "Error killing child process");
            }
            #[cfg(windows)]
            if let Some(raw_job) = inst.job_handle {
                unsafe {
                    let _ = CloseHandle(HANDLE(raw_job as *mut _));
                }
            }
            info!(%instance_id, %reason, "Stopped stream instance");
        }
        Ok(())
    }
}
