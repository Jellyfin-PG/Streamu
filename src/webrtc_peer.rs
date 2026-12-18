use crate::capture::{EncodedAudioFrame, EncodedVideoFrame};
use crate::input::RawInputInjector;
use crate::protocol::{HostToServerMessage, RawInputPacket};
use anyhow::Result;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};
use webrtc::api::APIBuilder;
use webrtc::api::interceptor_registry::register_default_interceptors;
use webrtc::api::media_engine::{MIME_TYPE_H264, MIME_TYPE_OPUS, MediaEngine};
use webrtc::data_channel::data_channel_message::DataChannelMessage;
use webrtc::ice_transport::ice_candidate::RTCIceCandidateInit;
use webrtc::ice_transport::ice_server::RTCIceServer;
use webrtc::interceptor::registry::Registry;
use webrtc::media::Sample;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::rtp_transceiver::rtp_codec::RTCRtpCodecCapability;
use webrtc::track::track_local::TrackLocal;
use webrtc::track::track_local::track_local_static_sample::TrackLocalStaticSample;

pub struct WebRtcPeerSession {
    pub pc: Arc<RTCPeerConnection>,
    pub video_track: Arc<TrackLocalStaticSample>,
    pub audio_track: Arc<TrackLocalStaticSample>,
}

impl WebRtcPeerSession {
    pub async fn new(
        instance_id: String,
        ice_servers: Vec<String>,
        outbound_tx: mpsc::Sender<HostToServerMessage>,
        injector: Arc<Mutex<Box<dyn RawInputInjector>>>,
    ) -> Result<Self> {
        let mut media_engine = MediaEngine::default();
        media_engine.register_default_codecs()?;

        let mut registry = Registry::new();
        registry = register_default_interceptors(registry, &mut media_engine)?;

        let api = APIBuilder::new()
            .with_media_engine(media_engine)
            .with_interceptor_registry(registry)
            .build();

        let config = RTCConfiguration {
            ice_servers: if ice_servers.is_empty() {
                vec![RTCIceServer {
                    urls: vec!["stun:stun.l.google.com:19302".to_string()],
                    ..Default::default()
                }]
            } else {
                vec![RTCIceServer {
                    urls: ice_servers,
                    ..Default::default()
                }]
            },
            ..Default::default()
        };

        let pc = Arc::new(api.new_peer_connection(config).await?);

        let video_track = Arc::new(TrackLocalStaticSample::new(
            RTCRtpCodecCapability {
                mime_type: MIME_TYPE_H264.to_owned(),
                ..Default::default()
            },
            "video".to_owned(),
            format!("streamu-{instance_id}"),
        ));

        let audio_track = Arc::new(TrackLocalStaticSample::new(
            RTCRtpCodecCapability {
                mime_type: MIME_TYPE_OPUS.to_owned(),
                ..Default::default()
            },
            "audio".to_owned(),
            format!("streamu-{instance_id}"),
        ));

        pc.add_track(Arc::clone(&video_track) as Arc<dyn TrackLocal + Send + Sync>)
            .await?;
        pc.add_track(Arc::clone(&audio_track) as Arc<dyn TrackLocal + Send + Sync>)
            .await?;

        // Relay ICE candidates back to JellyEmu
        let ice_instance_id = instance_id.clone();
        let ice_tx = outbound_tx.clone();
        pc.on_ice_candidate(Box::new(move |candidate| {
            let iid = ice_instance_id.clone();
            let tx = ice_tx.clone();
            Box::pin(async move {
                if let Some(c) = candidate {
                    if let Ok(json) = c.to_json() {
                        let _ = tx
                            .send(HostToServerMessage::WebRtcIceCandidate {
                                instance_id: iid,
                                candidate: json.candidate,
                                sdp_mid: json.sdp_mid,
                                sdp_mline_index: json.sdp_mline_index,
                            })
                            .await;
                    }
                }
            })
        }));

        // Handle incoming DataChannels (`input` for raw input, `control` for session commands)
        let dc_instance_id = instance_id.clone();
        pc.on_data_channel(Box::new(move |dc| {
            let label = dc.label().to_owned();
            let inj = Arc::clone(&injector);
            let iid = dc_instance_id.clone();
            Box::pin(async move {
                info!(instance_id = %iid, channel = %label, "WebRTC DataChannel opened");
                if label == "input" {
                    dc.on_message(Box::new(move |msg: DataChannelMessage| {
                        let inj_inner = Arc::clone(&inj);
                        Box::pin(async move {
                            match serde_json::from_slice::<RawInputPacket>(&msg.data) {
                                Ok(packet) => {
                                    if let Ok(mut guard) = inj_inner.lock() {
                                        if let Err(err) = guard.inject(&packet) {
                                            debug!(error = %err, "Raw input inject error");
                                        }
                                    }
                                }
                                Err(err) => {
                                    debug!(error = %err, "Invalid RawInputPacket payload");
                                }
                            }
                        })
                    }));
                }
            })
        }));

        Ok(Self {
            pc,
            video_track,
            audio_track,
        })
    }

    pub async fn handle_offer(&self, sdp: String) -> Result<String> {
        let offer = RTCSessionDescription::offer(sdp)?;
        self.pc.set_remote_description(offer).await?;
        let answer = self.pc.create_answer(None).await?;
        let mut gather_complete = self.pc.gathering_complete_promise().await;
        self.pc.set_local_description(answer).await?;
        let _ = gather_complete.recv().await;
        let local_desc = self
            .pc
            .local_description()
            .await
            .ok_or_else(|| anyhow::anyhow!("Missing local SDP description"))?;
        Ok(local_desc.sdp)
    }

    pub async fn add_ice_candidate(
        &self,
        candidate: String,
        sdp_mid: Option<String>,
        sdp_mline_index: Option<u16>,
    ) -> Result<()> {
        self.pc
            .add_ice_candidate(RTCIceCandidateInit {
                candidate,
                sdp_mid,
                sdp_mline_index,
                username_fragment: None,
            })
            .await?;
        Ok(())
    }

    pub async fn pump_video(
        video_track: Arc<TrackLocalStaticSample>,
        mut rx: mpsc::Receiver<EncodedVideoFrame>,
    ) {
        while let Some(frame) = rx.recv().await {
            let sample = Sample {
                data: frame.data,
                duration: Duration::from_millis(frame.duration_ms.max(1) as u64),
                ..Default::default()
            };
            if let Err(err) = video_track.write_sample(&sample).await {
                warn!(error = %err, "Failed to write WebRTC video sample");
                break;
            }
        }
    }

    pub async fn pump_audio(
        audio_track: Arc<TrackLocalStaticSample>,
        mut rx: mpsc::Receiver<EncodedAudioFrame>,
    ) {
        while let Some(frame) = rx.recv().await {
            let sample = Sample {
                data: frame.data,
                duration: Duration::from_millis(frame.duration_ms.max(1) as u64),
                ..Default::default()
            };
            if let Err(err) = audio_track.write_sample(&sample).await {
                warn!(error = %err, "Failed to write WebRTC audio sample");
                break;
            }
        }
    }
}
