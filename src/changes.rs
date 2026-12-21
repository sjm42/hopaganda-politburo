//! A change counter for operator pages. Pages poll it cheaply and refetch themselves only when it moved, so an open
//! tab costs a counter read every few seconds instead of a page render.
//!
//! It moves on every database write (the storage worker compares the connection's `total_changes()` after each job)
//! and after every request that is not a read, which covers state kept only in memory, such as pending enrollments
//! and the enrollment window. Changes that come only from time passing, such as a relay turning missing or the
//! enrollment window closing, are left to the pages' slower fallback refresh. The counter starts from the start time
//! in milliseconds, so a restart never repeats an earlier value.

use std::{
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{extract::Request, http::Method, middleware::Next, response::Response};

static COUNT: AtomicU64 = AtomicU64::new(0);
static BASE: OnceLock<u64> = OnceLock::new();

fn base() -> u64 {
    *BASE.get_or_init(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX / 2))
    })
}

/// Record that something operator pages show may have changed.
pub fn mark() {
    COUNT.fetch_add(1, Ordering::Relaxed);
}

pub fn current() -> u64 {
    base() + COUNT.load(Ordering::Relaxed)
}

/// Middleware: mark a change after every request that may write.
pub async fn after_writes(request: Request, next: Next) -> Response {
    let writes = !matches!(*request.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    let response = next.run(request).await;
    if writes {
        mark();
    }
    response
}
