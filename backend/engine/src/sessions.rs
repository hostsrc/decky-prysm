//! WHEP sessions: `id → (stream name, peer connection)`, with a cap and cleanup.
//!
//! A session ends on DELETE, when its peer goes `failed` or `closed`, or when
//! it has not been `connected` for `expiry` (30 s): either it never connected,
//! or it went `disconnected` and did not come back.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState as State;
use webrtc::peer_connection::RTCPeerConnection;

pub const DEFAULT_EXPIRY: Duration = Duration::from_secs(30);

struct Session {
    name: String,
    pc: Arc<RTCPeerConnection>,
    /// Bumped on every connected/disconnected change; an expiry timer only
    /// acts if nothing changed since it was set.
    epoch: u64,
}

#[derive(Default)]
struct Inner {
    sessions: HashMap<String, Session>,
    /// Offers being answered: they count towards the cap.
    pending: usize,
}

pub struct Sessions {
    inner: Mutex<Inner>,
    max: usize,
    expiry: Duration,
}

/// A slot under the cap, held while an offer is answered.
pub struct Reservation {
    sessions: Arc<Sessions>,
    used: bool,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if !self.used {
            self.sessions.inner.lock().unwrap().pending -= 1;
        }
    }
}

/// A random 128-bit session id, as 32 hex digits.
pub fn new_id() -> String {
    format!("{:032x}", rand::random::<u128>())
}

pub fn is_valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Sessions {
    pub fn new(max: usize, expiry: Duration) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::default(),
            max,
            expiry,
        })
    }

    /// Takes a slot, or `None` when `max` sessions exist or are being set up.
    pub fn try_reserve(self: &Arc<Self>) -> Option<Reservation> {
        let mut inner = self.inner.lock().unwrap();
        if inner.sessions.len() + inner.pending >= self.max {
            return None;
        }
        inner.pending += 1;
        Some(Reservation {
            sessions: Arc::clone(self),
            used: false,
        })
    }

    /// Adds a session in a reserved slot and starts watching its peer.
    pub fn insert(
        self: &Arc<Self>,
        mut slot: Reservation,
        id: String,
        name: String,
        pc: Arc<RTCPeerConnection>,
    ) {
        {
            let mut inner = self.inner.lock().unwrap();
            inner.pending -= 1;
            slot.used = true;
            inner.sessions.insert(
                id.clone(),
                Session {
                    name,
                    pc: Arc::clone(&pc),
                    epoch: 0,
                },
            );
        }
        self.watch(&id, &pc);
        // Dropped if it does not connect in time.
        self.expire_later(id, 0);
    }

    /// Removes the session and closes its peer. False if there was none.
    pub fn close(&self, id: &str) -> bool {
        let removed = self.inner.lock().unwrap().sessions.remove(id);
        match removed {
            Some(s) => {
                tracing::info!("session {id} ({}) closed", s.name);
                // Not awaited: close() fires state callbacks that call back in here.
                tokio::spawn(async move {
                    let _ = s.pc.close().await;
                });
                true
            }
            None => false,
        }
    }

    /// Closes `id` only if it belongs to stream `name`.
    pub fn close_for(&self, name: &str, id: &str) -> bool {
        let belongs = self
            .inner
            .lock()
            .unwrap()
            .sessions
            .get(id)
            .is_some_and(|s| s.name == name);
        belongs && self.close(id)
    }

    /// Closes every session on stream `name` (the stream went away). Returns
    /// how many were closed.
    pub fn close_stream(&self, name: &str) -> usize {
        let ids: Vec<String> = {
            let inner = self.inner.lock().unwrap();
            inner
                .sessions
                .iter()
                .filter(|(_, s)| s.name == name)
                .map(|(id, _)| id.clone())
                .collect()
        };
        ids.iter().filter(|id| self.close(id)).count()
    }

    pub fn count(&self) -> usize {
        self.inner.lock().unwrap().sessions.len()
    }

    pub fn viewers(&self, name: &str) -> usize {
        let inner = self.inner.lock().unwrap();
        inner.sessions.values().filter(|s| s.name == name).count()
    }

    fn bump(&self, id: &str) -> Option<u64> {
        let mut inner = self.inner.lock().unwrap();
        inner.sessions.get_mut(id).map(|s| {
            s.epoch += 1;
            s.epoch
        })
    }

    fn watch(self: &Arc<Self>, id: &str, pc: &RTCPeerConnection) {
        let weak: Weak<Self> = Arc::downgrade(self);
        let id = id.to_string();
        pc.on_peer_connection_state_change(Box::new(move |state: State| {
            let weak = weak.clone();
            let id = id.clone();
            Box::pin(async move {
                let Some(sessions) = weak.upgrade() else {
                    return;
                };
                tracing::debug!("session {id}: peer {state}");
                match state {
                    State::Failed | State::Closed => {
                        sessions.close(&id);
                    }
                    State::Connected => {
                        sessions.bump(&id);
                    }
                    State::Disconnected => {
                        if let Some(epoch) = sessions.bump(&id) {
                            sessions.expire_later(id, epoch);
                        }
                    }
                    _ => {}
                }
            })
        }));
    }

    /// After `expiry`, closes `id` unless its peer is connected or its state
    /// changed since (`epoch`).
    fn expire_later(self: &Arc<Self>, id: String, epoch: u64) {
        let weak = Arc::downgrade(self);
        let expiry = self.expiry;
        tokio::spawn(async move {
            tokio::time::sleep(expiry).await;
            let Some(sessions) = weak.upgrade() else {
                return;
            };
            let pc = {
                let inner = sessions.inner.lock().unwrap();
                match inner.sessions.get(&id) {
                    Some(s) if s.epoch == epoch => Arc::clone(&s.pc),
                    _ => return,
                }
            };
            if pc.connection_state() != State::Connected {
                tracing::info!("session {id}: not connected after {expiry:?}");
                sessions.close(&id);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_128_bit_hex() {
        let a = new_id();
        let b = new_id();
        assert!(is_valid_id(&a), "{a}");
        assert_ne!(a, b);
        for bad in ["", "abc", "../../x", &"g".repeat(32), &"a".repeat(33)] {
            assert!(!is_valid_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn reservations_count_towards_the_cap_until_dropped() {
        let sessions = Sessions::new(2, DEFAULT_EXPIRY);
        let a = sessions.try_reserve().unwrap();
        let b = sessions.try_reserve().unwrap();
        assert!(sessions.try_reserve().is_none());
        drop(a);
        let _c = sessions.try_reserve().unwrap();
        drop(b);
        assert!(sessions.try_reserve().is_some());

        assert!(Sessions::new(0, DEFAULT_EXPIRY).try_reserve().is_none());
    }
}
