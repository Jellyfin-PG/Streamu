use crate::capture::detect_available_encoders;
use crate::config::StreamuConfig;
use crate::instance::{InstanceManager, LaunchSpec};
use crate::protocol::{AppSummary, HostToServerMessage, ServerToHostMessage};
use anyhow::Result;
use futures_util::{SinkExt, StreamExt};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Message, client::IntoClientRequest, http::HeaderValue},
};
use tracing::{error, info, warn};

pub async fn run_control_loop(config: StreamuConfig, manager: Arc<InstanceManager>) {
    let base = config.jellyemu.server_url.trim_end_matches('/');
    let ws_base = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        base.to_string()
    };
    let ws_url = format!("{ws_base}{}", config.jellyemu.ws_path);

    loop {
        info!(%ws_url, "Connecting to JellyEmu control plane...");
        match connect_once(&ws_url, &config, Arc::clone(&manager)).await {
            Ok(()) => warn!("Control plane connection closed cleanly; reconnecting in 5s"),
            Err(err) => error!(error = %err, "Control plane connection error; reconnecting in 5s"),
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

async fn connect_once(
    ws_url: &str,
    config: &StreamuConfig,
    manager: Arc<InstanceManager>,
) -> Result<()> {
    let token = config.jellyemu.pairing_token.trim();
    if token.is_empty() {
        anyhow::bail!("jellyemu.pairing_token must be configured in streamu.toml");
    }
    let mut req = ws_url.into_client_request()?;
    req.headers_mut()
        .insert("X-Streamu-Token", HeaderValue::from_str(token)?);
    let (ws_stream, _) = connect_async(req).await?;
    let (mut ws_write, mut ws_read) = ws_stream.split();
    let (outbound_tx, mut outbound_rx) = mpsc::channel::<HostToServerMessage>(128);

    // Register host capabilities & app catalog
    let register_msg = HostToServerMessage::Register {
        host_id: config.host.id.clone(),
        name: config.host.name.clone(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        max_instances: config.host.max_instances,
        active_instances: manager.active_count().await,
        encoders: detect_available_encoders(),
        apps: config
            .apps
            .iter()
            .map(|a| AppSummary {
                id: a.id.clone(),
                name: a.name.clone(),
            })
            .collect(),
    };
    ws_write
        .send(Message::Text(serde_json::to_string(&register_msg)?.into()))
        .await?;

    // Outbound writer task + heartbeat
    let hb_host_id = config.host.id.clone();
    let hb_manager = Arc::clone(&manager);
    let hb_tx = outbound_tx.clone();
    let hb_handle = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(15));
        loop {
            interval.tick().await;
            let active = hb_manager.active_count().await;
            if hb_tx
                .send(HostToServerMessage::Heartbeat {
                    host_id: hb_host_id.clone(),
                    active_instances: active,
                })
                .await
                .is_err()
            {
                break;
            }
        }
    });

    let writer_handle = tokio::spawn(async move {
        while let Some(msg) = outbound_rx.recv().await {
            match serde_json::to_string(&msg) {
                Ok(text) => {
                    if ws_write.send(Message::Text(text.into())).await.is_err() {
                        break;
                    }
                }
                Err(err) => warn!(error = %err, "Failed to serialize HostToServerMessage"),
            }
        }
    });

    while let Some(frame) = ws_read.next().await {
        let msg = frame?;
        if let Message::Text(text) = msg {
            match serde_json::from_str::<ServerToHostMessage>(&text) {
                Ok(cmd) => {
                    handle_server_command(cmd, &manager, &outbound_tx).await;
                }
                Err(err) => {
                    warn!(error = %err, "Ignored unknown server control message");
                }
            }
        }
    }

    hb_handle.abort();
    writer_handle.abort();
    Ok(())
}

async fn handle_server_command(
    cmd: ServerToHostMessage,
    manager: &Arc<InstanceManager>,
    outbound_tx: &mpsc::Sender<HostToServerMessage>,
) {
    match cmd {
        ServerToHostMessage::Registered { accepted, message } => {
            info!(accepted, ?message, "JellyEmu host registration response");
        }
        ServerToHostMessage::LaunchInstance {
            instance_id,
            app_id,
            user_id,
            item_id,
            executable,
            args,
            working_dir,
            ice_servers,
        } => {
            if let Err(err) = manager
                .launch(
                    LaunchSpec {
                        instance_id: instance_id.clone(),
                        app_id,
                        user_id,
                        item_id,
                        executable,
                        args,
                        working_dir,
                        ice_servers,
                    },
                    outbound_tx.clone(),
                )
                .await
            {
                let _ = outbound_tx
                    .send(HostToServerMessage::Error {
                        instance_id: Some(instance_id),
                        message: err.to_string(),
                    })
                    .await;
            }
        }
        ServerToHostMessage::StopInstance {
            instance_id,
            reason,
        } => {
            let r = reason.unwrap_or_else(|| "requested_by_server".to_string());
            if let Err(err) = manager.stop(&instance_id, &r).await {
                warn!(%instance_id, error = %err, "Failed to stop instance");
            } else {
                let _ = outbound_tx
                    .send(HostToServerMessage::InstanceStopped {
                        instance_id,
                        reason: r,
                    })
                    .await;
            }
        }
        ServerToHostMessage::WebRtcOffer { instance_id, sdp } => {
            match manager.handle_offer(&instance_id, sdp).await {
                Ok(answer_sdp) => {
                    let _ = outbound_tx
                        .send(HostToServerMessage::WebRtcAnswer {
                            instance_id,
                            sdp: answer_sdp,
                        })
                        .await;
                }
                Err(err) => {
                    let _ = outbound_tx
                        .send(HostToServerMessage::Error {
                            instance_id: Some(instance_id),
                            message: err.to_string(),
                        })
                        .await;
                }
            }
        }
        ServerToHostMessage::WebRtcIceCandidate {
            instance_id,
            candidate,
            sdp_mid,
            sdp_mline_index,
        } => {
            if let Err(err) = manager
                .add_ice_candidate(&instance_id, candidate, sdp_mid, sdp_mline_index)
                .await
            {
                warn!(%instance_id, error = %err, "Failed to add ICE candidate");
            }
        }
    }
}
