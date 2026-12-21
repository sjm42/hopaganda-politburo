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
use tera::{Context, Tera};

use crate::{
    auth::{self, Auth, LOGIN_COOKIE, SESSION_COOKIE, Session},
    content::{self, IfMatch, Submission},
    error::{Error, Result},
    storage::{Object, Storage},
};

#[derive(Clone)]
pub(crate) struct Operator {
    pub(crate) storage: Storage,
    pub(crate) auth: Auth,
    pub(crate) templates: Arc<Tera>,
    pub(crate) setup: Option<crate::operator::Setup>,
}

pub fn operator(storage: Storage, auth: Auth, setup: Option<crate::operator::Setup>) -> Result<Router> {
    let mut templates = Tera::default();
    templates.add_raw_templates([
        ("base.html", include_str!("../templates/base.html")),
        ("login.html", include_str!("../templates/login.html")),
        ("manage.html", include_str!("../templates/manage.html")),
        ("relay.html", include_str!("../templates/relay.html")),
        ("firmware.html", include_str!("../templates/firmware.html")),
        ("content.html", include_str!("../templates/content.html")),
        ("content-edit.html", include_str!("../templates/content-edit.html")),
        ("fleet.html", include_str!("../templates/fleet.html")),
        ("sites.html", include_str!("../templates/sites.html")),
        ("display-status.html", include_str!("../templates/display-status.html")),
        (
            "firmware-rollout.html",
            include_str!("../templates/firmware-rollout.html"),
        ),
    ])?;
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
    Ok(Router::new()
        .route("/", get(home))
        .route("/login", get(login_page).post(login))
        .route("/logout", post(logout))
        .route(
            "/assets/content.js",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../templates/content.js"),
                )
            }),
        )
        .route(
            "/assets/live.js",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../templates/live.js"),
                )
            }),
        )
        .route(
            "/assets/operator.css",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../templates/operator.css"),
                )
            }),
        )
        .route(
            "/assets/logo.png",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "image/png")],
                    include_bytes!("../images/hopaganda-logo.png").as_slice(),
                )
            }),
        )
        .route(
            "/assets/favicon.svg",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "image/svg+xml")],
                    include_str!("../images/favicon.svg"),
                )
            }),
        )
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
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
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
