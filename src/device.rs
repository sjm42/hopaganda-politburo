use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    extract::{Path, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use hopaganda_proto::{
    DeviceId,
    managed::{
        self, EnrollmentRequest, ErrorCode, ErrorReply, PairingReply, PairingRequest, RemoteEnrollment, RemoteList,
        RemotePairing, RevisionCheck, Validate,
    },
};
use serde::{Serialize, de::DeserializeOwned};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

use crate::{
    error::{Error, Result},
    files,
    storage::{Channel, Collection, Database, MqttIdentity, Storage, digest},
};

#[derive(Clone)]
pub struct Api {
    store: Storage,
    broker: MqttIdentity,
    limit: Arc<Mutex<HashMap<IpAddr, Bucket>>>,
}

struct Bucket {
    since: Instant,
    requests: u32,
    enrollments: u32,
}

impl Api {
    pub fn new(store: Storage, broker: MqttIdentity) -> Self {
        Self {
            store,
            broker,
            limit: Arc::default(),
        }
    }

    pub fn router(self) -> Router {
        let endpoints = Router::new()
            .route("/enrollments", post(enroll))
            .route("/enrollments/current", get(poll))
            .route("/enrollments/current/collect", post(collect))
            .route("/enrollments/current/confirm", post(confirm))
            .route("/displays/pending", post(pairing))
            .route("/remotes", post(remotes))
            .route("/remotes/enroll", post(enroll_remote))
            .route("/remotes/displays/pending", post(remote_pairing))
            .route("/remotes/{relay}/backup", put(remote_backup))
            .route("/backup", put(backup))
            .route("/firmware/{digest}", get(firmware))
            .route("/revisions", post(revisions))
            .fallback(|| async { DeviceError(Error::NotFound) })
            .method_not_allowed_fallback(|| async { DeviceError(Error::NotFound) })
            .layer(middleware::from_fn_with_state(self.clone(), admit))
            .layer(middleware::from_fn(crate::changes::after_writes))
            .with_state(self);
        Router::new()
            .route("/health", get(|| async { "ok\n" }))
            .nest("/device/v1", endpoints)
            .layer(middleware::from_fn(crate::http::http_version))
    }
}

async fn admit(State(api): State<Api>, request: Request, next: Next) -> DeviceResult<Response> {
    let peer = request
        .extensions()
        .get::<IpAddr>()
        .copied()
        .unwrap_or(Ipv4Addr::LOCALHOST.into());
    let enrollment = request.uri().path().ends_with("/enrollments");
    {
        let mut buckets = api.limit.lock().map_err(|_| Error::Unavailable)?;
        let duration = Duration::from_secs(60);
        if buckets.len() >= 4096 {
            buckets.retain(|_, bucket| bucket.since.elapsed() < duration);
        }
        if buckets.len() >= 4096 && !buckets.contains_key(&peer) {
            return Err(Error::RateLimit.into());
        }
        let reset = || Bucket {
            since: Instant::now(),
            requests: 0,
            enrollments: 0,
        };
        let bucket = buckets.entry(peer).or_insert_with(reset);
        if bucket.since.elapsed() >= duration {
            *bucket = reset();
        }
        if bucket.requests >= 120 || enrollment && bucket.enrollments >= 12 {
            return Err(Error::RateLimit.into());
        }
        bucket.requests += 1;
        bucket.enrollments += u32::from(enrollment);
    }
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

type DeviceResult<T> = std::result::Result<T, DeviceError>;

struct DeviceError(Error);

impl From<Error> for DeviceError {
    fn from(error: Error) -> Self {
        Self(error)
    }
}

impl IntoResponse for DeviceError {
    fn into_response(self) -> Response {
        use ErrorCode as Code;
        use StatusCode as Status;
        let (status, error) = match self.0 {
            Error::UnauthorizedDevice | Error::Unauthenticated => (Status::UNAUTHORIZED, Code::Unauthorized),
            Error::Rejected => (Status::FORBIDDEN, Code::Rejected),
            Error::EnrollmentClosed => (Status::FORBIDDEN, Code::EnrollmentClosed),
            Error::AlreadyActive => (Status::CONFLICT, Code::AlreadyActive),
            Error::NotFound => (Status::NOT_FOUND, Code::NotFound),
            Error::Protocol(hopaganda_proto::Error::TooLarge) => (Status::PAYLOAD_TOO_LARGE, Code::TooLarge),
            Error::DigestMismatch => (Status::BAD_REQUEST, Code::DigestMismatch),
            Error::IdentityMismatch => (Status::UNPROCESSABLE_ENTITY, Code::IdentityMismatch),
            Error::RateLimit | Error::BackupQuota => (Status::TOO_MANY_REQUESTS, Code::RateLimited),
            Error::Invalid(_) | Error::Protocol(_) => (Status::BAD_REQUEST, Code::Invalid),
            _ => (Status::SERVICE_UNAVAILABLE, Code::Unavailable),
        };
        let mut response =
            wire(status, &ErrorReply { error }).unwrap_or_else(|_| Status::SERVICE_UNAVAILABLE.into_response());
        if matches!(error, Code::RateLimited | Code::Unavailable) {
            let delay = if error == Code::RateLimited { "60" } else { "5" };
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static(delay));
        }
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response
    }
}

fn wire(status: StatusCode, value: &(impl Validate + Serialize)) -> DeviceResult<Response> {
    let bytes = managed::encode(value).map_err(Error::from)?;
    Ok((status, [(header::CONTENT_TYPE, "application/json")], bytes).into_response())
}

pub async fn bounded(request: Request, max: usize, content_type: &str) -> Result<Bytes> {
    let headers = request.headers();
    let media = headers
        .get(header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.split(';').next())
        .map(str::trim);
    if media != Some(content_type) {
        return Err(Error::Invalid("unsupported Content-Type"));
    }
    if headers
        .get(header::CONTENT_LENGTH)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.parse::<u64>().ok())
        .is_some_and(|len| len > max as u64)
    {
        return Err(hopaganda_proto::Error::TooLarge.into());
    }
    to_bytes(request.into_body(), max).await.map_err(|error| {
        use std::error::Error as _;
        if error
            .source()
            .is_some_and(|e| e.is::<http_body_util::LengthLimitError>())
        {
            Error::Protocol(hopaganda_proto::Error::TooLarge)
        } else {
            Error::Invalid("request body could not be read")
        }
    })
}

