//! Prysm Engine: low-latency WebRTC streaming for Steam Deck.
//!
//! Architecture (now):
//!   FFmpeg (kmsgrab → VAAPI H.264) → RTP on 127.0.0.1:<port> per stream
//!   → prysm-engine (one WebRTC track per stream) → browsers over WHEP
//!
//! Architecture (later, docs/specs/native-pipewire-capture.md):
//!   PipeWire (Gamescope) → DMA-BUF → VAAPI encode → WebRTC → Browser

pub mod capture;
pub mod pair;
pub mod players;
pub mod procinfo;
pub mod rtc;
pub mod server;
pub mod sessions;
pub mod streams;
