//! A real webrtc-rs viewer against the engine: offer → 201 + Location,
//! ICE over the muxed UDP port, RTP from the ingest port reaches the viewer,
//! DELETE frees the session, the cap gives 503, unconnected sessions expire.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use serde_json::Value;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tower::ServiceExt;
use webrtc::api::interceptor_registry::register_default_interceptors;
use webrtc::api::media_engine::MediaEngine;
use webrtc::api::APIBuilder;
use webrtc::interceptor::registry::Registry;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::rtp_transceiver::rtp_codec::RTPCodecType;
use webrtc::rtp_transceiver::rtp_transceiver_direction::RTCRtpTransceiverDirection;
use webrtc::rtp_transceiver::RTCRtpTransceiverInit;

use prysm_engine::rtc;
use prysm_engine::server::{router, AppState};
use prysm_engine::sessions::Sessions;
use prysm_engine::streams::{self, StreamRegistry};

struct Engine {
    state: Arc<AppState>,
    rtp_in: std::net::SocketAddr,
}

async fn engine(max_sessions: usize, expiry: Duration) -> Engine {
    engine_with(max_sessions, expiry, false).await.0
}

/// With `audio`, the screen also has sound; returns the audio RTP address too.
async fn engine_with(
    max_sessions: usize,
    expiry: Duration,
    audio: bool,
) -> (Engine, Option<std::net::SocketAddr>) {
    let specs = [("screen".to_string(), 0)];
    let audio_specs = if audio {
        vec![("screen".to_string(), 0)]
    } else {
        vec![]
    };
    let registry = Arc::new(StreamRegistry::with_audio(&specs, &audio_specs).unwrap());
    let screen = registry.get("screen").unwrap().clone();
    let sock = streams::bind_ingest(&screen).await.unwrap();
    let rtp_in = sock.local_addr().unwrap();
    let mut audio_in = None;
    if audio {
        let asock = streams::bind_port("screen audio", 0).await.unwrap();
        audio_in = Some(asock.local_addr().unwrap());
        tokio::spawn(streams::run_audio_ingest(screen.clone(), asock));
    }
    tokio::spawn(streams::run_ingest(screen, sock));
    let (api, _) = rtc::build_api(0).await.unwrap();
    let engine = Engine {
        state: Arc::new(AppState {
            streams: registry,
            sessions: Sessions::new(max_sessions, expiry),
            api,
            viewer: PathBuf::new(),
        }),
        rtp_in,
    };
    (engine, audio_in)
}

async fn call(
    state: &Arc<AppState>,
    method: &str,
    uri: &str,
    body: String,
) -> (StatusCode, Option<String>, String) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/sdp")
        .body(Body::from(body))
        .unwrap();
    let resp = router(state.clone()).oneshot(req).await.unwrap();
    let status = resp.status();
    let location = resp
        .headers()
        .get(header::LOCATION)
        .map(|v| v.to_str().unwrap().to_string());
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, location, String::from_utf8(body.to_vec()).unwrap())
}

async fn screen_viewers(state: &Arc<AppState>) -> u64 {
    let (status, _, body) = call(state, "GET", "/api/streams", String::new()).await;
    assert_eq!(status, StatusCode::OK);
    let v: Value = serde_json::from_str(&body).unwrap();
    v["streams"][0]["viewers"].as_u64().unwrap()
}

/// A viewer like server/viewer.html: recvonly video and audio, full ICE gathering.
async fn viewer() -> (Arc<RTCPeerConnection>, String) {
    let mut media = MediaEngine::default();
    media.register_default_codecs().unwrap();
    let registry = register_default_interceptors(Registry::new(), &mut media).unwrap();
    let api = APIBuilder::new()
        .with_media_engine(media)
        .with_interceptor_registry(registry)
        .build();
    let pc = Arc::new(
        api.new_peer_connection(RTCConfiguration::default())
            .await
            .unwrap(),
    );
    for kind in [RTPCodecType::Video, RTPCodecType::Audio] {
        pc.add_transceiver_from_kind(
            kind,
            Some(RTCRtpTransceiverInit {
                direction: RTCRtpTransceiverDirection::Recvonly,
                send_encodings: vec![],
            }),
        )
        .await
        .unwrap();
    }
    let offer = pc.create_offer(None).await.unwrap();
    let mut gathered = pc.gathering_complete_promise().await;
    pc.set_local_description(offer).await.unwrap();
    let _ = gathered.recv().await;
    let sdp = pc.local_description().await.unwrap().sdp;
    (pc, sdp)
}