async fn json<T: Validate + DeserializeOwned>(request: Request) -> DeviceResult<T> {
    let bytes = bounded(request, T::MAX_BYTES, "application/json").await?;
    if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
        return Err(Error::Invalid("request body must be an object").into());
    }
    Ok(managed::decode(&bytes).map_err(Error::from)?)
}

fn bearer(headers: &HeaderMap) -> Result<[u8; 32]> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let token = values
        .next()
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .filter(|t| managed::valid_secret(t))
        .ok_or(Error::UnauthorizedDevice)?;
    if values.next().is_some() {
        return Err(Error::UnauthorizedDevice);
    }
    Ok(digest(token))
}

/// Run `action` for the relay that `token` identifies, noting the address its request came from.
async fn with_device<T: Send + 'static>(
    db: &mut Database,
    token: [u8; 32],
    peer: Option<IpAddr>,
    action: impl AsyncFnOnce(&mut Database, DeviceId) -> Result<T>,
) -> Result<T> {
    let relay = db.device_identity(token).await?.ok_or(Error::UnauthorizedDevice)?;
    if let Some(peer) = peer
        && let Err(error) = db.relay_seen_from(relay, Channel::Https, peer).await
    {
        tracing::warn!(%relay, %error, "Could not note the relay's address");
    }
    action(db, relay).await
}

/// The source address of a device request, as the TLS listener records it.
fn peer(request: &Request) -> Option<IpAddr> {
    request.extensions().get::<IpAddr>().copied()
}

async fn enroll(State(api): State<Api>, request: Request) -> DeviceResult<Response> {
    let request: EnrollmentRequest = json(request).await?;
    let reply = api.store.call(move |db| Box::pin(db.enroll(request))).await?;
    wire(StatusCode::ACCEPTED, &reply)
}

async fn poll(State(api): State<Api>, headers: HeaderMap) -> DeviceResult<Response> {
    let session = bearer(&headers)?;
    let reply = api
        .store
        .call(move |db| Box::pin(async move { db.poll_enrollment(session) }))
        .await?;
    wire(StatusCode::OK, &reply)
}

async fn collect(State(api): State<Api>, headers: HeaderMap) -> DeviceResult<Response> {
    let session = bearer(&headers)?;
    let broker = api.broker;
    let reply = api
        .store
        .call(move |db| Box::pin(async move { db.collect(session, &broker) }))
        .await?;
    match reply {
        Collection::Waiting(reply) => wire(StatusCode::ACCEPTED, &reply),
        Collection::Ready(credentials) => wire(StatusCode::OK, &credentials),
    }
}

