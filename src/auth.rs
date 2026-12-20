use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use argon2::{
    Argon2, PasswordHash, PasswordHasher, PasswordVerifier,
    password_hash::{Error as HashError, SaltString},
};
use axum::http::{HeaderMap, header::COOKIE};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::Semaphore;

use crate::error::{Error, Result};

pub const SESSION_COOKIE: &str = "__Host-politburo";
pub const LOGIN_COOKIE: &str = "__Host-politburo-login";
const SESSION_LIFE: Duration = Duration::from_secs(8 * 60 * 60);
const ATTEMPT_WINDOW: Duration = Duration::from_secs(30);
const ATTEMPTS: u8 = 5;
const MAX_SESSIONS: usize = 128;

#[derive(Clone)]
pub struct Auth(Arc<Inner>);

struct Inner {
    password_hash: String,
    sessions: Mutex<HashMap<[u8; 32], Session>>,
    attempts: Mutex<(Instant, u8)>,
    verifier: Arc<Semaphore>,
}

#[derive(Clone)]
pub struct Session {
    pub csrf: String,
    expires: Instant,
}

impl Auth {
    pub fn new(password_hash: String) -> Result<Self> {
        let hash = PasswordHash::new(&password_hash).map_err(Error::Password)?;
        if hash.algorithm.as_str() != "argon2id" {
            return Err(Error::Invalid("despot password hash must use Argon2id"));
        }
        Ok(Self(Arc::new(Inner {
            password_hash,
            sessions: Mutex::default(),
            attempts: Mutex::new((Instant::now(), 0)),
            verifier: Arc::new(Semaphore::new(1)),
        })))
    }

    pub async fn login(&self, user: String, password: String) -> Result<String> {
        {
            let mut attempts = self.0.attempts.lock().map_err(|_| Error::StorageOffline)?;
            if attempts.0.elapsed() >= ATTEMPT_WINDOW {
                *attempts = (Instant::now(), 0);
            }
            if attempts.1 >= ATTEMPTS {
                return Err(Error::RateLimit);
            }
            attempts.1 += 1;
        }
        let permit = self
            .0
            .verifier
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::RateLimit)?;
        if password.len() > 256 {
            return Err(Error::Unauthenticated);
        }
        let auth = self.clone();
        let correct = tokio::task::spawn_blocking(move || {
            // Keep the worker bound even if the request carrying it is dropped.
            let _permit = permit;
            let hash = PasswordHash::new(&auth.0.password_hash).map_err(Error::Password)?;
            match Argon2::default().verify_password(password.as_bytes(), &hash) {
                Ok(()) => Ok(user == "despot"),
                Err(HashError::Password) => Ok(false),
                Err(error) => Err(Error::Password(error)),
            }
        })
        .await??;
        if !correct {
            return Err(Error::Unauthenticated);
        }

        let token = random_token()?;
        let session = Session {
            csrf: random_token()?,
            expires: Instant::now() + SESSION_LIFE,
        };
        let mut sessions = self.0.sessions.lock().map_err(|_| Error::StorageOffline)?;
        sessions.retain(|_, session| session.expires > Instant::now());
        if sessions.len() >= MAX_SESSIONS
            && let Some(oldest) = sessions.iter().min_by_key(|(_, s)| s.expires).map(|(key, _)| *key)
        {
            sessions.remove(&oldest);
        }
        sessions.insert(digest(&token), session);
        Ok(token)
    }

    pub fn session(&self, headers: &HeaderMap) -> Result<Session> {
        let token = cookie(headers, SESSION_COOKIE).ok_or(Error::Unauthenticated)?;
        self.0
            .sessions
            .lock()
            .map_err(|_| Error::StorageOffline)?
            .get(&digest(token))
            .filter(|session| session.expires > Instant::now())
            .cloned()
            .ok_or(Error::Unauthenticated)
    }

    pub fn logout(&self, headers: &HeaderMap) -> Result<()> {
        if let Some(token) = cookie(headers, SESSION_COOKIE) {
            self.0
                .sessions
                .lock()
                .map_err(|_| Error::StorageOffline)?
                .remove(&digest(token));
        }
        Ok(())
    }
}

pub fn hash_password(password: &str) -> Result<String> {
    if !(15..=256).contains(&password.len()) {
        return Err(Error::Invalid("password must be 15–256 UTF-8 bytes"));
    }
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(Error::Random)?;
    let salt = SaltString::encode_b64(&random).map_err(Error::Password)?;
    Ok(Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(Error::Password)?
        .to_string())
}

pub fn random_token() -> Result<String> {
    let mut random = [0; 32];
    getrandom::fill(&mut random).map_err(Error::Random)?;
    Ok(hex::encode(random))
}

pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut matching = headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|header| header.to_str().ok())
        .flat_map(|header| header.split(';'))
        .filter_map(|field| field.trim().split_once('='))
        .filter_map(|(key, value)| (key == name).then_some(value));
    let value = matching.next()?;
    (matching.next().is_none() && value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())).then_some(value)
}

pub fn set_cookie(name: &str, value: &str, max_age: u64) -> String {
    format!("{name}={value}; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age={max_age}")
}

pub fn verify_csrf(expected: &str, actual: &str) -> Result<()> {
    if expected.as_bytes().ct_eq(actual.as_bytes()).into() {
        Ok(())
    } else {
        Err(Error::Csrf)
    }
}

fn digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}
