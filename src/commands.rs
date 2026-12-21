//! One-time relay commands on `relay/R/command`, not retained. They wait here, in memory only, until the MQTT session
//! publishes them: a `pair` command carries a display's code, which Politburo never stores. A command that is not
//! published before its expiry is dropped, since the relay would refuse it anyway.
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use hopaganda_proto::{
    DeviceId,
    managed::{self, RelayCommand},
};

use crate::error::{Error, Result};

/// Commands waiting for the MQTT session, at most this many.
const MAX_QUEUED: usize = 16;

#[derive(Clone, Default)]
pub struct Commands(Arc<Inner>);

#[derive(Default)]
struct Inner {
    queue: Mutex<VecDeque<Outgoing>>,
    connected: AtomicBool,
}

/// An encoded command. No `Debug`: the payload may hold a code.
pub struct Outgoing {
    pub relay: DeviceId,
    pub payload: Vec<u8>,
    pub expires_ms: u64,
}

impl Commands {
    /// Queue a command. Refused while Politburo has no broker session, so the despot learns now instead of waiting
    /// for an expiry.
    pub fn send(&self, command: &RelayCommand) -> Result<()> {
        if !self.connected() {
            return Err(Error::Unavailable);
        }
        let payload = managed::encode(command)?;
        let mut queue = self.0.queue.lock().map_err(|_| Error::Unavailable)?;
        if queue.len() >= MAX_QUEUED {
            return Err(Error::RateLimit);
        }
        queue.push_back(Outgoing {
            relay: command.relay,
            payload,
            expires_ms: command.expires_ms,
        });
        Ok(())
    }

    /// The next command still within its expiry.
    pub fn take(&self, now_ms: u64) -> Option<Outgoing> {
        let mut queue = self.0.queue.lock().ok()?;
        while let Some(command) = queue.pop_front() {
            if command.expires_ms > now_ms {
                return Some(command);
            }
        }
        None
    }

    /// Whether Politburo's MQTT session is subscribed and publishing.
    pub fn connected(&self) -> bool {
        self.0.connected.load(Ordering::Acquire)
    }

    /// Mark the session up or down. Commands queued for a session that ended are dropped: the despot sees the window
    /// expire and can try again.
    pub fn set_connected(&self, connected: bool) {
        self.0.connected.store(connected, Ordering::Release);
        if !connected && let Ok(mut queue) = self.0.queue.lock() {
            queue.clear();
        }
    }
}