fn rtp_packet(seq: u16) -> Vec<u8> {
    let mut p = vec![0x80, 96];
    p.extend_from_slice(&seq.to_be_bytes());
    p.extend_from_slice(&(seq as u32 * 3000).to_be_bytes());
    p.extend_from_slice(&0x1234u32.to_be_bytes());
    p.extend_from_slice(&[0x65, 0x88, 0x84, 0x00]); // an IDR slice NAL, truncated
    p
}

#[tokio::test(flavor = "multi_thread")]
async fn offer_connects_receives_rtp_and_delete_frees_the_session() {
    let engine = engine(1, Duration::from_secs(30)).await;
    let state = &engine.state;
    let (pc, offer) = viewer().await;

    let (connected_tx, mut connected) = mpsc::channel(1);
    pc.on_peer_connection_state_change(Box::new(move |s| {
        let tx = connected_tx.clone();
        Box::pin(async move {
            if s == RTCPeerConnectionState::Connected {
                let _ = tx.try_send(());
            }
        })
    }));
    let (track_tx, mut got_rtp) = mpsc::channel(1);
    pc.on_track(Box::new(move |track, _, _| {
        let tx = track_tx.clone();
        Box::pin(async move {
            if let Ok((pkt, _)) = track.read_rtp().await {
                let _ = tx.try_send((track.id(), track.stream_id(), pkt.header.sequence_number));
            }
        })
    }));

    let (status, location, answer) = call(state, "POST", "/whep/screen", offer.clone()).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    let location = location.expect("Location header");
    let id = location
        .strip_prefix("/whep-session/screen/whep/")
        .expect("Location shape");
    assert!(
        id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()),
        "{id}"
    );
    assert!(
        answer.contains("m=video") && answer.contains("H264"),
        "{answer}"
    );
    // No sound on this stream: the audio section announces no track.
    let audio_section = &answer[answer.find("m=audio").expect("audio section")..];
    assert!(
        !audio_section.contains("a=msid"),
        "no audio track: {answer}"
    );
    assert_eq!(screen_viewers(state).await, 1);

    // Cap of 1: a second offer is refused while the first lives.
    let (status, _, _) = call(state, "POST", "/whep/screen", offer).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

    pc.set_remote_description(RTCSessionDescription::answer(answer).unwrap())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(15), connected.recv())
        .await
        .expect("viewer connected over the muxed UDP port");

    // RTP into the ingest port reaches the viewer.
    let tx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let received = tokio::time::timeout(Duration::from_secs(10), async {
        let mut seq = 0u16;
        loop {
            tx.send_to(&rtp_packet(seq), engine.rtp_in).await.unwrap();
            seq += 1;
            tokio::select! {
                got = got_rtp.recv() => return got.unwrap(),
                _ = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
    })
    .await
    .expect("viewer got RTP");
    assert_eq!(
        (received.0.as_str(), received.1.as_str()),
        ("screen", "prysm-screen")
    );

    let (status, _, _) = call(state, "DELETE", &location, String::new()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(screen_viewers(state).await, 0);
    let (status, _, _) = call(state, "DELETE", &location, String::new()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The slot is free again.
    let (_, offer) = viewer().await;
    let (status, _, _) = call(state, "POST", "/whep/screen", offer).await;
    assert_eq!(status, StatusCode::CREATED);
    pc.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_never_connects_expires() {
    let engine = engine(16, Duration::from_millis(500)).await;
    let (_pc, offer) = viewer().await; // never given the answer
    let (status, _, _) = call(&engine.state, "POST", "/whep/screen", offer).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(screen_viewers(&engine.state).await, 1);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(screen_viewers(&engine.state).await, 0);
}

/// Per-player streams come and go: an added stream is listed and takes
/// offers; once removed it is gone from /api/streams and /stats, its
/// sessions are closed and new offers get 404.
#[tokio::test(flavor = "multi_thread")]
async fn a_removed_stream_closes_its_sessions() {
    let engine = engine(16, Duration::from_secs(30)).await;
    let state = &engine.state;
    let names = |body: &str| -> Vec<String> {
        let v: Value = serde_json::from_str(body).unwrap();
        v["streams"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["name"].as_str().unwrap().to_string())
            .collect()
    };

    state.streams.add("p2", 0).await.unwrap();
    let (_, _, body) = call(state, "GET", "/api/streams", String::new()).await;
    assert_eq!(names(&body), ["screen", "p2"]);

    let (_pc, offer) = viewer().await;
    let (status, location, _) = call(state, "POST", "/whep/p2", offer.clone()).await;
    assert_eq!(status, StatusCode::CREATED);
    let (_pc_screen, screen_offer) = viewer().await;
    let (status, _, _) = call(state, "POST", "/whep/screen", screen_offer).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(state.sessions.viewers("p2"), 1);

    assert!(state.streams.remove("p2").await.is_some());
    assert_eq!(state.sessions.close_stream("p2"), 1);
    assert_eq!(state.sessions.viewers("p2"), 0);
    assert_eq!(state.sessions.count(), 1, "screen's session stays");

    let (_, _, body) = call(state, "GET", "/api/streams", String::new()).await;
    assert_eq!(names(&body), ["screen"]);
    let (_, _, body) = call(state, "GET", "/stats", String::new()).await;
    let stats: Value = serde_json::from_str(&body).unwrap();
    assert!(stats["streams"].get("p2").is_none(), "{stats}");
    let (status, _, _) = call(state, "POST", "/whep/p2", offer).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = call(state, "DELETE", &location.unwrap(), String::new()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

fn opus_packet(seq: u16) -> Vec<u8> {
    let mut p = vec![0x80, 111];
    p.extend_from_slice(&seq.to_be_bytes());
    p.extend_from_slice(&(seq as u32 * 960).to_be_bytes());
    p.extend_from_slice(&0x5678u32.to_be_bytes());
    p.extend_from_slice(&[0xf8, 0xff, 0xfe]); // an Opus frame
    p
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_with_sound_sends_opus_in_the_same_stream_as_video() {
    let (engine, audio_in) = engine_with(2, Duration::from_secs(30), true).await;
    let audio_in = audio_in.unwrap();
    let state = &engine.state;
    let (pc, offer) = viewer().await;

    let (connected_tx, mut connected) = mpsc::channel(1);
    pc.on_peer_connection_state_change(Box::new(move |s| {
        let tx = connected_tx.clone();
        Box::pin(async move {
            if s == RTCPeerConnectionState::Connected {
                let _ = tx.try_send(());
            }
        })
    }));
    let (track_tx, mut got_audio) = mpsc::channel(1);
    pc.on_track(Box::new(move |track, _, _| {
        let tx = track_tx.clone();
        Box::pin(async move {
            if track.kind() != RTPCodecType::Audio {
                return;
            }
            if let Ok((pkt, _)) = track.read_rtp().await {
                let codec = track.codec().capability.mime_type.to_lowercase();
                let _ = tx.try_send((track.id(), track.stream_id(), codec, pkt.payload.len()));
            }
        })
    }));

    let (status, _, answer) = call(state, "POST", "/whep/screen", offer).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    assert!(answer.to_lowercase().contains("opus/48000/2"), "{answer}");
    let audio_section = &answer[answer.find("m=audio").expect("audio section")..];
    assert!(
        audio_section.contains("a=msid:prysm-screen screen-audio"),
        "{answer}"
    );
    let (_, _, list) = call(state, "GET", "/api/streams", String::new()).await;
    assert!(list.contains("\"audio\":true"), "{list}");

    pc.set_remote_description(RTCSessionDescription::answer(answer).unwrap())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(15), connected.recv())
        .await
        .expect("viewer connected");

    let tx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let received = tokio::time::timeout(Duration::from_secs(10), async {
        let mut seq = 0u16;
        loop {
            tx.send_to(&opus_packet(seq), audio_in).await.unwrap();
            seq += 1;
            tokio::select! {
                got = got_audio.recv() => return got.unwrap(),
                _ = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
    })
    .await
    .expect("viewer got Opus RTP");
    assert_eq!(
        (
            received.0.as_str(),
            received.1.as_str(),
            received.2.as_str()
        ),
        ("screen-audio", "prysm-screen", "audio/opus")
    );
    assert_eq!(received.3, 3);
    pc.close().await.unwrap();
}
