use axum::{
    Form, Router,
    extract::{DefaultBodyLimit, Multipart, Path, State},
    http::HeaderMap,
    response::{Html, Redirect},
    routing::{get, post},
};
use hopaganda_proto::{
    DeviceId,
    firmware::MAX_PACKAGE_BYTES,
    managed::WifiProfile,
    settings::{DisplaySettings, TokenHash},
};
use serde::Deserialize;
use tera::Context;

use crate::{
    auth::{self, Session},
    error::{Error, Result},
    files::{self, Firmware},
    http::Operator,
    storage::{ImportChoices, MqttIdentity, Policy},
};

mod author;

#[derive(Clone)]
pub struct Setup {
    pub broker: MqttIdentity,
    pub fingerprint: String,
}

pub fn routes() -> Router<Operator> {
    Router::new()
        .merge(author::routes())
        .route("/fleet", get(fleet))
        .route("/manage", get(index))
        .route("/manage/window", post(window))
        .route("/manage/enrollments/{id}", post(enrollment))
        .route(
            "/manage/relays/{id}",
            get(relay_page).merge(post(settings).layer(DefaultBodyLimit::max(80 * 1024))),
        )
        .route("/manage/relays/{id}/displays/{display}", post(pairing))
        .route("/manage/relays/{id}/revoke", post(revoke))
        .route("/manage/relays/{id}/unfence", post(unfence))
        .route(
            "/manage/firmware",
            post(upload).layer(DefaultBodyLimit::max(MAX_PACKAGE_BYTES as usize + 16 * 1024)),
        )
}

async fn fleet(State(app): State<Operator>, headers: HeaderMap) -> Result<Html<String>> {
    let checked = session(&app, &headers)?;
    let rows = app.storage.call(|db| Box::pin(db.fleet())).await?;
    let mut context = view(&checked);
    context.insert("navigation", "fleet");
    context.insert("rows", &rows);
    Ok(Html(app.templates.render("fleet.html", &context)?))
}

async fn index(State(app): State<Operator>, headers: HeaderMap) -> Result<Html<String>> {
    let checked = session(&app, &headers)?;
    let (window, enrollments, relays, files, now) = app
        .storage
        .call(|db| {
            Box::pin(async move {
                let (window, enrollments) = db.enrollment_rows()?;
                Ok((
                    window,
                    enrollments,
                    db.relay_rows().await?,
                    db.firmware_rows().await?,
                    crate::storage::now_ms()?,
                ))
            })
        })
        .await?;
    let mut context = view(&checked);
    context.insert("navigation", "relays");
    context.insert("window_open", &(window > now));
    context.insert("enrollments", &enrollments);
    context.insert("relays", &relays);
    context.insert("files", &files);
    let setup = app.setup.as_ref().ok_or(Error::Unavailable)?;
    context.insert("fingerprint", &setup.fingerprint);
    Ok(Html(app.templates.render("manage.html", &context)?))
}

#[derive(Deserialize)]
struct Change {
    csrf: String,
}

async fn window(State(app): State<Operator>, headers: HeaderMap, Form(form): Form<Change>) -> Result<Redirect> {
    verify(&app, &headers, &form.csrf)?;
    app.storage
        .call(|db| Box::pin(async move { db.open_enrollment() }))
        .await?;
    Ok(Redirect::to("/manage"))
}

#[derive(Deserialize)]
struct Enrollment {
    csrf: String,
    code: String,
    attempt: String,
    decision: String,
    wifi: Option<String>,
    displays: Option<String>,
    admin_token: Option<String>,
    display_admin_token: Option<String>,
    relay_settings: Option<String>,
}

async fn enrollment(
    State(app): State<Operator>,
    Path(id): Path<DeviceId>,
    headers: HeaderMap,
    Form(form): Form<Enrollment>,
) -> Result<Redirect> {
    verify(&app, &headers, &form.csrf)?;
    let broker = app.setup.ok_or(Error::Unavailable)?.broker;
    app.storage
        .call(move |db| {
            Box::pin(async move {
                match form.decision.as_str() {
                    "approve" => db.approve_enrollment(
                        id,
                        &form.code,
                        &form.attempt,
                        ImportChoices {
                            wifi: form.wifi.is_some(),
                            displays: form.displays.is_some(),
                            admin_token: form.admin_token.is_some(),
                            display_admin_token: form.display_admin_token.is_some(),
                            relay_settings: form.relay_settings.is_some(),
                        },
                        &broker,
                    ),
                    "reject" => db.reject_enrollment(id, &form.code, &form.attempt),
                    _ => Err(Error::Invalid("choose approve or reject")),
                }
            })
        })
        .await?;
    Ok(Redirect::to("/manage"))
}

