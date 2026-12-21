use std::sync::Arc;

use axum::{
    Form, Json, Router,
    extract::{DefaultBodyLimit, Extension, Path, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, Version, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post, put},
};
use hopaganda_proto::json;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tera::{Context, Tera};

use crate::{
    auth::{self, Auth, LOGIN_COOKIE, SESSION_COOKIE, Session},
    content::{self, IfMatch, Submission},
    error::{Error, Result},
    storage::{Object, Storage},
};

/// Static files served under `/assets/`, compiled in. Text assets are kept only as the gzip copy `build.rs` makes;
/// the logo is a PNG and already compressed.
#[derive(Clone, Copy)]
enum Bytes {
    Gzip(&'static [u8]),
    Plain(&'static [u8]),
}

type Asset = (&'static str, &'static str, Bytes);
const ASSETS: [Asset; 5] = [
    (
        "content.js",
        "text/javascript; charset=utf-8",
        Bytes::Gzip(include_bytes!(concat!(env!("OUT_DIR"), "/content.js.gz"))),
    ),
    (
        "live.js",
        "text/javascript; charset=utf-8",
        Bytes::Gzip(include_bytes!(concat!(env!("OUT_DIR"), "/live.js.gz"))),
    ),
    (
        "operator.css",
        "text/css; charset=utf-8",
        Bytes::Gzip(include_bytes!(concat!(env!("OUT_DIR"), "/operator.css.gz"))),
    ),
    (
        "logo.png",
        "image/png",
        Bytes::Plain(include_bytes!("../images/hopaganda-logo.png")),
    ),
    (
        "favicon.svg",
        "image/svg+xml",
        Bytes::Gzip(include_bytes!(concat!(env!("OUT_DIR"), "/favicon.svg.gz"))),
    ),
];

/// Page templates, gzipped by `build.rs`.
const TEMPLATES: [(&str, &[u8]); 11] = [
    ("base.html", include_bytes!(concat!(env!("OUT_DIR"), "/base.html.gz"))),
    ("login.html", include_bytes!(concat!(env!("OUT_DIR"), "/login.html.gz"))),
    (
        "manage.html",
        include_bytes!(concat!(env!("OUT_DIR"), "/manage.html.gz")),
    ),
    ("relay.html", include_bytes!(concat!(env!("OUT_DIR"), "/relay.html.gz"))),
    (
        "firmware.html",
        include_bytes!(concat!(env!("OUT_DIR"), "/firmware.html.gz")),
    ),
    (
        "content.html",
        include_bytes!(concat!(env!("OUT_DIR"), "/content.html.gz")),
    ),
    (
        "content-edit.html",
        include_bytes!(concat!(env!("OUT_DIR"), "/content-edit.html.gz")),
    ),
    ("fleet.html", include_bytes!(concat!(env!("OUT_DIR"), "/fleet.html.gz"))),
    ("sites.html", include_bytes!(concat!(env!("OUT_DIR"), "/sites.html.gz"))),
    (
        "display-status.html",
        include_bytes!(concat!(env!("OUT_DIR"), "/display-status.html.gz")),
    ),
    (
        "firmware-rollout.html",
        include_bytes!(concat!(env!("OUT_DIR"), "/firmware-rollout.html.gz")),
    ),
];

const ASSET_CACHE: &str = "public, max-age=31536000, immutable";

/// Unpack a gzip member as `build.rs` writes it: a 10-byte header without optional fields, raw deflate and an 8-byte
/// trailer.
fn gunzip(gzip: &[u8]) -> Option<Vec<u8>> {
    let (header, rest) = gzip.split_at_checked(10)?;
    if header[..4] != [0x1f, 0x8b, 8, 0] {
        return None;
    }
    let deflate = rest.get(..rest.len().checked_sub(8)?)?;
    miniz_oxide::inflate::decompress_to_vec(deflate).ok()
}

/// Serve an asset: gzipped as stored when the client accepts it, otherwise unpacked for this response.
fn asset((_, kind, bytes): Asset, headers: &HeaderMap) -> Response {
    let gzip = match bytes {
        Bytes::Plain(plain) => {
            return (
                [(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, ASSET_CACHE)],
                plain,
            )
                .into_response();
        }
        Bytes::Gzip(gzip) => gzip,
    };
    let accepts = headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|value| value.to_str().ok())
        .is_some_and(accepts_gzip);
    let fixed = [
        (header::CONTENT_TYPE, kind),
        (header::CACHE_CONTROL, ASSET_CACHE),
        (header::VARY, "Accept-Encoding"),
    ];
    if accepts {
        return (fixed, [(header::CONTENT_ENCODING, "gzip")], gzip).into_response();
    }
    match gunzip(gzip) {
        Some(plain) => (fixed, plain).into_response(),
        None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Whether an `Accept-Encoding` header allows gzip, by name or by `*`, with a nonzero quality.
fn accepts_gzip(header: &str) -> bool {
    let mut wildcard = false;
    for entry in header.split(',') {
        let (coding, quality) = match entry.split_once(';') {
            Some((coding, params)) => (
                coding,
                params
                    .trim()
                    .split_once('=')
                    .is_some_and(|(key, value)| key.trim().eq_ignore_ascii_case("q") && positive_quality(value)),
            ),
            None => (entry, true),
        };
        if coding.trim().eq_ignore_ascii_case("gzip") {
            return quality;
        }
        if coding.trim() == "*" {
            wildcard = quality;
        }
    }
    wildcard
}

fn positive_quality(value: &str) -> bool {
    // HTTP quality values have a range of 0 to 1 and at most three decimal digits.
    match value.trim().as_bytes() {
        b"1" => true,
        [b'1', b'.', fraction @ ..] => fraction.len() <= 3 && fraction.iter().all(|&digit| digit == b'0'),
        [b'0', b'.', fraction @ ..] => {
            fraction.len() <= 3
                && fraction.iter().all(u8::is_ascii_digit)
                && fraction.iter().any(|&digit| digit != b'0')
        }
        _ => false,
    }
}

/// A short digest of every asset. Templates link `/assets/<name>?v=<tag>`, so a new build changes each URL and the
/// browser fetches the new files instead of using cached ones.
fn asset_tag() -> String {
    let mut digest = Sha256::new();
    for (name, _, bytes) in ASSETS {
        let (Bytes::Gzip(bytes) | Bytes::Plain(bytes)) = bytes;
        digest.update(name.as_bytes());
        digest.update(bytes);
    }
    hex::encode(&digest.finalize()[..5])
}

#[derive(Clone)]
pub(crate) struct Operator {
    pub(crate) storage: Storage,
    pub(crate) auth: Auth,
    pub(crate) templates: Arc<Tera>,
    pub(crate) setup: Option<crate::operator::Setup>,
}

pub fn operator(storage: Storage, auth: Auth, setup: Option<crate::operator::Setup>) -> Result<Router> {
    let mut templates = Tera::default();
    let tag = asset_tag();
    templates.register_function("asset", move |args: tera::Kwargs, _: &tera::State| {
        let name: &str = args.must_get("name")?;
        if !ASSETS.iter().any(|(known, _, _)| *known == name) {
            return Err(tera::Error::message(format!("unknown asset {name:?}")));
        }
        Ok(format!("/assets/{name}?v={tag}"))
    });
    // The templates are compiled in gzipped and unpacked once here.
    let mut sources = Vec::with_capacity(TEMPLATES.len());
    for (name, gzip) in TEMPLATES {
        let text = gunzip(gzip)
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .ok_or(Error::Invalid("a compiled-in page template is damaged"))?;
        sources.push((name, text));
    }
    templates.add_raw_templates(sources)?;
    let state = Operator {
        storage,
        auth,
        setup,
        templates: Arc::new(templates),
    };
    let api = Router::new()
        .route("/api/v1/session", get(session_info))
        .route("/api/v1/changes", get(changes))
        .route("/api/v1/content", post(create))
        .route("/api/v1/content/preview.png", post(preview_draft))
        .route("/api/v1/content/{id}", get(inspect).put(replace))
        .route("/api/v1/content/{id}/preview.png", get(preview))
        .route("/api/v1/relays/{id}/default", put(assign))
        .route_layer(middleware::from_fn_with_state(state.auth.clone(), authorize_api));
    let mut router = Router::new();
    for entry in ASSETS {
        // Pages name assets with a content version, so the browser may keep them as long as it likes.
        router = router.route(
            &format!("/assets/{}", entry.0),
            get(async move |headers: HeaderMap| asset(entry, &headers)),
        );
    }
    Ok(router
        .route("/", get(home))
        .route("/login", get(login_page).post(login))
        .route("/logout", post(logout))
        .merge(api)
        .merge(crate::operator::routes())
        .with_state(state)
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(middleware::from_fn(crate::changes::after_writes))
        .layer(middleware::from_fn(sign_in_pages))
        .layer(middleware::from_fn(operator_headers))
        .layer(middleware::from_fn(http_version)))
}

async fn operator_headers(request: Request, next: Next) -> Response {
    // Read before the handler, so a change made while a page renders makes the page refetch once more.
    let changes = crate::changes::current();
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(&changes.to_string()) {
        headers.insert("x-politburo-changes", value);
    }
    // Assets set their own caching; everything else is per session and never stored.
    if !headers.contains_key(header::CACHE_CONTROL) {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; style-src 'self'; img-src 'self' blob:; script-src 'self'; connect-src 'self'; form-action 'self'; \
             frame-ancestors 'none'; base-uri 'none'",
        ),
    );
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    response
}

/// Pages answer a missing or expired session, as after a restart, with the sign-in page, which returns to the page
/// afterwards. The API keeps its JSON 401.
async fn sign_in_pages(request: Request, next: Next) -> Response {
    let path = request.uri().path().to_owned();
    let page = request.method() == Method::GET;
    let response = next.run(request).await;
    if response.status() != StatusCode::UNAUTHORIZED || path.starts_with("/api/") || path == "/login" {
        return response;
    }
    match local_path(&path).filter(|_| page) {
        Some(back) if back != "/" => Redirect::to(&format!("/login?next={back}")).into_response(),
        _ => Redirect::to("/login").into_response(),
    }
}

/// A page to return to after sign-in: a local path of plain characters only, so it never leaves Politburo and needs
/// no escaping in a query.
fn local_path(path: &str) -> Option<&str> {
    let plain = path.bytes().all(|b| b.is_ascii_alphanumeric() || b"/_.-".contains(&b));
    (plain && path.starts_with('/') && !path.starts_with("//") && path != "/login").then_some(path)
}

/// The value of `name` in a query of plain `key=value` pairs.
fn query_value<'a>(uri: &'a Uri, name: &str) -> Option<&'a str> {
    uri.query()?
        .split('&')
        .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
}