async fn confirm(State(api): State<Api>, headers: HeaderMap) -> DeviceResult<StatusCode> {
    let token = bearer(&headers)?;
    api.store.call(move |db| Box::pin(db.confirm(token))).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn pairing(State(api): State<Api>, request: Request) -> DeviceResult<Response> {
    let token = bearer(request.headers())?;
    let peer = peer(&request);
    let pairing: PairingRequest = json(request).await?;
    let state = api
        .store
        .call(move |db| {
            Box::pin(with_device(db, token, peer, async move |db, relay| {
                db.pending_pairing(relay, pairing).await
            }))
        })
        .await?;
    wire(StatusCode::OK, &PairingReply { state })
}

async fn remotes(State(api): State<Api>, request: Request) -> DeviceResult<Response> {
    let token = bearer(request.headers())?;
    let peer = peer(&request);
    let list: RemoteList = json(request).await?;
    let reply = api
        .store
        .call(move |db| {
            Box::pin(with_device(db, token, peer, async move |db, bridge| {
                db.remote_list(bridge, list).await
            }))
        })
        .await?;
    wire(StatusCode::OK, &reply)
}

async fn enroll_remote(State(api): State<Api>, request: Request) -> DeviceResult<Response> {
    let token = bearer(request.headers())?;
    let peer = peer(&request);
    let enrollment: RemoteEnrollment = json(request).await?;
    let reply = api
        .store
        .call(move |db| {
            Box::pin(with_device(db, token, peer, async move |db, bridge| {
                db.enroll_remote(bridge, enrollment).await
            }))
        })
        .await?;
    wire(StatusCode::OK, &reply)
}

async fn remote_pairing(State(api): State<Api>, request: Request) -> DeviceResult<Response> {
    let token = bearer(request.headers())?;
    let peer = peer(&request);
    let pairing: RemotePairing = json(request).await?;
    let state = api
        .store
        .call(move |db| {
            Box::pin(with_device(db, token, peer, async move |db, bridge| {
                db.remote_pairing(bridge, pairing).await
            }))
        })
        .await?;
    wire(StatusCode::OK, &PairingReply { state })
}

async fn revisions(State(api): State<Api>, request: Request) -> DeviceResult<Response> {
    let token = bearer(request.headers())?;
    let peer = peer(&request);
    let check: RevisionCheck = json(request).await?;
    let reply = api
        .store
        .call(move |db| {
            Box::pin(with_device(db, token, peer, async move |db, relay| {
                db.revision_check(relay, check).await
            }))
        })
        .await?;
    wire(StatusCode::OK, &reply)
}

async fn backup(State(api): State<Api>, request: Request) -> DeviceResult<StatusCode> {
    store_backup(api, None, request).await
}

async fn remote_backup(
    State(api): State<Api>,
    Path(relay): Path<String>,
    request: Request,
) -> DeviceResult<StatusCode> {
    let relay = relay.parse().map_err(|_| Error::NotFound)?;
    store_backup(api, Some(relay), request).await
}

/// The backup of the relay that sends it, or of a remote one it is the bridge of.
async fn store_backup(api: Api, remote: Option<DeviceId>, request: Request) -> DeviceResult<StatusCode> {
    let token = bearer(request.headers())?;
    let peer = peer(&request);
    let initial = api
        .store
        .call(move |db| Box::pin(db.device_identity(token)))
        .await?
        .ok_or(Error::UnauthorizedDevice)?;
    let header = request
        .headers()
        .get("content-digest")
        .and_then(|value| value.to_str().ok())
        .ok_or(Error::Invalid("missing Content-Digest"))?
        .to_owned();
    let bytes = bounded(request, managed::MAX_ARCHIVE_BYTES, "application/octet-stream").await?;
    let metadata = files::archive_metadata(remote.unwrap_or(initial), &bytes, &header)?;
    let created = api
        .store
        .call(move |db| {
            Box::pin(with_device(db, token, peer, async move |db, relay| match remote {
                None => db.write_backup(relay, relay, metadata, bytes.to_vec()).await,
                Some(remote) => db.remote_backup(relay, remote, metadata, bytes.to_vec()).await,
            }))
        })
        .await?;
    Ok(if created { StatusCode::CREATED } else { StatusCode::OK })
}

async fn firmware(State(api): State<Api>, Path(path): Path<String>, request: Request) -> DeviceResult<Response> {
    let headers = request.headers().clone();
    let peer = peer(&request);
    let token = bearer(&headers)?;
    let digest = files::fingerprint(&path)?;
    let (file, size) = api
        .store
        .call(move |db| {
            Box::pin(async move {
                // A remote relay is on somebody's phone here, not on its own network.
                if let Some(remote) = db.download_identity(token).await? {
                    return db.firmware_for(remote, digest).await;
                }
                with_device(db, token, peer, async move |db, relay| {
                    db.firmware_for(relay, digest).await
                })
                .await
            })
        })
        .await?;
    let range = match headers.get(header::RANGE) {
        None => None,
        Some(value) => {
            let Some(range) = value.to_str().ok().and_then(|value| files::parse_range(value, size)) else {
                let mut response = wire(
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    &ErrorReply {
                        error: ErrorCode::Invalid,
                    },
                )?;
                let content = HeaderValue::from_str(&format!("bytes */{size}")).map_err(|_| Error::Unavailable)?;
                response.headers_mut().insert(header::CONTENT_RANGE, content);
                return Ok(response);
            };
            Some(range)
        }
    };
    let file = files::read_blob(&file, size)?;
    let mut file = tokio::fs::File::from_std(file);
    let (start, end) = range.unwrap_or((0, size - 1));
    file.seek(std::io::SeekFrom::Start(start)).await.map_err(Error::from)?;
    let length = end - start + 1;
    let body = Body::from_stream(ReaderStream::new(file.take(length)));
    let status = if range.is_some() {
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };
    let mut response = (
        status,
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
            (header::ACCEPT_RANGES, "bytes".to_owned()),
            (header::CONTENT_LENGTH, length.to_string()),
            (header::ETAG, format!("\"{path}\"")),
        ],
        body,
    )
        .into_response();
    if range.is_some() {
        let content = HeaderValue::from_str(&format!("bytes {start}-{end}/{size}")).map_err(|_| Error::Unavailable)?;
        response.headers_mut().insert(header::CONTENT_RANGE, content);
    }
    Ok(response)
}