async fn relay_page(State(app): State<Operator>, Path(id): Path<DeviceId>, headers: HeaderMap) -> Result<Html<String>> {
    let checked = session(&app, &headers)?;
    let (mut policy, displays, files, mut status, delivery, entries, default_content) = app
        .storage
        .call(move |db| {
            Box::pin(async move {
                let status = db.observed_rows(id).await?;
                let delivery = db.delivery(id, &status).await?;
                Ok((
                    db.relay_policy(id).await?,
                    db.pairing_rows(id).await?,
                    db.firmware_rows().await?,
                    status,
                    delivery,
                    db.content_entries().await?,
                    db.default_content(id).await?,
                ))
            })
        })
        .await?;
    let no_personal = hopaganda_proto::managed::display_profiles(&policy.relay_settings.wifi).is_empty();
    let mut context = view(&checked);
    let settings = &mut policy.relay_settings;
    for profile in &mut settings.wifi {
        profile.password.clear();
    }
    settings.admin_token = None;
    policy.display_defaults.admin_token = None;
    context.insert("id", &id);
    context.insert(
        "settings",
        &serde_json::json!({
            "time_zone": settings.time_zone,
            "hostname": settings.hostname,
            "ntp": settings.ntp,
            "oled_timeout_s": settings.oled_timeout_s,
            "heartbeat_s": settings.heartbeat_s,
            "telemetry_s": settings.telemetry_s,
            "relay_firmware": settings.relay_firmware,
            "display_firmware": settings.display_firmware,
        }),
    );
    context.insert("wifi", &serde_json::to_string_pretty(&settings.wifi)?);
    context.insert("defaults", &serde_json::to_string_pretty(&policy.display_defaults)?);
    context.insert("no_personal", &no_personal);
    let pairings = [
        ("pending", "Pending"),
        ("approved", "Approved"),
        ("rejected", "Rejected"),
    ]
    .map(|(decision, label)| {
        let rows: Vec<_> = displays.iter().filter(|display| display.decision == decision).collect();
        serde_json::json!({"label": label, "rows": rows})
    });
    context.insert("pairings", &pairings);
    context.insert("files", &files);
    context.insert("content_entries", &entries);
    context.insert("default_content", &default_content);
    context.insert("delivery", &delivery);
    context.insert("relay_content_revision", &delivery.current_content);
    context.insert(
        "display_rows",
        &crate::storage::approved_display_status(&displays, &status, delivery.current_content)?,
    );
    context.insert(
        "availability",
        &status.iter().find(|row| row["topic"] == "availability"),
    );
    status.retain(|row| row["topic"] != "availability");
    for row in &mut status {
        row["payload_text"] = serde_json::Value::String(serde_json::to_string_pretty(&row["payload"])?);
    }
    context.insert("status", &status);
    Ok(Html(app.templates.render("relay.html", &context)?))
}

#[derive(Deserialize)]
struct Settings {
    csrf: String,
    time_zone: String,
    hostname: String,
    ntp: String,
    oled_timeout_s: u32,
    heartbeat_s: u32,
    telemetry_s: u32,
    wifi: String,
    display_defaults: String,
    admin_token: String,
    clear_admin: Option<String>,
    display_admin_token: String,
    clear_display_admin: Option<String>,
    relay_firmware: String,
    display_firmware: String,
}

async fn settings(
    State(app): State<Operator>,
    Path(id): Path<DeviceId>,
    headers: HeaderMap,
    Form(form): Form<Settings>,
) -> Result<Redirect> {
    verify(&app, &headers, &form.csrf)?;
    let mut wifi: Vec<WifiProfile> =
        serde_json::from_str(&form.wifi).map_err(|_| Error::Invalid("invalid Wi-Fi profiles JSON"))?;
    let mut defaults: DisplaySettings =
        serde_json::from_str(&form.display_defaults).map_err(|_| Error::Invalid("invalid display defaults JSON"))?;
    let admin = hash_token(form.admin_token).await?;
    let display_admin = hash_token(form.display_admin_token).await?;
    app.storage
        .call(move |db| {
            Box::pin(async move {
                let mut policy: Policy = db.relay_policy(id).await?;
                let relay = &mut policy.relay_settings;
                for profile in &mut wifi {
                    if profile.password.is_empty()
                        && let Some(previous) = relay
                            .wifi
                            .iter()
                            .find(|p| p.ssid == profile.ssid && p.username == profile.username)
                    {
                        profile.password.clone_from(&previous.password);
                    }
                }
                let stored = db.firmware_rows().await?;
                let package = |digest: &str, kind: &str| {
                    if digest.is_empty() {
                        return Ok(None);
                    }
                    let firmware = stored
                        .iter()
                        .find(|file| file.digest == digest && file.kind == kind)
                        .ok_or(Error::NotFound)?;
                    files::package(digest, firmware.size).map(Some)
                };
                relay.time_zone = form.time_zone;
                relay.hostname = form.hostname;
                relay.ntp = form.ntp;
                relay.oled_timeout_s = form.oled_timeout_s;
                relay.heartbeat_s = form.heartbeat_s;
                relay.telemetry_s = form.telemetry_s;
                relay.wifi = wifi;
                relay.relay_firmware = package(&form.relay_firmware, "relay")?;
                relay.display_firmware = package(&form.display_firmware, "display")?;
                relay.admin_token = admin.or_else(|| relay.admin_token.take().filter(|_| form.clear_admin.is_none()));
                defaults.admin_token = display_admin.or_else(|| {
                    policy
                        .display_defaults
                        .admin_token
                        .take()
                        .filter(|_| form.clear_display_admin.is_none())
                });
                policy.display_defaults = defaults;
                db.set_policy(id, policy).await
            })
        })
        .await?;
    Ok(relay_redirect(id))
}