pub(crate) async fn http_version(request: Request, next: Next) -> Response {
    if request.version() != Version::HTTP_11 {
        return StatusCode::HTTP_VERSION_NOT_SUPPORTED.into_response();
    }
    next.run(request).await
}

async fn authorize_api(State(auth): State<Auth>, mut request: Request, next: Next) -> Result<Response> {
    let session = auth.session(request.headers())?;
    if !request.method().is_safe() {
        let token = request
            .headers()
            .get("x-csrf-token")
            .and_then(|v| v.to_str().ok())
            .ok_or(Error::Csrf)?;
        auth::verify_csrf(&session.csrf, token)?;
    }
    request.extensions_mut().insert(session);
    Ok(next.run(request).await)
}

/// Fleet is the front page.
async fn home(State(app): State<Operator>, headers: HeaderMap) -> Result<Response> {
    match app.auth.session(&headers) {
        Ok(_) => Ok(Redirect::to("/fleet").into_response()),
        Err(Error::Unauthenticated) => Ok(Redirect::to("/login").into_response()),
        Err(error) => Err(error),
    }
}

async fn login_page(State(app): State<Operator>, uri: Uri) -> Result<Response> {
    let csrf = auth::random_token()?;
    let mut context = Context::new();
    context.insert("csrf", &csrf);
    context.insert("next", &query_value(&uri, "next").and_then(local_path));
    let problem = match query_value(&uri, "error") {
        Some("credentials") => Some("Wrong username or password."),
        Some("expired") => Some("The sign-in form expired. Try again."),
        Some("busy") => Some("Too many attempts. Wait half a minute and try again."),
        _ => None,
    };
    context.insert("problem", &problem);
    let mut response = Html(app.templates.render("login.html", &context)?).into_response();
    set_cookie(&mut response, LOGIN_COOKIE, &csrf, 600)?;
    Ok(response)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    username: String,
    password: String,
    csrf: String,
    #[serde(default)]
    next: String,
}

