//! The WebRTC side: one API object for every viewer, H.264 only, no STUN,
//! all ICE through one UDP port.

use std::net::SocketAddr;
use std::sync::Arc;

use tokio::net::UdpSocket;
use webrtc::api::interceptor_registry::register_default_interceptors;
use webrtc::api::media_engine::{MediaEngine, MIME_TYPE_H264};
use webrtc::api::setting_engine::SettingEngine;
use webrtc::api::{APIBuilder, API};
use webrtc::ice::mdns::MulticastDnsMode;
use webrtc::ice::network_type::NetworkType;
use webrtc::ice::udp_mux::{UDPMuxDefault, UDPMuxParams};
use webrtc::ice::udp_network::UDPNetwork;
use webrtc::interceptor::registry::Registry;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::rtp_transceiver::rtp_codec::{
    RTCRtpCodecCapability, RTCRtpCodecParameters, RTPCodecType,
};
use webrtc::rtp_transceiver::RTCPFeedback;
use webrtc::track::track_local::track_local_static_rtp::TrackLocalStaticRTP;
use webrtc::track::track_local::TrackLocal;

/// H.264 profiles we accept, all `packetization-mode=1`. webrtc-rs matches
/// the profile bytes of `profile-level-id` (not the level), so the browser's
/// offer decides which of these is used: High (64 00), Constrained High
/// (64 0c, Safari), Main (4d 00), Baseline (42 00) and Constrained Baseline
/// (42 e0).
const H264_PROFILES: [(&str, u8); 5] = [
    ("64001f", 112),
    ("640c1f", 113),
    ("4d001f", 114),
    ("42e01f", 115),
    ("42001f", 116),
];

pub fn h264_codecs() -> Vec<RTCRtpCodecParameters> {
    let feedback = ["goog-remb", "ccm fir", "nack", "nack pli"]
        .iter()
        .map(|f| {
            let (typ, parameter) = f.split_once(' ').unwrap_or((f, ""));
            RTCPFeedback {
                typ: typ.to_string(),
                parameter: parameter.to_string(),
            }
        })
        .collect::<Vec<_>>();
    H264_PROFILES
        .iter()
        .map(|(profile, pt)| RTCRtpCodecParameters {
            capability: RTCRtpCodecCapability {
                mime_type: MIME_TYPE_H264.to_string(),
                clock_rate: 90000,
                channels: 0,
                sdp_fmtp_line: format!(
                    "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id={profile}"
                ),
                rtcp_feedback: feedback.clone(),
            },
            payload_type: *pt,
            ..Default::default()
        })
        .collect()
}

/// Builds the API every peer connection is created from. ICE for all peers
/// shares one UDP socket on `udp_port` (0 picks a free port, for tests);
/// returns the bound address too.
pub async fn build_api(udp_port: u16) -> anyhow::Result<(API, SocketAddr)> {
    let mut media = MediaEngine::default();
    for codec in h264_codecs() {
        media.register_codec(codec, RTPCodecType::Video)?;
    }
    media.register_codec(
        RTCRtpCodecParameters {
            capability: crate::streams::audio_codec(),
            payload_type: 111,
            ..Default::default()
        },
        RTPCodecType::Audio,
    )?;
    let registry = register_default_interceptors(Registry::new(), &mut media)?;

    let sock = UdpSocket::bind(("0.0.0.0", udp_port)).await?;
    let addr = sock.local_addr()?;
    let mux = UDPMuxDefault::new(UDPMuxParams::new(sock));

    let mut settings = SettingEngine::default();
    settings.set_udp_network(UDPNetwork::Muxed(mux));
    // The socket is IPv4; IPv6 candidates on it could not send.
    settings.set_network_types(vec![NetworkType::Udp4]);
    // No mDNS: it would open UDP 5353 per peer. Browsers that hide their
    // address behind a .local name still connect: their checks reach us and
    // become peer-reflexive candidates.
    settings.set_ice_multicast_dns_mode(MulticastDnsMode::Disabled);

    let api = APIBuilder::new()
        .with_media_engine(media)
        .with_interceptor_registry(registry)
        .with_setting_engine(settings)
        .build();
    Ok((api, addr))
}

#[derive(Debug)]
pub enum OfferError {
    /// The offer could not be parsed or negotiated (client error).
    BadOffer(String),
    /// Something on our side failed.
    Internal(String),
}

/// Creates a peer connection that sends `track`, answers `offer_sdp` and
/// waits for ICE gathering, so the answer carries every candidate.
/// The caller owns the returned connection; on error it is already closed.
pub async fn answer_offer(
    api: &API,
    tracks: Vec<Arc<TrackLocalStaticRTP>>,
    offer_sdp: String,
) -> Result<(Arc<RTCPeerConnection>, String), OfferError> {
    let internal = |e: webrtc::Error| OfferError::Internal(e.to_string());
    let bad = |e: webrtc::Error| OfferError::BadOffer(e.to_string());

    // No ICE servers: LAN only, and no viewer contacts a third party.
    let pc = Arc::new(
        api.new_peer_connection(RTCConfiguration::default())
            .await
            .map_err(internal)?,
    );

    let result = async {
        for track in tracks {
            let sender = pc
                .add_track(track as Arc<dyn TrackLocal + Send + Sync>)
                .await
                .map_err(internal)?;
            // Read RTCP (receiver reports, PLI, NACK) so the interceptors run.
            tokio::spawn(async move { while sender.read_rtcp().await.is_ok() {} });
        }

        let offer = RTCSessionDescription::offer(offer_sdp).map_err(bad)?;
        pc.set_remote_description(offer).await.map_err(bad)?;
        let answer = pc.create_answer(None).await.map_err(bad)?;
        let mut gathered = pc.gathering_complete_promise().await;
        pc.set_local_description(answer).await.map_err(internal)?;
        let _ = gathered.recv().await;
        pc.local_description()
            .await
            .map(|d| d.sdp)
            .ok_or_else(|| OfferError::Internal("no local description".into()))
    }
    .await;

    match result {
        Ok(sdp) => Ok((pc, sdp)),
        Err(e) => {
            let _ = pc.close().await;
            Err(e)
        }
    }
}
