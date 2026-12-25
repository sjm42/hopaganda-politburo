use askama::Template;
use axum::{
    Form, Router,
    extract::{DefaultBodyLimit, Multipart, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use hopaganda_proto::{
    DeviceId,
    firmware::MAX_PACKAGE_BYTES,
    managed::{self, Command, PairingCode, RelayCommand, WifiProfile},
    settings::{DisplaySettings, TokenHash},
};
use serde::Deserialize;

use crate::{
    auth::{self, Session},
    error::{Error, Result},
    files::{self, Firmware},
    http::Operator,
    pages::{Chrome, FirmwarePage, FleetPage, ManagePage, ObservationRow, PairingGroup, PolicyError, RelayPage},
    storage::{
        Availability, COMMAND_TTL_MS, HOSTNAME_HELP, ImportChoices, MqttIdentity, PairingAttempt, Policy, field_error,
        service_wifi,
    },
};

mod author;
mod sites;

#[derive(Clone)]
pub struct Setup {
    pub broker: MqttIdentity,
    pub fingerprint: String,
    pub enrollment_url: Option<String>,
}

pub fn routes() -> Router<Operator> {
    Router::new()
        .merge(author::routes())
        .merge(sites::routes())
        .route("/fleet", get(fleet))
        .route("/manage", get(index))
        .route("/manage/window", post(window))
        .route("/manage/service-wifi", post(default_service_wifi))
        .route("/manage/relays/{id}/service-wifi", post(relay_service_wifi))
        .route("/manage/enrollments/{id}", post(enrollment))
        .route(
            "/manage/relays/{id}",
            get(relay_page).merge(post(settings).layer(DefaultBodyLimit::max(80 * 1024))),
        )
        .route("/manage/relays/{id}/displays/{display}", post(pairing))
        .route("/manage/relays/{id}/pairing", post(start_pairing))
        .route("/manage/relays/{id}/pairing/cancel", post(cancel_pairing))
        .route("/manage/relays/{id}/displays/{display}/retire", post(retire_display))
        .route("/manage/relays/{id}/backups/{archive}/download", post(download_backup))
        .route("/manage/relays/{id}/revoke", post(revoke))
        .route("/manage/relays/{id}/unfence", post(unfence))
        .route(
            "/manage/firmware",
            post(upload).layer(DefaultBodyLimit::max(MAX_PACKAGE_BYTES as usize + 16 * 1024)),
        )
        .route("/manage/firmware/{digest}/delete", post(delete_firmware))
}

async fn fleet(State(app): State<Operator>, headers: HeaderMap) -> Result<Html<String>> {
    let checked = session(&app, &headers)?;
    let groups = app.storage.call(|db| Box::pin(db.fleet())).await?;
    let page = FleetPage {
        chrome: chrome(&checked, "fleet"),
        groups,
    };
    Ok(Html(page.render()?))
}

async fn index(State(app): State<Operator>, headers: HeaderMap) -> Result<Html<String>> {
    let checked = session(&app, &headers)?;
    let (window, enrollments, relays, files, service_wifi, now) = app
        .storage
        .call(|db| {
            Box::pin(async move {
                let (window, enrollments) = db.enrollment_rows().await?;
                Ok((
                    window,
                    enrollments,
                    db.relay_rows().await?,
                    db.firmware_list().await?,
                    db.default_service_wifi().await?,
                    crate::storage::now_ms()?,
                ))
            })
        })
        .await?;
    let setup = app.setup.as_ref().ok_or(Error::Unavailable)?;
    let page = ManagePage {
        chrome: chrome(&checked, "relays"),
        window_open: window > now,
        enrollments,
        relays,
        files,
        service_wifi,
        fingerprint: setup.fingerprint.clone(),
        enrollment_url: setup.enrollment_url.clone(),
    };
    Ok(Html(page.render()?))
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
struct ServiceForm {
    csrf: String,
    /// On a relay's page: whether it has a network of its own.
    source: Option<String>,
    ssid: String,
    password: String,
}

async fn default_service_wifi(
    State(app): State<Operator>,
    headers: HeaderMap,
    Form(form): Form<ServiceForm>,
) -> Result<Redirect> {
    verify(&app, &headers, &form.csrf)?;
    let wifi = service_wifi(&form.ssid, &form.password)?;
    app.storage
        .call(move |db| Box::pin(db.set_default_service_wifi(wifi)))
        .await?;
    Ok(Redirect::to("/manage#service-wifi"))
}

async fn relay_service_wifi(
    State(app): State<Operator>,
    Path(id): Path<DeviceId>,
    headers: HeaderMap,
    Form(form): Form<ServiceForm>,
) -> Result<Redirect> {
    verify(&app, &headers, &form.csrf)?;
    let own = if form.source.as_deref() == Some("own") {
        let own = service_wifi(&form.ssid, &form.password)?;
        Some(own.ok_or(Error::Invalid(
            "Enter the relay's own Service Wi-Fi, or use the default.",
        ))?)
    } else {
        None
    };
    app.storage
        .call(move |db| Box::pin(db.set_service_wifi(id, own)))
        .await?;
    Ok(Redirect::to(&format!("/manage/relays/{id}#service-wifi")))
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
    render_relay(&app, id, &checked, None).await
}

async fn render_relay(
    app: &Operator,
    id: DeviceId,
    checked: &Session,
    issue: Option<(&str, &str)>,
) -> Result<Html<String>> {
    render_relay_with(app, id, checked, issue, "").await
}

async fn render_relay_with(
    app: &Operator,
    id: DeviceId,
    checked: &Session,
    issue: Option<(&str, &str)>,
    pair_name: &str,
) -> Result<Html<String>> {
    let (mut policy, displays, files, status, delivery, entries, default_content, backups, sites, site_id) = app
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
                    db.backup_rows(id).await?,
                    db.sites().await?,
                    db.relay_site(id).await?,
                ))
            })
        })
        .await?;
    let firmware_latest = app.storage.call(move |db| Box::pin(db.firmware_latest(id))).await?;
    let public_address = app
        .storage
        .call(move |db| Box::pin(db.relay_public_address(id)))
        .await?
        .text();
    let attempt = app.storage.call(move |db| Box::pin(db.pairing_attempt(id))).await?;
    let now = crate::storage::now_ms()?;
    let pairing_open = attempt.as_ref().is_some_and(PairingAttempt::open);
    let pairing_note = attempt
        .as_ref()
        .filter(|a| pairing_open || a.state == "enrolled" || now - a.updated_ms < RECENT_PAIRING_MS)
        .map(describe_pairing);
    let (via, service, availability, observed) = app
        .storage
        .call(move |db| {
            Box::pin(async move {
                let availability = db.availability(id, &status).await?;
                let service = db.service_access(id).await?;
                Ok((db.relay_via(id).await?, service, availability, status))
            })
        })
        .await?;
    let mut status = observed;
    let pair_unavailable = pairing_unavailable(app, &status, availability.as_ref());
    let no_personal =
        via.is_none() && hopaganda_proto::managed::display_profiles(&policy.relay_settings.wifi, None).is_empty();
    let mut rollout = crate::storage::firmware_rollout(&policy.relay_settings, &status, &files)?;
    let image = policy.relay_settings.relay_firmware;
    if let Some(via) = &via
        && app.storage.call(move |db| Box::pin(db.image_waits(id, image))).await?
    {
        rollout[0].waits_for = Some(via.name());
    }
    let mut pair_error = None;
    let (policy_error, display_name_error) = match issue {
        Some((field, _)) if field.starts_with("display-name-") => {
            (None, field.strip_prefix("display-name-").map(str::to_owned))
        }
        Some((field, message)) if field.starts_with("pair-") => {
            pair_error = Some(PolicyError {
                field: field.to_owned(),
                message: message.to_owned(),
            });
            (None, None)
        }
        Some((field, message)) => (
            Some(PolicyError {
                field: field.to_owned(),
                message: message.to_owned(),
            }),
            None,
        ),
        None => (None, None),
    };
    let newer_names = policy.relay_settings.hostname.contains(['.', '_'])
        || displays
            .iter()
            .any(|pairing| pairing.decision != "rejected" && pairing.name.contains(['.', '_']));
    // Wi-Fi passwords stay visible for editing; admin tokens are stored only as hashes and never shown.
    policy.relay_settings.admin_token = None;
    policy.display_defaults.admin_token = None;
    let pairings = [
        ("pending", "Pending"),
        ("approved", "Approved"),
        ("rejected", "Rejected"),
        ("retired", "Retired"),
    ]
    .map(|(decision, label)| PairingGroup {
        label,
        rows: displays
            .iter()
            .filter(|display| display.decision == decision)
            .cloned()
            .collect(),
    });
    let display_rows = crate::storage::approved_display_status(
        &displays,
        &status,
        delivery.current_content,
        rollout[1].file.as_ref(),
        u64::try_from(crate::storage::now_ms()?)?,
    )?;
    let link = match &via {
        Some(_) => crate::storage::relay_link(&status, u64::try_from(now)?)?,
        None => None,
    };
    let address = status
        .iter()
        .find(|row| row["topic"] == "status")
        .and_then(|row| row["payload"]["address"].as_str())
        .and_then(|address| address.parse::<std::net::Ipv4Addr>().ok());
    status.retain(|row| row["topic"] != "availability");
    let observations = status
        .iter()
        .map(|row| {
            Ok(ObservationRow {
                topic: row["topic"].as_str().unwrap_or_default().to_owned(),
                observed_ms: row["observed_ms"].as_i64(),
                prior: row["prior"].as_bool().unwrap_or(false),
                applied: row["applied"].as_i64(),
                payload_text: serde_json::to_string_pretty(&row["payload"])?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let digest = |package: Option<hopaganda_proto::managed::FirmwarePackage>| package.map(|p| hex::encode(p.sha256.0));
    let content = crate::storage::ContentLabel::of(&entries, default_content);
    let page = RelayPage {
        chrome: chrome(checked, "relay-detail"),
        id,
        address,
        public_address,
        via,
        link,
        service,
        sites,
        site_id,
        content_entries: entries,
        default_content,
        availability,
        relay_content_revision: delivery.current_content,
        content,
        delivery,
        newer_names,
        no_personal,
        rollout,
        rollout_relay: id,
        wifi: serde_json::to_string_pretty(&policy.relay_settings.wifi)?,
        defaults: serde_json::to_string_pretty(&policy.display_defaults)?,
        selected_firmware: [
            digest(policy.relay_settings.relay_firmware),
            digest(policy.relay_settings.display_firmware),
        ],
        settings: policy.relay_settings,
        files,
        firmware_latest,
        policy_error,
        display_name_error,
        hostname_help: HOSTNAME_HELP,
        max_hostname_bytes: hopaganda_proto::settings::MAX_HOSTNAME_BYTES,
        pairings,
        pairing_note,
        pairing_open,
        pair_unavailable,
        pair_error,
        pair_name: pair_name.to_owned(),
        display_rows,
        backups,
        status: observations,
    };
    Ok(Html(page.render()?))
}

/// How long a finished pairing window stays described on the relay page.
const RECENT_PAIRING_MS: i64 = 60 * 60_000;

/// Why the relay page cannot offer pairing from Politburo now, if it cannot.
fn pairing_unavailable(
    app: &Operator,
    status: &[serde_json::Value],
    availability: Option<&Availability>,
) -> Option<&'static str> {
    let online = availability.is_some_and(Availability::online);
    let supported = status
        .iter()
        .find(|row| row["topic"] == "status")
        .and_then(|row| row["payload"]["features"].as_array())
        .is_some_and(|features| features.iter().any(|f| f == managed::FEATURE_REMOTE_PAIRING));
    if !supported {
        Some(
            "This relay's firmware cannot pair from Politburo. Type the display's code on the relay's local Displays \
             page, then approve the display under Pending.",
        )
    } else if !online {
        Some("The relay is offline. Pair on the relay's local Displays page, then approve the display under Pending.")
    } else if !app.commands.connected() {
        Some("Politburo is not connected to the MQTT broker. Try again shortly.")
    } else {
        None
    }
}

fn describe_pairing(attempt: &PairingAttempt) -> String {
    let display = attempt.display.as_deref().unwrap_or("The display");
    match attempt.state.as_str() {
        "sent" => "Code sent. Waiting for the relay to open its pairing window.".into(),
        "opened" => "The relay's pairing window is open. The display pairs on its own while it shows its code.".into(),
        "failed" => format!(
            "Pairing failed {} of 3 times. If the code was mistyped, cancel and enter it again.",
            attempt.failures
        ),
        "enrolled" => format!("{display} paired. Waiting for the relay to submit it for approval."),
        "approved" if attempt.name.is_empty() => format!("{display} paired and approved."),
        "approved" => format!("{display} paired and approved as {}.", attempt.name),
        "closed" => {
            "The relay closed its pairing window after three failed pairings. Press green on the display for a new \
             code and try again."
                .into()
        }
        "expired" => "The pairing window expired before a display paired.".into(),
        "cancelled" => "Pairing cancelled.".into(),
        _ => match attempt.reason.as_deref() {
            Some("expired") => "The relay received the code too late. Try again.".into(),
            Some("no_clock") => "The relay refused: its clock is not set yet.".into(),
            Some("full") => "The relay refused: it already has its maximum number of displays.".into(),
            Some("locked") => "The relay refused: its display records are locked. Check its local admin UI.".into(),
            Some("busy") => "The relay refused: a pairing window is already open on it.".into(),
            _ => "The relay refused to open a pairing window.".into(),
        },
    }
}

#[derive(Deserialize)]
struct StartPairing {
    csrf: String,
    code: String,
    name: String,
}

/// Send a display's code to the relay. The display that enrolls with it is approved under `name` at once.
async fn start_pairing(
    State(app): State<Operator>,
    Path(id): Path<DeviceId>,
    headers: HeaderMap,
    Form(form): Form<StartPairing>,
) -> Result<Response> {
    let checked = session(&app, &headers)?;
    auth::verify_csrf(&checked.csrf, &form.csrf)?;
    let name = form.name.trim().to_owned();
    let refuse = async |field: &str, message: &str| -> Result<Response> {
        let page = render_relay_with(&app, id, &checked, Some((field, message)), &name).await?;
        Ok((StatusCode::UNPROCESSABLE_ENTITY, page).into_response())
    };
    let Ok(code) = PairingCode::new(form.code.trim()) else {
        return refuse("pair-code", "Enter the six digits the display shows.").await;
    };
    if !hopaganda_proto::settings::valid_hostname(&name) {
        return refuse("pair-name", HOSTNAME_HELP).await;
    }
    let (status, availability) = app
        .storage
        .call(move |db| {
            Box::pin(async move {
                let status = db.observed_rows(id).await?;
                let availability = db.availability(id, &status).await?;
                Ok((status, availability))
            })
        })
        .await?;
    if let Some(reason) = pairing_unavailable(&app, &status, availability.as_ref()) {
        return refuse("pair-code", reason).await;
    }
    let wanted = name.clone();
    let started = app.storage.call(move |db| Box::pin(db.start_pairing(id, wanted))).await;
    let (request, issued) = match started {
        Ok(started) => started,
        Err(Error::Invalid(message)) => return refuse("pair-code", message).await,
        Err(error) => return Err(error),
    };
    let command = RelayCommand {
        v: managed::VERSION,
        relay: id,
        request,
        issued_ms: u64::try_from(issued)?,
        expires_ms: u64::try_from(issued + COMMAND_TTL_MS)?,
        op: Command::Pair { code },
    };
    if app.commands.send(&command).is_err() {
        app.storage.call(move |db| Box::pin(db.cancel_pairing(id))).await?;
        return refuse(
            "pair-code",
            "Politburo could not send the code to the broker. Try again shortly.",
        )
        .await;
    }
    Ok(Redirect::to(&format!("/manage/relays/{id}#pairings")).into_response())
}

/// Close the window opened from Politburo. Without a broker session the relay's window simply times out; a display
/// that still enrolls in it waits under Pending.
async fn cancel_pairing(
    State(app): State<Operator>,
    Path(id): Path<DeviceId>,
    headers: HeaderMap,
    Form(form): Form<Change>,
) -> Result<Redirect> {
    verify(&app, &headers, &form.csrf)?;
    if let Some(request) = app.storage.call(move |db| Box::pin(db.cancel_pairing(id))).await? {
        let issued = u64::try_from(crate::storage::now_ms()?)?;
        let command = RelayCommand {
            v: managed::VERSION,
            relay: id,
            request,
            issued_ms: issued,
            expires_ms: issued + u64::try_from(COMMAND_TTL_MS)?,
            op: Command::CancelPair,
        };
        if app.commands.send(&command).is_err() {
            tracing::info!(relay = %id, "pairing cancelled while the broker is unreachable; the relay's window times out");
        }
    }
    Ok(Redirect::to(&format!("/manage/relays/{id}#pairings")))
}

async fn download_backup(
    State(app): State<Operator>,
    Path((relay, archive)): Path<(DeviceId, i64)>,
    headers: HeaderMap,
    Form(form): Form<Change>,
) -> Result<Response> {
    verify(&app, &headers, &form.csrf)?;
    let filename = HeaderValue::from_str(&format!("attachment; filename=\"relay-{relay}-backup-{archive}.json\""))
        .map_err(|_| Error::Invalid("invalid archive filename"))?;
    let bytes = app
        .storage
        .call(move |db| Box::pin(db.download_backup(relay, archive)))
        .await?;
    let mut response = ([(header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response();
    response.headers_mut().insert(header::CONTENT_DISPOSITION, filename);
    Ok(response)
}

#[derive(Deserialize)]
struct Settings {
    csrf: String,
    time_zone: String,
    hostname: String,
    ntp: String,
    oled_timeout_s: String,
    heartbeat_s: String,
    telemetry_s: String,
    /// Absent, like the firmware, for a relay reached over LoRa.
    wifi: Option<String>,
    display_defaults: String,
    admin_token: String,
    clear_admin: Option<String>,
    display_admin_token: String,
    clear_display_admin: Option<String>,
    relay_firmware: Option<String>,
    display_firmware: Option<String>,
}

async fn settings(
    State(app): State<Operator>,
    Path(id): Path<DeviceId>,
    headers: HeaderMap,
    Form(form): Form<Settings>,
) -> Result<Response> {
    let checked = session(&app, &headers)?;
    auth::verify_csrf(&checked.csrf, &form.csrf)?;
    match save_policy(&app, id, form).await {
        Ok(()) => Ok(relay_redirect(id).into_response()),
        Err(Error::PolicyField { field, message }) => {
            if headers
                .get(axum::http::header::ACCEPT)
                .is_some_and(|value| value == "application/json")
            {
                return Ok((
                    StatusCode::UNPROCESSABLE_ENTITY,
                    axum::Json(serde_json::json!({
                        "field": field, "error": message
                    })),
                )
                    .into_response());
            }
            let page = render_relay(&app, id, &checked, Some((field, message))).await?;
            Ok((StatusCode::UNPROCESSABLE_ENTITY, page).into_response())
        }
        Err(error) => Err(error),
    }
}

async fn save_policy(app: &Operator, id: DeviceId, form: Settings) -> Result<()> {
    let seconds = |value: &str, field| {
        value
            .parse::<u32>()
            .map_err(|_| field_error(field, "Enter a whole number of seconds in the displayed range."))
    };
    let oled_timeout_s = seconds(&form.oled_timeout_s, "oled_timeout_s")?;
    let heartbeat_s = seconds(&form.heartbeat_s, "heartbeat_s")?;
    let telemetry_s = seconds(&form.telemetry_s, "telemetry_s")?;
    let wifi: Option<Vec<WifiProfile>> = form
        .wifi
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(|_| field_error("wifi", "Enter Wi-Fi profiles as a JSON list."))?;
    let mut defaults: DisplaySettings = serde_json::from_str(&form.display_defaults).map_err(|_| {
        field_error(
            "display_defaults",
            "Enter a JSON object with supported display settings.",
        )
    })?;
    let admin = hash_token(form.admin_token, "admin_token").await?;
    let display_admin = hash_token(form.display_admin_token, "display_admin_token").await?;
    app.storage
        .call(move |db| {
            Box::pin(async move {
                let mut policy: Policy = db.relay_policy(id).await?;
                let relay = &mut policy.relay_settings;
                if wifi.is_none() && !relay.wifi_local {
                    return Err(field_error("wifi", "Add at least one Wi-Fi profile."));
                }
                let mut wifi = wifi.unwrap_or_default();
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
                let package = |digest: &str, kind: &str, field| {
                    if digest.is_empty() {
                        return Ok(None);
                    }
                    if digest == "latest" {
                        let latest = crate::files::latest(&stored, kind)
                            .ok_or_else(|| field_error(field, "No firmware file of this type is uploaded yet."))?;
                        return files::package(&latest.digest, latest.size).map(Some);
                    }
                    let firmware = stored
                        .iter()
                        .find(|file| file.digest == digest && file.kind == kind)
                        .ok_or_else(|| field_error(field, "Choose an uploaded firmware file of the correct type."))?;
                    files::package(digest, firmware.size)
                        .map(Some)
                        .map_err(|_| field_error(field, "The selected firmware file is outside the package limits."))
                };
                // A zone named as the list names it, such as Europe/Helsinki, is stored as its POSIX rule.
                relay.time_zone = hopaganda_proto::settings::zone_rule(&form.time_zone)
                    .map_or_else(|| form.time_zone.trim().to_owned(), str::to_owned);
                relay.hostname = form.hostname;
                relay.ntp = form.ntp;
                relay.oled_timeout_s = oled_timeout_s;
                relay.heartbeat_s = heartbeat_s;
                relay.telemetry_s = telemetry_s;
                relay.wifi = wifi;
                let files = [form.relay_firmware, form.display_firmware].map(Option::unwrap_or_default);
                relay.relay_firmware = package(&files[0], "relay", "relay_firmware")?;
                relay.display_firmware = package(&files[1], "display", "display_firmware")?;
                relay.admin_token = admin.or_else(|| relay.admin_token.take().filter(|_| form.clear_admin.is_none()));
                defaults.admin_token = display_admin.or_else(|| {
                    policy
                        .display_defaults
                        .admin_token
                        .take()
                        .filter(|_| form.clear_display_admin.is_none())
                });
                policy.display_defaults = defaults;
                db.set_policy(id, policy).await?;
                db.set_firmware_latest(id, files.map(|file| file == "latest")).await
            })
        })
        .await
}

async fn hash_token(text: String, field: &'static str) -> Result<Option<TokenHash>> {
    if text.is_empty() {
        return Ok(None);
    }
    if !hopaganda_proto::settings::valid_token(&text) {
        return Err(field_error(
            field,
            "Enter an admin token that meets the device token rules.",
        ));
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
    bond: Option<String>,
    name: String,
    decision: String,
}

async fn pairing(
    State(app): State<Operator>,
    Path((id, display)): Path<(DeviceId, DeviceId)>,
    headers: HeaderMap,
    Form(form): Form<Pairing>,
) -> Result<Response> {
    let checked = session(&app, &headers)?;
    auth::verify_csrf(&checked.csrf, &form.csrf)?;
    let approve = match form.decision.as_str() {
        "approve" => true,
        "reject" => false,
        _ => return Err(Error::Invalid("choose approve or reject")),
    };
    if approve && !hopaganda_proto::settings::valid_hostname(&form.name) {
        let field = format!("display-name-{display}");
        let page = render_relay(&app, id, &checked, Some((&field, HOSTNAME_HELP))).await?;
        return Ok((StatusCode::UNPROCESSABLE_ENTITY, page).into_response());
    }
    app.storage
        .call(move |db| Box::pin(db.decide_pairing(id, display, form.bond, approve, form.name)))
        .await?;
    Ok(relay_redirect(id).into_response())
}

async fn retire_display(
    State(app): State<Operator>,
    Path((relay, display)): Path<(DeviceId, DeviceId)>,
    headers: HeaderMap,
    Form(form): Form<Change>,
) -> Result<Redirect> {
    verify(&app, &headers, &form.csrf)?;
    app.storage
        .call(move |db| Box::pin(db.retire_display(relay, display)))
        .await?;
    Ok(relay_redirect(relay))
}

async fn delete_firmware(
    State(app): State<Operator>,
    Path(digest): Path<String>,
    headers: HeaderMap,
    Form(form): Form<Change>,
) -> Result<Redirect> {
    verify(&app, &headers, &form.csrf)?;
    app.storage
        .call(move |db| Box::pin(async move { db.delete_firmware(&digest).await }))
        .await?;
    Ok(Redirect::to("/manage#firmware"))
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
    let page = FirmwarePage {
        chrome: chrome(&checked, "relay-detail"),
        firmware: info,
    };
    Ok(Html(page.render()?))
}

fn session(app: &Operator, headers: &HeaderMap) -> Result<Session> {
    app.auth.session(headers)
}

fn verify(app: &Operator, headers: &HeaderMap, submitted: &str) -> Result<()> {
    auth::verify_csrf(&session(app, headers)?.csrf, submitted)
}

/// The page frame for a signed-in operator on tab `navigation`.
fn chrome(session: &Session, navigation: &'static str) -> Chrome {
    Chrome {
        csrf: session.csrf.clone(),
        navigation,
    }
}

fn relay_redirect(id: DeviceId) -> Redirect {
    Redirect::to(&format!("/manage/relays/{id}"))
}