async fn login(State(app): State<Operator>, headers: HeaderMap, Form(form): Form<Login>) -> Result<Response> {
    let next = local_path(&form.next).map(str::to_owned);
    let attempt = async {
        let token = auth::cookie(&headers, LOGIN_COOKIE).ok_or(Error::Csrf)?;
        auth::verify_csrf(token, &form.csrf)?;
        app.auth.login(form.username, form.password).await
    };
    let session = match attempt.await {
        Ok(session) => session,
        Err(error) => {
            let reason = match error {
                Error::Unauthenticated => "credentials",
                Error::Csrf => "expired",
                Error::RateLimit => "busy",
                error => return Err(error),
            };
            let back = next.map(|path| format!("&next={path}")).unwrap_or_default();
            return Ok(Redirect::to(&format!("/login?error={reason}{back}")).into_response());
        }
    };
    let mut response = Redirect::to(next.as_deref().unwrap_or("/fleet")).into_response();
    set_cookie(&mut response, SESSION_COOKIE, &session, 8 * 60 * 60)?;
    set_cookie(&mut response, LOGIN_COOKIE, "", 0)?;
    Ok(response)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Logout {
    csrf: String,
}

async fn logout(State(app): State<Operator>, headers: HeaderMap, Form(form): Form<Logout>) -> Result<Response> {
    let session = app.auth.session(&headers)?;
    auth::verify_csrf(&session.csrf, &form.csrf)?;
    app.auth.logout(&headers)?;
    let mut response = Redirect::to("/login").into_response();
    set_cookie(&mut response, SESSION_COOKIE, "", 0)?;
    Ok(response)
}

fn set_cookie(response: &mut Response, name: &str, value: &str, max_age: u64) -> Result<()> {
    let header = auth::set_cookie(name, value, max_age)
        .parse()
        .map_err(|_| Error::Invalid("invalid cookie value"))?;
    response.headers_mut().append(header::SET_COOKIE, header);
    Ok(())
}

/// The page change counter. A signed-out caller gets the API's 401, which tells an open page its session ended.
async fn changes() -> Json<Value> {
    Json(json!({ "changes": crate::changes::current() }))
}

async fn session_info(Extension(session): Extension<Session>) -> Json<Value> {
    Json(json!({ "username": "despot", "csrf_token": session.csrf }))
}

async fn create(State(app): State<Operator>, Json(body): Json<json::Strict>) -> Result<Response> {
    let (name, operation) = input::<Submission>(body)?.into_parts()?;
    let object = app.storage.call(move |db| Box::pin(db.create(name, operation))).await?;
    let location = format!("/api/v1/content/{}", object.id);
    let mut response = object_response(StatusCode::CREATED, object)?;
    insert_header(&mut response, header::LOCATION, &location)?;
    Ok(response)
}

async fn inspect(State(app): State<Operator>, Path(id): Path<i64>) -> Result<Response> {
    let object = app.storage.call(move |db| Box::pin(db.object(id))).await?;
    object_response(StatusCode::OK, object)
}

async fn replace(
    State(app): State<Operator>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(body): Json<json::Strict>,
) -> Result<Response> {
    let values = headers.get_all(header::IF_MATCH);
    if values.iter().next().is_none() {
        return Err(Error::Precondition);
    }
    let tags = values
        .iter()
        .map(|value| value.to_str().map_err(|_| Error::Invalid("invalid If-Match header")))
        .collect::<Result<Vec<_>>>()?
        .join(",");
    let condition = IfMatch::parse(&tags)?;
    let (name, operation) = input::<Submission>(body)?.into_parts()?;
    let object = app
        .storage
        .call(move |db| Box::pin(db.replace(id, condition, name, operation)))
        .await?;
    object_response(StatusCode::OK, object)
}

fn object_response(status: StatusCode, object: Object) -> Result<Response> {
    let mut view = json!({
        "id": object.id,
        "name": object.name,
        "version": object.version,
        "updated_ms": object.updated_ms,
        "operation": match object.operation {
            hopaganda_proto::Operation::Blank => "blank",
            hopaganda_proto::Operation::RemoveOverride => "remove_override",
            _ => "set",
        },
    });
    if let Some((template, revision, values)) = json::values(&object.operation)? {
        view["template_id"] = json!(template);
        view["template_revision"] = json!(revision);
        view["values"] = values;
    }
    let mut response = (status, Json(view)).into_response();
    insert_header(&mut response, header::ETAG, &object.etag())?;
    Ok(response)
}

async fn preview(State(app): State<Operator>, Path(id): Path<i64>) -> Result<impl IntoResponse> {
    let object = app.storage.call(move |db| Box::pin(db.object(id))).await?;
    preview_image(object.operation).await
}

async fn preview_draft(State(app): State<Operator>, Json(body): Json<json::Strict>) -> Result<impl IntoResponse> {
    let (_, operation) = input::<Submission>(body)?.into_parts()?;
    let operation = app
        .storage
        .call(move |db| {
            Box::pin(async move {
                db.check_content_size(&operation).await?;
                Ok(operation)
            })
        })
        .await?;
    preview_image(operation).await
}

async fn preview_image(operation: hopaganda_proto::Operation<'static>) -> Result<impl IntoResponse> {
    let png = tokio::task::spawn_blocking(move || {
        let image = content::render_operation(&operation)?
            .ok_or(Error::Invalid("remove_override has no standalone preview"))?;
        image.frame.to_png().map_err(|error| Error::Png(Box::new(error)))
    })
    .await??;
    let preview = header::HeaderName::from_static("x-hopaganda-preview");
    Ok(([(header::CONTENT_TYPE, "image/png"), (preview, "reference")], png))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DefaultContent {
    content_id: i64,
}

async fn assign(
    State(app): State<Operator>,
    Path(id): Path<String>,
    Json(body): Json<json::Strict>,
) -> Result<impl IntoResponse> {
    let relay = id.parse()?;
    let body: DefaultContent = input(body)?;
    let result = app
        .storage
        .call(move |db| Box::pin(db.assign(relay, body.content_id)))
        .await?;
    Ok(Json(result))
}

fn input<T: DeserializeOwned>(json::Strict(body): json::Strict) -> Result<T> {
    if !body.is_object() {
        return Err(Error::Invalid("request body must be a JSON object"));
    }
    serde_json::from_value(body).map_err(|_| Error::Invalid("request has missing or invalid fields"))
}

fn insert_header(response: &mut Response, name: header::HeaderName, value: &str) -> Result<()> {
    response.headers_mut().insert(
        name,
        value.parse().map_err(|_| Error::Invalid("invalid response header"))?,
    );
    Ok(())
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let status = match self {
            Self::Invalid(_) => StatusCode::BAD_REQUEST,
            Self::Conflict(_) => StatusCode::CONFLICT,
            Self::PolicyField { .. } => StatusCode::UNPROCESSABLE_ENTITY,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::Stale => StatusCode::PRECONDITION_FAILED,
            Self::Precondition => StatusCode::PRECONDITION_REQUIRED,
            Self::Unauthenticated => StatusCode::UNAUTHORIZED,
            Self::Csrf => StatusCode::FORBIDDEN,
            Self::RateLimit => StatusCode::TOO_MANY_REQUESTS,
            Self::Protocol(hopaganda_proto::Error::TooLarge) => StatusCode::PAYLOAD_TOO_LARGE,
            Self::Protocol(_) | Self::Render(_) => StatusCode::UNPROCESSABLE_ENTITY,
            _ => {
                tracing::error!(error = %self, "operator request failed");
                StatusCode::INTERNAL_SERVER_ERROR
            }
        };
        let message = if status.is_server_error() {
            "internal service error".into()
        } else {
            self.to_string()
        };
        let mut response = (status, Json(json!({ "error": message }))).into_response();
        if status == StatusCode::TOO_MANY_REQUESTS {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
        }
        response
    }
}