async fn hash_token(text: String) -> Result<Option<TokenHash>> {
    if text.is_empty() {
        return Ok(None);
    }
    if !hopaganda_proto::settings::valid_token(&text) {
        return Err(Error::Invalid("invalid admin token"));
    }
    let mut salt = [0; 16];
    getrandom::fill(&mut salt).map_err(Error::Random)?;
    Ok(Some(
        tokio::task::spawn_blocking(move || TokenHash::new(&text, salt)).await?,
    ))
}

#[derive(Deserialize)]
struct Pairing {
    csrf: String,
    name: String,
    decision: String,
}

async fn pairing(
    State(app): State<Operator>,
    Path((id, display)): Path<(DeviceId, DeviceId)>,
    headers: HeaderMap,
    Form(form): Form<Pairing>,
) -> Result<Redirect> {
    verify(&app, &headers, &form.csrf)?;
    let approve = match form.decision.as_str() {
        "approve" => true,
        "reject" => false,
        _ => return Err(Error::Invalid("choose approve or reject")),
    };
    app.storage
        .call(move |db| Box::pin(db.decide_pairing(id, display, approve, form.name)))
        .await?;
    Ok(relay_redirect(id))
}

#[derive(Deserialize)]
struct Revoke {
    csrf: String,
    confirm: String,
    reason: String,
}

async fn revoke(
    State(app): State<Operator>,
    Path(id): Path<DeviceId>,
    headers: HeaderMap,
    Form(form): Form<Revoke>,
) -> Result<Redirect> {
    verify(&app, &headers, &form.csrf)?;
    app.storage
        .call(move |db| Box::pin(async move { db.revoke(id, &form.confirm, form.reason).await }))
        .await?;
    Ok(Redirect::to("/manage"))
}

#[derive(Deserialize)]
struct Unfence {
    csrf: String,
    confirm: String,
}

async fn unfence(
    State(app): State<Operator>,
    Path(id): Path<DeviceId>,
    headers: HeaderMap,
    Form(form): Form<Unfence>,
) -> Result<Redirect> {
    verify(&app, &headers, &form.csrf)?;
    if id.to_string() != form.confirm {
        return Err(Error::Invalid("confirm the exact relay ID"));
    }
    app.storage.call(move |db| Box::pin(db.clear_fence(id))).await?;
    Ok(Redirect::to("/manage"))
}

async fn upload(State(app): State<Operator>, headers: HeaderMap, mut parts: Multipart) -> Result<Html<String>> {
    let checked = session(&app, &headers)?;
    let mut invalid = || Error::Invalid("upload requires a CSRF token followed by a firmware file");
    let field = parts
        .next_field()
        .await
        .map_err(|_| invalid())?
        .ok_or_else(&mut invalid)?;
    if field.name() != Some("csrf") {
        return Err(invalid());
    }
    let csrf = field.text().await.map_err(|_| invalid())?;
    auth::verify_csrf(&checked.csrf, &csrf)?;
    let field = parts
        .next_field()
        .await
        .map_err(|_| invalid())?
        .ok_or_else(&mut invalid)?;
    if field.name() != Some("firmware") {
        return Err(invalid());
    }
    let bytes = field.bytes().await.map_err(|error| {
        if error.status() == axum::http::StatusCode::PAYLOAD_TOO_LARGE {
            Error::Protocol(hopaganda_proto::Error::TooLarge)
        } else {
            invalid()
        }
    })?;
    if parts.next_field().await.map_err(|_| invalid())?.is_some() {
        return Err(invalid());
    }
    let info: Firmware = app
        .storage
        .call(move |db| Box::pin(db.store_firmware(bytes.to_vec())))
        .await?;
    let mut context = view(&checked);
    context.insert("firmware", &info);
    Ok(Html(app.templates.render("firmware.html", &context)?))
}

fn session(app: &Operator, headers: &HeaderMap) -> Result<Session> {
    app.auth.session(headers)
}

fn verify(app: &Operator, headers: &HeaderMap, submitted: &str) -> Result<()> {
    auth::verify_csrf(&session(app, headers)?.csrf, submitted)
}

fn view(session: &Session) -> Context {
    let mut context = Context::new();
    context.insert("csrf", &session.csrf);
    context.insert("navigation", "relay-detail");
    context
}

fn relay_redirect(id: DeviceId) -> Redirect {
    Redirect::to(&format!("/manage/relays/{id}"))
}
