use std::path::Path;

use axum::{
    Router,
    http::{StatusCode, header},
    response::Response,
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use hopaganda_proto::{
    DeviceId, firmware,
    managed::{
        self, Availability, ConfigReported, Credentials, Decision, DisplayStatus, EnrollmentReply, EnrollmentRequest,
        ErrorCode, ErrorReply, Import, PairingReply, PairingRequest, RelayConfig, RelayDisplays, RelayStatus,
        RevisionCheck, RevisionReply, Secret, Standing, Validate, WifiProfile,
    },
};
use rumqttc::{Publish, QoS};
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use tempfile::tempdir;

use super::{PHC, RELAY_A, RELAY_B, body, request, session};
use crate::{
    auth::Auth,
    broker::{self, CentralAccount},
    device::Api,
    error::Error,
    http, mqtt,
    operator::Setup,
    storage::{ImportChoices, MqttIdentity, Storage},
};

const DISPLAY: DeviceId = DeviceId([0x02, 0x11, 0x22, 0x33, 0x44, 0x55]);
const SECOND: DeviceId = DeviceId([0x02, 0x11, 0x22, 0x33, 0x44, 0x56]);

pub(super) fn broker_access() -> MqttIdentity {
    MqttIdentity {
        uri: "mqtts://fictional.example.test:8883".into(),
        ca: "-----BEGIN CERTIFICATE-----\nZmljdGlvbmFs\n-----END CERTIFICATE-----\n".into(),
    }
}

pub(super) fn enrollment(relay: DeviceId, seed: u8) -> EnrollmentRequest {
    EnrollmentRequest {
        relay,
        model: "Wio-LR2021".into(),
        firmware: "1.3.0".into(),
        build: None,
        capabilities: vec![managed::CAPABILITY.into()],
        code: "482915".into(),
        session: Secret::new(URL_SAFE_NO_PAD.encode([seed; 32])).unwrap(),
        import: Import {
            displays: vec![managed::DisplayImport {
                display: DISPLAY,
                bond: None,
                name: "workshop".into(),
                model: "E1002".into(),
                firmware: "1.2.0".into(),
            }],
            wifi: vec![WifiProfile {
                ssid: "Fictional-Wi-Fi".into(),
                password: "fictional-test-wifi-password".into(),
                ..WifiProfile::default()
            }],
            ..Import::default()
        },
        remotes: Vec::new(),
    }
}

pub(super) fn bearer(secret: &Secret) -> String {
    format!("Bearer {}", secret.as_str())
}

pub(super) async fn device_json(
    app: &Router,
    path: &str,
    secret: Option<&Secret>,
    value: &(impl Validate + serde::Serialize),
) -> Response {
    let value = managed::encode(value).unwrap();
    let mut headers = vec![("content-type", "application/json")];
    let auth = secret.map(bearer);
    if let Some(auth) = &auth {
        headers.push(("authorization", auth.as_str()));
    }
    request(app, "POST", &format!("/device/v1/{path}"), &headers, value).await
}

pub(super) async fn value<T: DeserializeOwned + Validate>(response: Response) -> T {
    managed::decode(&body(response).await).unwrap()
}

pub(super) async fn device_error(response: Response, status: StatusCode, code: ErrorCode) {
    assert_eq!(response.status(), status);
    assert_eq!(value::<ErrorReply>(response).await.error, code);
}

async fn current_attempt(store: &Storage, relay: DeviceId) -> String {
    store
        .call(move |db| Box::pin(async move { db.enrollment_rows().await }))
        .await
        .unwrap()
        .1
        .into_iter()
        .find(|row| row.relay == relay)
        .unwrap()
        .attempt
}

/// Decide on an enrollment. Its displays are not accepted along with it.
async fn decision(store: &Storage, request: &EnrollmentRequest, broker: &MqttIdentity, approve: bool) {
    let displays = false;
    decide(store, request, broker, approve, displays).await;
}

pub(super) async fn decide(
    store: &Storage,
    request: &EnrollmentRequest,
    broker: &MqttIdentity,
    approve: bool,
    displays: bool,
) {
    let (id, code, broker) = (request.relay, request.code.clone(), broker.clone());
    let attempt = current_attempt(store, id).await;
    store
        .call(move |db| {
            Box::pin(async move {
                if approve {
                    db.approve_enrollment(
                        id,
                        &code,
                        &attempt,
                        ImportChoices {
                            wifi: true,
                            displays,
                            ..Default::default()
                        },
                        &broker,
                    )
                } else {
                    db.reject_enrollment(id, &code, &attempt)
                }
            })
        })
        .await
        .unwrap();
}

pub(super) async fn enrolled(
    store: &Storage,
    api: &Router,
    broker: &MqttIdentity,
    relay: DeviceId,
    seed: u8,
) -> Credentials {
    let credentials = approved_credentials(store, api, broker, relay, seed).await;
    assert_eq!(confirm(api, &credentials).await.status(), StatusCode::NO_CONTENT);
    credentials
}

pub(super) async fn approved_credentials(
    store: &Storage,
    api: &Router,
    broker: &MqttIdentity,
    relay: DeviceId,
    seed: u8,
) -> Credentials {
    store
        .call(|db| Box::pin(async move { db.open_enrollment() }))
        .await
        .unwrap();
    let enrollment = enrollment(relay, seed);
    let response = device_json(api, "enrollments", None, &enrollment).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(value::<EnrollmentReply>(response).await.state, Decision::Pending);
    decision(store, &enrollment, broker, true).await;
    collected(api, &enrollment.session).await
}

pub(super) async fn collected(api: &Router, session: &Secret) -> Credentials {
    let reply = collect(api, session).await;
    assert_eq!(reply.status(), StatusCode::OK);
    value(reply).await
}

async fn collect(api: &Router, session: &Secret) -> Response {
    request(
        api,
        "POST",
        "/device/v1/enrollments/current/collect",
        &[("authorization", &bearer(session))],
        "",
    )
    .await
}

pub(super) async fn confirm(api: &Router, credentials: &Credentials) -> Response {
    request(
        api,
        "POST",
        "/device/v1/enrollments/current/confirm",
        &[("authorization", &bearer(&credentials.device_token))],
        "",
    )
    .await
}

pub(super) fn operator(store: &Storage) -> Router {
    http::operator(
        store.clone(),
        Auth::new(PHC.clone()).unwrap(),
        Some(Setup {
            broker: broker_access(),
            fingerprint: "a1".repeat(32),
            enrollment_url: Some("https://device.example.test:63749".into()),
        }),
    )
    .unwrap()
}

#[tokio::test]
async fn relay_management_gives_the_enrollment_url_to_the_operator() {
    let temp = tempdir().unwrap();
    let (store, _) = Storage::open(temp.path(), false).await.unwrap();
    let app = operator(&store);
    let (cookie, _) = session(&app).await;
    let page = request(&app, "GET", "/manage", &[("cookie", &cookie)], "").await;
    assert_eq!(page.status(), StatusCode::OK);
    let html = String::from_utf8(body(page).await).unwrap();
    assert!(html.contains("Relay enrollment URL"));
    assert!(
        html.replace("&#x2F;", "/")
            .contains("value=\"https://device.example.test:63749\" readonly")
    );
    assert!(html.contains("Device HTTPS certificate SHA-256"));
}

pub(super) fn form_body(form: &[(&str, &str)]) -> String {
    let mut url = reqwest::Url::parse("http://127.0.0.1/").unwrap();
    url.query_pairs_mut().extend_pairs(form);
    url.query().unwrap().to_owned()
}

pub(super) async fn callback(app: &Router, path: &str, form: &[(&str, &str)]) -> String {
    let result = request(
        app,
        "POST",
        path,
        &[("content-type", "application/x-www-form-urlencoded")],
        form_body(form),
    )
    .await;
    assert_eq!(result.status(), StatusCode::OK);
    String::from_utf8(body(result).await).unwrap()
}

pub(super) async fn mqtt_login(app: &Router, credentials: &Credentials) -> String {
    callback(
        app,
        "/mqtt/auth",
        &[
            ("username", credentials.mqtt.username.as_str()),
            ("clientid", credentials.mqtt.client_id.as_str()),
            ("password", credentials.mqtt.password.as_str()),
            ("protocol", "4"),
        ],
    )
    .await
}

#[tokio::test]
async fn enrollment_window_replacement_collect_confirm_and_expiry() {
    let temp = tempdir().unwrap();
    let (store, _) = Storage::open(temp.path(), false).await.unwrap();
    let broker = broker_access();
    let api = Api::new(store.clone(), broker.clone()).router();
    let gui = operator(&store);
    let (cookie, csrf) = session(&gui).await;
    let headers = [
        ("cookie", cookie.as_str()),
        ("content-type", "application/x-www-form-urlencoded"),
    ];
    let first = enrollment(RELAY_A, 7);
    device_error(
        device_json(&api, "enrollments", None, &first).await,
        StatusCode::FORBIDDEN,
        ErrorCode::EnrollmentClosed,
    )
    .await;
    assert_eq!(
        request(&gui, "POST", "/manage/window", &headers, format!("csrf={csrf}"))
            .await
            .status(),
        StatusCode::SEE_OTHER
    );
    let first_reply: EnrollmentReply = value(device_json(&api, "enrollments", None, &first).await).await;
    assert_eq!(
        value::<EnrollmentReply>(device_json(&api, "enrollments", None, &first).await).await,
        first_reply
    );
    let old_attempt = current_attempt(&store, RELAY_A).await;
    let second = enrollment(RELAY_A, 8);
    device_json(&api, "enrollments", None, &second).await;
    device_error(
        collect(&api, &first.session).await,
        StatusCode::UNAUTHORIZED,
        ErrorCode::Unauthorized,
    )
    .await;

    let index = request(&gui, "GET", "/manage", &headers[..1], "").await;
    assert_eq!(index.status(), StatusCode::OK);
    let index = String::from_utf8(body(index).await).unwrap();
    assert!(index.contains("482915") && index.contains("Fictional-Wi-Fi") && index.contains("workshop"));
    assert!(index.contains(r#"href="/manage" aria-current="page""#));
    assert!(!index.contains("fictional-test-wifi-password"));
    let path = format!("/manage/enrollments/{RELAY_A}");
    let stale = format!(
        "csrf={csrf}&code={}&attempt={old_attempt}&decision=approve",
        second.code
    );
    assert_eq!(
        request(&gui, "POST", &path, &headers, stale).await.status(),
        StatusCode::NOT_FOUND
    );
    let attempt = current_attempt(&store, RELAY_A).await;
    let approve = format!(
        "csrf={csrf}&code={}&attempt={attempt}&decision=approve&wifi=1&displays=1",
        second.code
    );
    assert_eq!(
        request(
            &gui,
            "POST",
            &format!("/manage/enrollments/{RELAY_A}"),
            &headers,
            approve
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let credentials = collected(&api, &second.session).await;
    assert_eq!(credentials, collected(&api, &second.session).await);
    let callback = broker::callbacks(store.clone(), CentralAccount::new("politburo", "central", "fictional"));
    assert_eq!(mqtt_login(&callback, &credentials).await, "allow");
    device_error(
        device_json(
            &api,
            "revisions",
            Some(&credentials.device_token),
            &RevisionCheck::default(),
        )
        .await,
        StatusCode::UNAUTHORIZED,
        ErrorCode::Unauthorized,
    )
    .await;
    assert_eq!(confirm(&api, &credentials).await.status(), StatusCode::NO_CONTENT);
    assert_eq!(confirm(&api, &credentials).await.status(), StatusCode::NO_CONTENT);
    device_error(
        collect(&api, &second.session).await,
        StatusCode::UNAUTHORIZED,
        ErrorCode::Unauthorized,
    )
    .await;
    device_error(
        device_json(&api, "enrollments", None, &second).await,
        StatusCode::CONFLICT,
        ErrorCode::AlreadyActive,
    )
    .await;
    let assigned = request(&gui, "GET", &format!("/manage/relays/{RELAY_A}"), &headers[..1], "").await;
    let status = assigned.status();
    let rendered = String::from_utf8(body(assigned).await).unwrap();
    assert_eq!(status, StatusCode::OK, "{rendered}");
    assert!(rendered.contains("workshop"));
    // The despot edits Wi-Fi passwords in the clear.
    assert!(rendered.contains("fictional-test-wifi-password"));
    let pending = enrollment(RELAY_B, 9);
    device_json(&api, "enrollments", None, &pending).await;
    decision(&store, &pending, &broker, false).await;
    device_error(
        collect(&api, &pending.session).await,
        StatusCode::FORBIDDEN,
        ErrorCode::Rejected,
    )
    .await;

    let expiring = enrollment(RELAY_B, 10);
    device_json(&api, "enrollments", None, &expiring).await;
    decision(&store, &expiring, &broker, true).await;
    let expiring_credentials = collected(&api, &expiring.session).await;
    store
        .call(|db| Box::pin(async move { db.expire_enrollment(RELAY_B) }))
        .await
        .unwrap();
    device_error(
        collect(&api, &expiring.session).await,
        StatusCode::NOT_FOUND,
        ErrorCode::NotFound,
    )
    .await;
    device_error(
        confirm(&api, &expiring_credentials).await,
        StatusCode::UNAUTHORIZED,
        ErrorCode::Unauthorized,
    )
    .await;
    assert_eq!(mqtt_login(&callback, &expiring_credentials).await, "deny");
}

async fn application_policy(store: &Storage, config_count: usize) -> (RelayConfig, RelayDisplays) {
    let mut config = None;
    let mut displays = None;
    let mut count = 0;
    while let Some(publish) = store.call(|db| Box::pin(db.next_publication())).await.unwrap() {
        assert_eq!(publish.relay, RELAY_A.to_string());
        match publish.stream.as_str() {
            "config" => {
                config = Some(managed::decode(&publish.payload).unwrap());
                count += 1;
            }
            "displays" => displays = Some(managed::decode(&publish.payload).unwrap()),
            _ => panic!("unexpected initial publication"),
        }
        store
            .call(move |db| Box::pin(db.ack_stream(publish.relay, publish.stream, publish.generation)))
            .await
            .unwrap();
    }
    assert_eq!(count, config_count);
    (config.unwrap(), displays.unwrap())
}

async fn publication(store: &Storage, stream: &str) -> Vec<u8> {
    let publish = store.call(|db| Box::pin(db.next_publication())).await.unwrap().unwrap();
    assert_eq!(publish.stream, stream);
    let bytes = publish.payload;
    store
        .call(move |db| Box::pin(db.ack_stream(publish.relay, publish.stream, publish.generation)))
        .await
        .unwrap();
    bytes
}

#[tokio::test]
async fn relays_without_a_time_zone_get_the_servers() {
    const HELSINKI: &str = "EET-2EEST,M3.5.0/3,M10.5.0/4";
    let temp = tempdir().unwrap();
    let (store, owner) = Storage::open(temp.path(), false).await.unwrap();
    let broker = broker_access();
    let api = Api::new(store.clone(), broker.clone()).router();
    for (id, code) in [(RELAY_A, 41), (RELAY_B, 42)] {
        enrolled(&store, &api, &broker, id, code).await;
    }
    let use_zone =
        async |store: &Storage, rule: &'static str| store.call(move |db| Box::pin(db.use_server_zone(rule))).await;
    let set = async |store: &Storage, id: DeviceId, zone: &'static str| {
        store
            .call(move |db| {
                Box::pin(async move {
                    let mut policy = db.relay_policy(id).await?;
                    policy.relay_settings.time_zone = zone.into();
                    db.set_policy(id, policy).await
                })
            })
            .await
            .unwrap();
    };
    // Every config waiting to be published: the relay and its zone.
    let published = async |store: &Storage| {
        let mut zones = Vec::new();
        while let Some(next) = store.call(|db| Box::pin(db.next_publication())).await.unwrap() {
            if next.stream == "config" {
                let config: RelayConfig = serde_json::from_slice(&next.payload).unwrap();
                zones.push((config.relay, config.relay_settings.time_zone));
            }
            store
                .call(move |db| Box::pin(db.ack_stream(next.relay, next.stream, next.generation)))
                .await
                .unwrap();
        }
        zones.sort_by_key(|(relay, _)| relay.0);
        zones
    };
    set(&store, RELAY_A, "").await;
    set(&store, RELAY_B, "UTC0").await;
    published(&store).await;

    // Only the relay without its own zone gets a new config, once.
    use_zone(&store, HELSINKI).await.unwrap();
    assert_eq!(published(&store).await, [(RELAY_A, HELSINKI.to_owned())]);
    use_zone(&store, HELSINKI).await.unwrap();
    assert!(published(&store).await.is_empty());
    // The policy itself stays blank, so it follows the server, also through a restart.
    drop((store, api));
    owner.await.unwrap();
    let (store, _) = Storage::open(temp.path(), false).await.unwrap();
    use_zone(&store, HELSINKI).await.unwrap();
    assert!(published(&store).await.is_empty());
    set(&store, RELAY_B, "").await;
    assert_eq!(published(&store).await, [(RELAY_B, HELSINKI.to_owned())]);
    use_zone(&store, "EST5").await.unwrap();
    let both = [RELAY_A, RELAY_B].map(|id| (id, "EST5".to_owned()));
    assert_eq!(published(&store).await, both);
    // Back on a server that runs on UTC, blank means that again.
    use_zone(&store, "").await.unwrap();
    assert_eq!(published(&store).await, both.map(|(id, _)| (id, String::new())));
}

#[tokio::test]
async fn policy_form_rejects_invalid_fields_and_publishes_only_valid_records() {
    let temp = tempdir().unwrap();
    let (store, _) = Storage::open(temp.path(), false).await.unwrap();
    let broker = broker_access();
    let api = Api::new(store.clone(), broker.clone()).router();
    enrolled(&store, &api, &broker, RELAY_A, 28).await;
    let (initial, _) = application_policy(&store, 1).await;
    initial.validate().unwrap();
    let name = "w".repeat(hopaganda_proto::settings::MAX_HOSTNAME_BYTES);
    let approved_name = name.clone();
    store
        .call(move |db| Box::pin(db.decide_pairing(RELAY_A, DISPLAY, None, true, approved_name)))
        .await
        .unwrap();
    managed::decode::<RelayDisplays>(&publication(&store, "displays").await)
        .unwrap()
        .validate()
        .unwrap();

    let gui = operator(&store);
    let (cookie, csrf) = session(&gui).await;
    let path = format!("/manage/relays/{RELAY_A}");
    let wifi = serde_json::to_string(&initial.relay_settings.wifi).unwrap();
    let defaults = serde_json::to_string(&initial.display_defaults).unwrap();
    let base = [
        ("csrf", csrf.as_str()),
        ("time_zone", "UTC0"),
        ("hostname", "fictional_relay.example"),
        ("ntp", "ntp.example.test"),
        ("oled_timeout_s", "86400"),
        ("heartbeat_s", "10"),
        ("telemetry_s", "60"),
        ("wifi", wifi.as_str()),
        ("display_defaults", defaults.as_str()),
        ("admin_token", ""),
        ("display_admin_token", ""),
        ("relay_firmware", ""),
        ("display_firmware", ""),
    ];
    let submitted = |field, bad| form_body(&base.map(|(key, value)| (key, if key == field { bad } else { value })));
    let headers = [
        ("cookie", cookie.as_str()),
        ("content-type", "application/x-www-form-urlencoded"),
    ];
    let page = request(&gui, "POST", &path, &headers, submitted("heartbeat_s", "9")).await;
    assert_eq!(page.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = String::from_utf8(body(page).await).unwrap();
    assert!(html.contains("Heartbeat must be between 10 and 3600 seconds."));
    assert!(html.contains(r##"href="#policy-heartbeat_s""##));
    assert!(html.contains("fictional-test-wifi-password"));

    let huge_ca = "-----BEGIN CERTIFICATE-----\n".to_string() + &"x".repeat(7800);
    let large_wifi = serde_json::to_string(&[1, 2, 3].map(|n| WifiProfile {
        ssid: format!("Fictional Enterprise {n}"),
        password: "fixture-password".into(),
        username: "test-user".into(),
        server_domain: "radius.example.test".into(),
        ca: huge_ca.clone(),
        ..WifiProfile::default()
    }))
    .unwrap();
    let json_headers = [headers[0], headers[1], ("accept", "application/json")];
    let bad_ca = serde_json::json!([{"ssid":"fixture","password":"fixture-password","ca":"bad\0text"}]).to_string();
    let partial =
        serde_json::json!([{"ssid":"fixture","password":"fixture-password","address":"192.0.2.7"}]).to_string();
    let short = serde_json::json!([{"ssid":"fixture","password":"short"}]).to_string();
    let enterprise =
        serde_json::json!([{"ssid":"fixture","password":"fixture-password","username":"fixture"}]).to_string();
    for (field, bad) in [
        ("heartbeat_s", "3601"),
        ("telemetry_s", "59"),
        ("telemetry_s", "86401"),
        ("oled_timeout_s", "86401"),
        ("oled_timeout_s", "-1"),
        ("time_zone", "Invalid zone"),
        ("time_zone", "Europe/Nowhere"),
        ("time_zone", "EET"),
        ("time_zone", "EET-2EEST,M13.5.0,M10.5.0"),
        ("hostname", "bad host"),
        ("ntp", "bad host"),
        ("wifi", "[]"),
        ("wifi", "{"),
        ("wifi", large_wifi.as_str()),
        ("wifi", bad_ca.as_str()),
        ("wifi", partial.as_str()),
        ("wifi", short.as_str()),
        ("wifi", enterprise.as_str()),
        ("display_defaults", r#"{"hostname":"forced"}"#),
    ] {
        let response = request(&gui, "POST", &path, &json_headers, submitted(field, bad)).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY, "{field}");
        let issue: serde_json::Value = serde_json::from_slice(&body(response).await).unwrap();
        assert_eq!(issue["field"], field);
        assert!(super::next(&store).await.is_none());
    }
    let previous = store.call(|db| Box::pin(db.relay_policy(RELAY_A))).await.unwrap();
    assert_eq!(previous.relay_settings, initial.relay_settings);
    assert_eq!(previous.display_defaults, initial.display_defaults);

    let full_personal = serde_json::to_string(&[1, 2, 3].map(|n| WifiProfile {
        ssid: format!("{n}{}", "s".repeat(31)),
        password: "p".repeat(63),
        ..WifiProfile::default()
    }))
    .unwrap();
    let response = request(&gui, "POST", &path, &headers, submitted("wifi", &full_personal)).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let record = publication(&store, "config").await;
    let record: RelayConfig = serde_json::from_slice(&record).unwrap();
    record.validate().unwrap();
    assert_eq!(record.relay_settings.hostname, "fictional_relay.example");
    // Pages name the relay by its assigned hostname, like displays by their names.
    let named = format!(r#"fictional_relay.example · <span class="device-id">{RELAY_A}</span>"#);
    for page in ["/fleet", "/manage", &format!("/manage/relays/{RELAY_A}")] {
        let html = String::from_utf8(body(request(&gui, "GET", page, &headers[..1], "").await).await).unwrap();
        assert!(html.contains(&named), "{page}");
    }
    assert_eq!(record.relay_settings.heartbeat_s, 10);
    assert_eq!(record.relay_settings.telemetry_s, 60);
    assert_eq!(record.relay_settings.oled_timeout_s, 86400);
    assert_eq!(record.display_record(&name).profiles.as_ref().unwrap().len(), 3);
    assert!(
        record.display_record(&name).encode_completed().unwrap().len() <= hopaganda_proto::settings::MAX_SETTINGS_BYTES
    );
    assert!(super::next(&store).await.is_none());
    // A zone named as the shared list names it is saved as its POSIX rule.
    let response = request(&gui, "POST", &path, &headers, submitted("time_zone", " tallinn ")).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let record: RelayConfig = serde_json::from_slice(&publication(&store, "config").await).unwrap();
    assert_eq!(record.relay_settings.time_zone, "EET-2EEST,M3.5.0/3,M10.5.0/4");
    let html = String::from_utf8(body(request(&gui, "GET", &path, &headers[..1], "").await).await).unwrap();
    assert!(
        html.contains(r#"value="EET-2EEST,M3.5.0/3,M10.5.0/4""#) && html.contains("<datalist id=\"zones\" data-zones>")
    );
    let zones = request(&gui, "GET", "/assets/zones.js", &headers[..1], "").await;
    assert_eq!(zones.status(), StatusCode::OK);
    assert!(super::next(&store).await.is_none());

    let enterprise_only = serde_json::json!([{
        "ssid": "Fixture Enterprise", "username": "fixture", "password": "fictional-test-password",
        "server_domain": "radius.example.test", "ca": "-----BEGIN CERTIFICATE-----\nZmljdGlvbmFs\n-----END CERTIFICATE-----"
    }]).to_string();
    assert_eq!(
        request(&gui, "POST", &path, &headers, submitted("wifi", &enterprise_only))
            .await
            .status(),
        StatusCode::SEE_OTHER
    );
    let relay = request(&gui, "GET", &path, &headers[..1], "").await;
    assert!(
        String::from_utf8(body(relay).await)
            .unwrap()
            .contains("Displays have no WPA-Personal profile to inherit")
    );
}

#[tokio::test]
async fn pairings_publish_independently_and_fenced_relay_stops() {
    let temp = tempdir().unwrap();
    let (store, _) = Storage::open(temp.path(), false).await.unwrap();
    let broker = broker_access();
    let api = Api::new(store.clone(), broker.clone()).router();
    let auth = enrolled(&store, &api, &broker, RELAY_A, 11).await;
    let (config, empty) = application_policy(&store, 1).await;
    assert_eq!(config.relay_settings.wifi[0].ssid, "Fictional-Wi-Fi");
    assert!(empty.displays.is_empty());
    let pairing = |display| PairingRequest {
        display,
        bond: None,
        model: "E1002".into(),
        firmware: "1.2.0".into(),
        name: "workshop".into(),
        build: None,
        request: None,
    };
    for _ in 0..2 {
        let reply: PairingReply =
            value(device_json(&api, "displays/pending", Some(&auth.device_token), &pairing(DISPLAY)).await).await;
        assert_eq!(reply.state, Decision::Pending);
    }
    let gui = operator(&store);
    let (cookie, csrf) = session(&gui).await;
    let headers = [
        ("cookie", cookie.as_str()),
        ("content-type", "application/x-www-form-urlencoded"),
    ];
    let submit = |id, decision| {
        (
            format!("/manage/relays/{RELAY_A}/displays/{id}"),
            format!("csrf={csrf}&name=lobby_2.example&decision={decision}"),
        )
    };
    let (path, form) = submit(DISPLAY, "approve");
    let bad = request(
        &gui,
        "POST",
        &path,
        &headers,
        form.replace("lobby_2.example", "lobby..example"),
    )
    .await;
    assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        String::from_utf8(body(bad).await)
            .unwrap()
            .contains(&format!("display-name-error-{DISPLAY}"))
    );
    assert!(super::next(&store).await.is_none());
    assert_eq!(
        request(&gui, "POST", &path, &headers, form).await.status(),
        StatusCode::SEE_OTHER
    );
    let revised: RelayDisplays = managed::decode(&publication(&store, "displays").await).unwrap();
    assert_eq!(revised.displays[0].name, "lobby_2.example");
    let page = request(&gui, "GET", &format!("/manage/relays/{RELAY_A}"), &headers[..1], "").await;
    let html = String::from_utf8(body(page).await).unwrap();
    assert!(
        html.contains("data-hostname-warning>") && html.contains("Older relay or display firmware will refuse this.")
    );
    config.display_record(&revised.displays[0].name).encode().unwrap();
    assert!(revised.revision > empty.revision);
    let reply: PairingReply =
        value(device_json(&api, "displays/pending", Some(&auth.device_token), &pairing(DISPLAY)).await).await;
    assert_eq!(reply.state, Decision::Approved);

    device_json(&api, "displays/pending", Some(&auth.device_token), &pairing(SECOND)).await;
    let (path, form) = submit(SECOND, "reject");
    assert_eq!(
        request(&gui, "POST", &path, &headers, form).await.status(),
        StatusCode::SEE_OTHER
    );
    let reply: PairingReply =
        value(device_json(&api, "displays/pending", Some(&auth.device_token), &pairing(SECOND)).await).await;
    assert_eq!(reply.state, Decision::Rejected);
    assert!(super::next(&store).await.is_none());

    let held = RevisionCheck {
        content: None,
        settings: Some(config.revision),
        displays: Some(revised.revision),
    };
    assert_eq!(
        value::<RevisionReply>(device_json(&api, "revisions", Some(&auth.device_token), &held).await)
            .await
            .state,
        Standing::Current
    );
    let ahead = RevisionCheck {
        settings: Some(config.revision + 1),
        ..held
    };
    assert_eq!(
        value::<RevisionReply>(device_json(&api, "revisions", Some(&auth.device_token), &ahead).await)
            .await
            .state,
        Standing::Fenced
    );
    store.call(|db| Box::pin(db.rebuild())).await.unwrap();
    assert!(super::next(&store).await.is_none());
}

#[tokio::test]
async fn backup_migration_preserves_the_pre_history_archive() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let path = dir.join("politburo.db");
    let bytes = serde_json::to_vec(&serde_json::json!({
        "state": {"device": RELAY_A, "schema": 1, "firmware": "fictional-previous"},
    }))
    .unwrap();
    let sha = Sha256::digest(&bytes);
    let digest = hex::encode(sha);
    crate::files::durable_blob(dir, "backups", &digest, &bytes).unwrap();
    {
        let db = turso::Builder::new_local(path.to_str().unwrap()).build().await.unwrap();
        let conn = db.connect().unwrap();
        for migration in [
            include_str!("../../migrations/001_initial.sql"),
            include_str!("../../migrations/002_managed.sql"),
            include_str!("../../migrations/003_delivery.sql"),
        ] {
            conn.execute_batch(migration).await.unwrap();
        }
        conn.pragma_update("user_version", 3).await.unwrap();
        conn.execute("INSERT INTO relays(id) VALUES (?1)", [RELAY_A.to_string()])
            .await
            .unwrap();
        conn.execute(
            "INSERT INTO managed_relays(relay_id, model, firmware, device_hash, mqtt_hash, epoch, settings, display_defaults)
             VALUES (?1, 'fictional-relay', 'fictional-previous', zeroblob(32), zeroblob(32), 0, '{}', '{}')",
            [RELAY_A.to_string()],
        )
        .await
        .unwrap();
        conn.execute(
            "INSERT INTO latest_backup VALUES (?1,?2,?3,?4)",
            turso::params![RELAY_A.to_string(), digest, bytes.len() as i64, 42],
        )
        .await
        .unwrap();
    }
    std::fs::write(dir.join("revocations.jsonl"), "").unwrap();

    let (store, _) = Storage::open(dir, false).await.unwrap();
    assert_eq!(store.call(|db| Box::pin(db.relay_site(RELAY_A))).await.unwrap(), None);
    let rows = store.call(|db| Box::pin(db.backup_rows(RELAY_A))).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].stored_ms, 42);
    assert_eq!(rows[0].firmware, None);
    let id = rows[0].id;
    assert_eq!(
        store
            .call(move |db| Box::pin(db.download_backup(RELAY_A, id)))
            .await
            .unwrap(),
        bytes
    );
    let metadata =
        crate::files::archive_metadata(RELAY_A, &bytes, &format!("sha-256=:{}:", STANDARD.encode(sha))).unwrap();
    assert!(
        !store
            .call(move |db| Box::pin(db.write_backup(RELAY_A, RELAY_A, metadata, bytes)))
            .await
            .unwrap()
    );
    let filled = store.call(|db| Box::pin(db.backup_rows(RELAY_A))).await.unwrap();
    assert_eq!(filled[0].id, id);
    assert_eq!(filled[0].firmware.as_deref(), Some("fictional-previous"));
}

#[tokio::test]
async fn backup_history_is_private_audited_and_pruned_except_active_latest() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempdir().unwrap();
    let (store, _) = Storage::open(temp.path(), false).await.unwrap();
    let broker = broker_access();
    let api = Api::new(store.clone(), broker.clone()).router();
    let relay_a = enrolled(&store, &api, &broker, RELAY_A, 31).await;
    let relay_b = enrolled(&store, &api, &broker, RELAY_B, 32).await;
    let upload = async |credentials: &Credentials, version, marker| {
        let archive = serde_json::to_vec(&serde_json::json!({
            "state": {"device": credentials.relay, "schema": 1, "firmware": version, "fictional_private": marker},
        }))
        .unwrap();
        let digest = Sha256::digest(&archive);
        let response = request(
            &api,
            "PUT",
            "/device/v1/backup",
            &[
                ("authorization", &bearer(&credentials.device_token)),
                ("content-type", "application/octet-stream"),
                ("content-digest", &format!("sha-256=:{}:", STANDARD.encode(digest))),
            ],
            archive.clone(),
        )
        .await;
        (
            response.status(),
            archive,
            temp.path().join("backups").join(hex::encode(digest)),
        )
    };
    let (status, archived, old_file) = upload(&relay_a, "fixture-1.0", "fictional older secret").await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _, newest_file) = upload(&relay_a, "fixture-1.1", "fictional newer secret").await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(
        upload(&relay_a, "fixture-1.1", "fictional newer secret").await.0,
        StatusCode::OK
    );
    let (status, _, revoked_file) = upload(&relay_b, "fixture-1.0", "fictional second relay secret").await;
    assert_eq!(status, StatusCode::CREATED);
    let history = store.call(|db| Box::pin(db.backup_rows(RELAY_A))).await.unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].firmware.as_deref(), Some("fixture-1.1"));
    let old_id = history[1].id;
    assert_eq!(
        std::fs::metadata(&old_file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(old_file.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );

    let gui = operator(&store);
    let (cookie, csrf) = session(&gui).await;
    let headers = [
        ("cookie", cookie.as_str()),
        ("content-type", "application/x-www-form-urlencoded"),
    ];
    let page = request(&gui, "GET", &format!("/manage/relays/{RELAY_A}"), &headers[..1], "").await;
    let html = String::from_utf8(body(page).await).unwrap();
    assert!(html.contains("fixture-1.0") && html.contains("fixture-1.1"));
    assert!(!html.contains("fictional older secret") && !html.contains("fictional newer secret"));

    let path = format!("/manage/relays/{RELAY_A}/backups/{old_id}/download");
    let wrong = format!("/manage/relays/{RELAY_B}/backups/{old_id}/download");
    let form = format!("csrf={csrf}");
    for (app, path, headers, data, status) in [
        (&gui, path.as_str(), &headers[1..], form.as_str(), StatusCode::SEE_OTHER),
        (&gui, path.as_str(), &headers[..], "csrf=wrong", StatusCode::FORBIDDEN),
        (&gui, wrong.as_str(), &headers[..], form.as_str(), StatusCode::NOT_FOUND),
        (&api, path.as_str(), &headers[..], form.as_str(), StatusCode::NOT_FOUND),
    ] {
        assert_eq!(
            request(app, "POST", path, headers, data.to_owned()).await.status(),
            status
        );
    }
    let download = request(&gui, "POST", &path, &headers, form).await;
    assert_eq!(download.status(), StatusCode::OK);
    assert_eq!(download.headers()["cache-control"], "no-store");
    assert_eq!(download.headers()["content-type"], "application/octet-stream");
    assert!(
        download.headers()["content-disposition"]
            .to_str()
            .unwrap()
            .starts_with("attachment;")
    );
    assert_eq!(body(download).await, archived);
    assert_eq!(store.call(|db| Box::pin(db.backup_download_count())).await.unwrap(), 1);

    store
        .call(|db| {
            Box::pin(async move {
                db.revoke(RELAY_B, &RELAY_B.to_string(), "Fictional retirement".into())
                    .await
            })
        })
        .await
        .unwrap();
    let now = crate::storage::now_ms().unwrap();
    store
        .call(move |db| Box::pin(db.prune_backups(now + 2 * 86_400_000, 7)))
        .await
        .unwrap();
    assert!(old_file.exists() && revoked_file.exists());
    store
        .call(move |db| Box::pin(db.prune_backups(now + 8 * 86_400_000, 7)))
        .await
        .unwrap();
    assert!(!old_file.exists() && !revoked_file.exists() && newest_file.exists());
    assert_eq!(
        store.call(|db| Box::pin(db.backup_rows(RELAY_A))).await.unwrap().len(),
        1
    );
    assert!(
        store
            .call(|db| Box::pin(db.backup_rows(RELAY_B)))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn backup_size_digest_identity_and_idempotence() {
    let temp = tempdir().unwrap();
    let (store, _) = Storage::open(temp.path(), false).await.unwrap();
    let broker = broker_access();
    let api = Api::new(store.clone(), broker.clone()).router();
    let credentials = enrolled(&store, &api, &broker, RELAY_A, 12).await;
    let bytes = format!(r#"{{"state":{{"device":"{RELAY_A}","fictional":true}}}}"#).into_bytes();
    let digest = |bytes: &[u8]| format!("sha-256=:{}:", STANDARD.encode(Sha256::digest(bytes)));
    let auth = bearer(&credentials.device_token);
    let upload = |bytes, digest: String| {
        let auth = auth.clone();
        let api = &api;
        async move {
            request(
                api,
                "PUT",
                "/device/v1/backup",
                &[
                    ("authorization", &auth),
                    ("content-type", "application/octet-stream"),
                    ("content-digest", &digest),
                ],
                bytes,
            )
            .await
        }
    };
    assert_eq!(
        upload(bytes.clone(), digest(&bytes)).await.status(),
        StatusCode::CREATED
    );
    assert_eq!(upload(bytes.clone(), digest(&bytes)).await.status(), StatusCode::OK);
    let disk = temp.path().join("backups").join(hex::encode(Sha256::digest(&bytes)));
    assert_eq!(std::fs::read(disk).unwrap(), bytes);
    device_error(
        upload(bytes.clone(), digest(b"other")).await,
        StatusCode::BAD_REQUEST,
        ErrorCode::DigestMismatch,
    )
    .await;
    let wrong = format!(r#"{{"state":{{"device":"{RELAY_B}"}}}}"#).into_bytes();
    device_error(
        upload(wrong.clone(), digest(&wrong)).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        ErrorCode::IdentityMismatch,
    )
    .await;
    let huge = vec![b' '; managed::MAX_ARCHIVE_BYTES + 1];
    let hash = digest(&huge);
    device_error(
        upload(huge, hash).await,
        StatusCode::PAYLOAD_TOO_LARGE,
        ErrorCode::TooLarge,
    )
    .await;

    for _ in 0..120 {
        let status = request(&api, "GET", "/device/v1/enrollments/current", &[], "").await;
        if status.status() == StatusCode::TOO_MANY_REQUESTS {
            assert_eq!(status.headers()["retry-after"], "60");
            return;
        }
    }
    panic!("expected rate limit");
}

#[tokio::test]
async fn backup_quota_rejects_new_archives_and_keeps_each_relays_latest() {
    let temp = tempdir().unwrap();
    let quota = managed::MAX_ARCHIVE_BYTES;
    let (store, _) = Storage::open_configured(temp.path(), None, quota as i64).await.unwrap();
    let broker = broker_access();
    let api = Api::new(store.clone(), broker.clone()).router();
    let a = enrolled(&store, &api, &broker, RELAY_A, 12).await;
    let b = enrolled(&store, &api, &broker, RELAY_B, 13).await;
    let archive = |relay: DeviceId, revision: u8, size: usize| {
        let mut bytes = format!(r#"{{"state":{{"device":"{relay}","revision":{revision}}}}}"#).into_bytes();
        bytes.resize(size, b' ');
        bytes
    };
    let upload = async |credentials: &managed::Credentials, bytes: &[u8]| {
        let auth = bearer(&credentials.device_token);
        let digest = format!("sha-256=:{}:", STANDARD.encode(Sha256::digest(bytes)));
        request(
            &api,
            "PUT",
            "/device/v1/backup",
            &[
                ("authorization", &auth),
                ("content-type", "application/octet-stream"),
                ("content-digest", &digest),
            ],
            bytes.to_vec(),
        )
        .await
    };
    let blob = |bytes: &[u8]| temp.path().join("backups").join(hex::encode(Sha256::digest(bytes)));
    let old = archive(RELAY_A, 1, quota / 2);
    let latest = archive(RELAY_A, 2, quota / 2);
    let next = archive(RELAY_A, 3, quota / 2);
    assert_eq!(upload(&a, &old).await.status(), StatusCode::CREATED);
    assert_eq!(upload(&a, &latest).await.status(), StatusCode::CREATED);
    assert_eq!(upload(&a, &latest).await.status(), StatusCode::OK);
    device_error(
        upload(&a, &next).await,
        StatusCode::TOO_MANY_REQUESTS,
        ErrorCode::RateLimited,
    )
    .await;
    assert!(!blob(&next).exists());
    let rows = store.call(|db| Box::pin(db.backup_rows(RELAY_A))).await.unwrap();
    assert_eq!(rows.len(), 2);
    let latest_id = rows[0].id;
    let restored = store
        .call(move |db| Box::pin(db.download_backup(RELAY_A, latest_id)))
        .await
        .unwrap();
    assert_eq!(restored, latest);
    assert_eq!(
        upload(&b, &archive(RELAY_B, 1, quota)).await.status(),
        StatusCode::CREATED
    );

    let now = crate::storage::now_ms().unwrap();
    store
        .call(move |db| Box::pin(db.prune_backups(now + 1_000, 0)))
        .await
        .unwrap();
    assert!(!blob(&old).exists());
    assert!(blob(&latest).exists());
    assert_eq!(upload(&a, &next).await.status(), StatusCode::CREATED);
}

pub(super) fn display_file(version: &str) -> Vec<u8> {
    let mut bytes = firmware::encode_header("E1002", firmware::DISPLAY_PROJECT, version, 400, &[7; 32], &[3]).unwrap();
    bytes.extend([1, 2, 3]);
    bytes
}

pub(super) fn relay_file() -> Vec<u8> {
    let mut bytes = vec![0; firmware::APP_BUILD_END];
    bytes[0] = 0xe9;
    bytes[12] = 9;
    bytes[32..36].copy_from_slice(&0xabcd_5432u32.to_le_bytes());
    bytes[48..53].copy_from_slice(b"1.3.1");
    bytes[80..95].copy_from_slice(b"hopaganda-relay");
    bytes
}

#[test]
fn firmware_builds_come_from_the_image_and_the_first_package_block() {
    let mut image = relay_file();
    image[176..208].copy_from_slice(&[0xab; 32]);
    assert_eq!(
        crate::files::firmware_info(&image).unwrap().build.as_deref(),
        Some("abababab")
    );
    assert_eq!(crate::files::firmware_info(&relay_file()).unwrap().build, None);
    let block = miniz_oxide::deflate::compress_to_vec_zlib(&image, 6);
    let length = u32::try_from(block.len()).unwrap();
    let image_bytes = u32::try_from(image.len()).unwrap();
    let mut package = firmware::encode_header(
        "E1002",
        firmware::DISPLAY_PROJECT,
        "1.3.0",
        image_bytes,
        &[9; 32],
        &[length],
    )
    .unwrap();
    package.extend(block);
    assert_eq!(crate::files::firmware_build(&package).as_deref(), Some("abababab"));
}

#[tokio::test]
async fn latest_firmware_follows_uploads_and_assigned_files_cannot_be_deleted() {
    let temp = tempdir().unwrap();
    let (store, _) = Storage::open(temp.path(), false).await.unwrap();
    let broker = broker_access();
    let api = Api::new(store.clone(), broker.clone()).router();
    enrolled(&store, &api, &broker, RELAY_A, 15).await;
    let rebuild = {
        let mut bytes =
            firmware::encode_header("E1002", firmware::DISPLAY_PROJECT, "1.3.0", 400, &[8; 32], &[3]).unwrap();
        bytes.extend([1, 2, 3]);
        bytes
    };
    let (first, newer, older, same, list) = store
        .call(move |db| {
            Box::pin(async move {
                let first = db.store_firmware(display_file("1.2.3")).await?;
                db.set_firmware_latest(RELAY_A, [false, true]).await?;
                let newer = db.store_firmware(display_file("1.3.0")).await?;
                let after_newer = db.relay_policy(RELAY_A).await?.relay_settings.display_firmware;
                let older = db.store_firmware(display_file("1.2.9")).await?;
                let after_older = db.relay_policy(RELAY_A).await?.relay_settings.display_firmware;
                assert_eq!(after_newer, after_older, "an older upload does not replace the latest");
                let same = db.store_firmware(rebuild).await?;
                let list = db.firmware_list().await?;
                Ok((first, newer, older, same, (after_newer, list)))
            })
        })
        .await
        .unwrap();
    let (after_newer, list) = list;
    assert_eq!(
        after_newer,
        Some(crate::files::package(&newer.digest, newer.size).unwrap())
    );
    let digests: Vec<_> = list.iter().map(|entry| entry.file.digest.as_str()).collect();
    assert_eq!(
        digests,
        [&same.digest, &older.digest, &newer.digest, &first.digest],
        "newest upload first"
    );
    let in_use: Vec<_> = list.iter().map(|entry| (entry.assigned, entry.latest)).collect();
    assert_eq!(
        in_use,
        [(1, 1), (0, 0), (0, 0), (0, 0)],
        "a rebuild of the same version is the latest"
    );
    assert!(list.iter().all(|entry| entry.uploaded.is_some()));

    let stored = temp.path().join("firmware");
    let delete = |digest: String| {
        let store = store.clone();
        async move {
            store
                .call(move |db| Box::pin(async move { db.delete_firmware(&digest).await }))
                .await
        }
    };
    assert!(matches!(delete(same.digest.clone()).await, Err(Error::Conflict(_))));
    assert!(stored.join(&same.digest).exists());
    delete(first.digest.clone()).await.unwrap();
    assert!(!stored.join(&first.digest).exists());
    assert!(matches!(delete(first.digest.clone()).await, Err(Error::NotFound)));
    assert!(matches!(delete("../firmware".into()).await, Err(Error::NotFound)));
    store
        .call(|db| Box::pin(db.set_firmware_latest(RELAY_A, [false, false])))
        .await
        .unwrap();
    assert!(
        matches!(delete(same.digest.clone()).await, Err(Error::Conflict(_))),
        "still named explicitly"
    );
}

#[tokio::test]
async fn firmware_upload_assignment_scope_history_and_ranges() {
    let temp = tempdir().unwrap();
    let (store, _) = Storage::open(temp.path(), false).await.unwrap();
    let broker = broker_access();
    let api = Api::new(store.clone(), broker.clone()).router();
    let auth = enrolled(&store, &api, &broker, RELAY_A, 13).await;
    let other = enrolled(&store, &api, &broker, RELAY_B, 14).await;
    let gui = operator(&store);
    let (cookie, csrf) = session(&gui).await;
    let relay = relay_file();
    let upload_headers = [
        ("cookie", cookie.as_str()),
        ("content-type", "multipart/form-data; boundary=fictional-boundary"),
    ];
    let upload = |file: Vec<u8>| {
        let mut bytes = format!(
            "--fictional-boundary\r\nContent-Disposition: form-data; name=\"csrf\"\r\n\r\n{csrf}\r\n\
            --fictional-boundary\r\nContent-Disposition: form-data; name=\"firmware\"; filename=\"fixture.bin\"\r\n\r\n"
        )
        .into_bytes();
        bytes.extend(file);
        bytes.extend_from_slice(b"\r\n--fictional-boundary--\r\n");
        request(&gui, "POST", "/manage/firmware", &upload_headers, bytes)
    };
    let relay_hash = hex::encode(Sha256::digest(&relay));
    let uploaded = upload(relay.clone()).await;
    assert_eq!(uploaded.status(), StatusCode::OK);
    let confirmation = String::from_utf8(body(uploaded).await).unwrap();
    assert!(confirmation.contains("/assets/operator.css") && confirmation.contains(&relay_hash));
    let mut wrong = relay.clone();
    wrong[12] = 0;
    assert_eq!(upload(wrong).await.status(), StatusCode::BAD_REQUEST);

    let versions = ["1.2.1", "1.2.2", "1.2.3"];
    let mut hashes = Vec::new();
    for version in versions {
        let file = display_file(version);
        let fingerprint = hex::encode(Sha256::digest(&file));
        assert_eq!(upload(file).await.status(), StatusCode::OK);
        let policy = store.call(|db| Box::pin(db.relay_policy(RELAY_A))).await.unwrap();
        let mut wifi = policy.relay_settings.wifi;
        wifi[0].password.clear();
        let wifi = serde_json::to_string(&wifi).unwrap();
        let defaults = serde_json::to_string(&policy.display_defaults).unwrap();
        let form = form_body(&[
            ("csrf", &csrf),
            ("time_zone", "UTC0"),
            ("hostname", "fictional-relay"),
            ("ntp", ""),
            ("oled_timeout_s", "90"),
            ("heartbeat_s", "30"),
            ("telemetry_s", "180"),
            ("wifi", &wifi),
            ("display_defaults", &defaults),
            ("admin_token", ""),
            ("display_admin_token", ""),
            ("display_firmware", &fingerprint),
            ("relay_firmware", &relay_hash),
        ]);
        let response = request(
            &gui,
            "POST",
            &format!("/manage/relays/{RELAY_A}"),
            &[
                ("cookie", &cookie),
                ("content-type", "application/x-www-form-urlencoded"),
            ],
            form,
        )
        .await;
        let status = response.status();
        assert_eq!(
            status,
            StatusCode::SEE_OTHER,
            "{}",
            String::from_utf8_lossy(&body(response).await)
        );
        let policy = store.call(|db| Box::pin(db.relay_policy(RELAY_A))).await.unwrap();
        assert_eq!(policy.relay_settings.wifi[0].password, "fictional-test-wifi-password");
        hashes.push(fingerprint);
    }
    assert_eq!(temp.path().join("firmware").read_dir().unwrap().count(), 4);
    let current = display_file(versions[2]);
    let (headers, bytes) = firmware_over_http1(&api, &auth.device_token, &hashes[2], None).await;
    assert!(headers.starts_with("HTTP/1.1 200 OK\r\n"), "{headers}");
    assert!(
        headers
            .lines()
            .any(|line| line == format!("content-length: {}", current.len())),
        "{headers}"
    );
    assert_eq!(bytes, current);

    let (headers, _) = firmware_over_http1(&api, &other.device_token, &hashes[2], None).await;
    assert!(headers.starts_with("HTTP/1.1 404 "), "{headers}");

    let download = |secret: &Secret, digest: &str, range: &'static str| {
        let auth = bearer(secret);
        let path = format!("/device/v1/firmware/{digest}");
        let api = &api;
        async move { request(api, "GET", &path, &[("authorization", &auth), ("range", range)], "").await }
    };
    device_error(
        download(&auth.device_token, &hashes[0], "bytes=0-9").await,
        StatusCode::NOT_FOUND,
        ErrorCode::NotFound,
    )
    .await;
    for (version, digest) in versions.iter().zip(&hashes).skip(1) {
        let (headers, bytes) = firmware_over_http1(&api, &auth.device_token, digest, Some("bytes=-3")).await;
        assert!(headers.starts_with("HTTP/1.1 206 Partial Content\r\n"), "{headers}");
        let size = display_file(version).len();
        let range = format!("content-range: bytes {}-{}/{size}", size - 3, size - 1);
        assert!(headers.lines().any(|line| line == range), "{headers}");
        assert_eq!(bytes, [1, 2, 3]);
    }
    let response = download(&auth.device_token, &relay_hash, "bytes=999999-").await;
    assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);
}

async fn firmware_over_http1(api: &Router, token: &Secret, digest: &str, range: Option<&str>) -> (String, Vec<u8>) {
    use hyper::server::conn::http1;
    use hyper_util::{rt::TokioIo, service::TowerToHyperService};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        time::timeout,
    };

    let (mut client, server) = tokio::io::duplex(8192);
    let response = async move {
        let mut request = format!(
            "GET /device/v1/firmware/{digest} HTTP/1.1\r\nHost: relay.example.test\r\n\
             Connection: close\r\nAuthorization: {}\r\n",
            bearer(token),
        );
        if let Some(range) = range {
            request.push_str(&format!("Range: {range}\r\n"));
        }
        request.push_str("\r\n");
        client.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        client.read_to_end(&mut response).await.unwrap();
        response
    };
    let serve = http1::Builder::new().serve_connection(TokioIo::new(server), TowerToHyperService::new(api.clone()));
    let (serve, response) = timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(serve, response)
    })
    .await
    .unwrap();
    serve.unwrap();
    let split = response.windows(4).position(|bytes| bytes == b"\r\n\r\n").unwrap() + 4;
    (
        String::from_utf8(response[..split].to_vec()).unwrap(),
        response[split..].to_vec(),
    )
}

async fn snap(store: &Storage, target: &Path) {
    let path = target.to_owned();
    store
        .call(move |db| Box::pin(async move { db.snapshot(&path).await }))
        .await
        .unwrap();
}

#[tokio::test]
async fn revoked_credentials_stay_denied_after_snapshot_restore() {
    let temp = tempdir().unwrap();
    let (store, owner) = Storage::open(temp.path(), false).await.unwrap();
    let broker = broker_access();
    let api = Api::new(store.clone(), broker.clone()).router();
    let credentials = enrolled(&store, &api, &broker, RELAY_A, 15).await;
    let snapshot = temp.path().join("before.db");
    snap(&store, &snapshot).await;
    let callbacks = broker::callbacks(store.clone(), CentralAccount::new("politburo", "central", "fictional"));
    assert_eq!(mqtt_login(&callbacks, &credentials).await, "allow");
    let gui = operator(&store);
    let (cookie, csrf) = session(&gui).await;
    let headers = [
        ("cookie", cookie.as_str()),
        ("content-type", "application/x-www-form-urlencoded"),
    ];
    let revoke_path = format!("/manage/relays/{RELAY_A}/revoke");
    assert_eq!(
        request(
            &gui,
            "POST",
            &revoke_path,
            &headers,
            format!("csrf={csrf}&confirm={RELAY_B}&reason=Fictional+loss")
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        request(
            &gui,
            "POST",
            &revoke_path,
            &headers,
            format!("csrf={csrf}&confirm={RELAY_A}&reason=Fictional+loss")
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(mqtt_login(&callbacks, &credentials).await, "deny");
    assert!(super::next(&store).await.is_none());
    let kicks = store.call(|db| Box::pin(db.kicks())).await.unwrap();
    assert_eq!((kicks[0].0.relay, kicks[0].1), (RELAY_A, RELAY_A));
    drop((api, gui, callbacks, store));
    owner.await.unwrap();

    let restore = tempdir().unwrap();
    std::fs::copy(&snapshot, restore.path().join("politburo.db")).unwrap();
    assert!(Storage::open(restore.path(), false).await.is_err());
    std::fs::copy(
        temp.path().join("revocations.jsonl"),
        restore.path().join("revocations.jsonl"),
    )
    .unwrap();
    let (store, _) = Storage::open(restore.path(), false).await.unwrap();
    let api = Api::new(store.clone(), broker).router();
    let callbacks = broker::callbacks(store.clone(), CentralAccount::new("politburo", "central", "fictional"));
    assert_eq!(mqtt_login(&callbacks, &credentials).await, "deny");
    device_error(
        device_json(
            &api,
            "revisions",
            Some(&credentials.device_token),
            &RevisionCheck::default(),
        )
        .await,
        StatusCode::UNAUTHORIZED,
        ErrorCode::Unauthorized,
    )
    .await;
    let entries = store.call(|db| Box::pin(db.relay_rows())).await.unwrap();
    assert!(entries[0].revoked.is_some() && entries[0].kick_pending);
    let (kick, _) = kicks[0];
    store
        .call(move |db| Box::pin(async move { db.kicked(kick) }))
        .await
        .unwrap();
    assert!(store.call(|db| Box::pin(db.kicks())).await.unwrap().is_empty());
}

fn message(path: &str, bytes: Vec<u8>, retained: bool) -> Publish {
    let mut message = Publish::new(format!("hopaganda/v1/relay/{RELAY_A}/{path}"), QoS::AtLeastOnce, bytes);
    message.retain = retained;
    message
}

#[tokio::test]
async fn despot_manages_sites_and_moves_relays_between_fleet_groups() {
    let temp = tempdir().unwrap();
    let (store, owner) = Storage::open(temp.path(), false).await.unwrap();
    let broker = broker_access();
    let api = Api::new(store.clone(), broker.clone()).router();
    enrolled(&store, &api, &broker, RELAY_A, 40).await;
    enrolled(&store, &api, &broker, RELAY_B, 41).await;
    let gui = operator(&store);
    let (cookie, csrf) = session(&gui).await;
    let headers = [
        ("cookie", cookie.as_str()),
        ("content-type", "application/x-www-form-urlencoded"),
    ];
    let assign = format!("/manage/relays/{RELAY_A}/site");
    let relay = format!("/manage/relays/{RELAY_A}");
    let post = async |path: &str, fields: &[(&str, &str)], status| {
        let form = form_body(fields);
        let response = request(&gui, "POST", path, &headers, form).await;
        assert_eq!(response.status(), status, "{path}");
        response
    };
    let read = async |path: &str| {
        let response = request(&gui, "GET", path, &headers[..1], "").await;
        assert_eq!(response.status(), StatusCode::OK);
        String::from_utf8(body(response).await).unwrap()
    };

    let signed_out = request(&gui, "GET", "/sites", &[], "").await;
    assert_eq!(signed_out.status(), StatusCode::SEE_OTHER);
    assert_eq!(signed_out.headers()[header::LOCATION], "/login?next=/sites");
    let signed_out = request(&gui, "POST", "/sites", &headers[1..], "csrf=made-up&name=Unauthorized").await;
    assert_eq!(signed_out.status(), StatusCode::SEE_OTHER);
    assert_eq!(signed_out.headers()[header::LOCATION], "/login");
    post(
        "/sites",
        &[("csrf", "made-up"), ("name", "Fictional Gallery")],
        StatusCode::FORBIDDEN,
    )
    .await;
    post("/sites", &[("csrf", &csrf), ("name", "   ")], StatusCode::BAD_REQUEST).await;
    assert!(read("/fleet").await.contains(">All relays</h2>"));
    for (name, status) in [
        ("Moon Gallery", StatusCode::SEE_OTHER),
        ("Beech Hall", StatusCode::SEE_OTHER),
        (" Moon Gallery ", StatusCode::CONFLICT),
    ] {
        post("/sites", &[("csrf", &csrf), ("name", name)], status).await;
    }
    let sites = store.call(|db| Box::pin(db.sites())).await.unwrap();
    assert_eq!((&*sites[0].name, &*sites[1].name), ("Beech Hall", "Moon Gallery"));
    let id = sites[1].id;
    let site = id.to_string();
    let rename = format!("/sites/{id}/rename");
    let delete = format!("/sites/{id}/delete");
    post(&assign, &[("csrf", &csrf), ("site_id", "999")], StatusCode::NOT_FOUND).await;
    post(
        &assign,
        &[("csrf", "made-up"), ("site_id", &site)],
        StatusCode::FORBIDDEN,
    )
    .await;
    post(&assign, &[("csrf", &csrf), ("site_id", &site)], StatusCode::SEE_OTHER).await;
    post(&assign, &[("csrf", &csrf), ("site_id", &site)], StatusCode::SEE_OTHER).await;
    assert!(
        read(&relay)
            .await
            .contains(&format!("value=\"{id}\" selected>Moon Gallery"))
    );
    assert!(read("/sites").await.contains("1 assigned relay"));

    post(
        &rename,
        &[("csrf", &csrf), ("name", "Beech Hall")],
        StatusCode::CONFLICT,
    )
    .await;
    post(
        &rename,
        &[("csrf", &csrf), ("name", "Willow Gallery")],
        StatusCode::SEE_OTHER,
    )
    .await;
    let content = super::create(&store, "Willow Gallery hours", "Fictional hours").await;
    super::assign(&store, RELAY_A, content.id).await;
    let fleet = read("/fleet").await;
    let beech = fleet.find(">Beech Hall</h2>").unwrap();
    let willow = fleet.find(">Willow Gallery</h2>").unwrap();
    let unassigned = fleet.find(">No site</h2>").unwrap();
    assert!(beech < willow && willow < unassigned);
    assert!(fleet[beech..willow].contains("No relays assigned."));
    assert!(fleet[willow..unassigned].contains(&RELAY_A.to_string()));
    assert!(fleet[willow..unassigned].contains(&format!(
        r#"<a href="/content/{}">Willow Gallery hours</a> <small>Version 1</small>"#,
        content.id
    )));
    assert!(fleet[unassigned..].contains("No default content"));
    assert!(
        fleet[willow..unassigned].contains("Pending content <strong>1</strong> · Pending settings <strong>1</strong>")
    );
    assert!(fleet[unassigned..].contains(&RELAY_B.to_string()));
    assert!(fleet[unassigned..].contains("Pending content <strong>0</strong> · Pending settings <strong>1</strong>"));
    // A named relay lists before unnamed ones, whatever their IDs.
    let manage = read("/manage").await;
    assert!(manage.find(&RELAY_A.to_string()).unwrap() < manage.find(&RELAY_B.to_string()).unwrap());
    store
        .call(|db| {
            Box::pin(async move {
                let mut policy = db.relay_policy(RELAY_B).await?;
                policy.relay_settings.hostname = "beech-relay".to_owned();
                db.set_policy(RELAY_B, policy).await
            })
        })
        .await
        .unwrap();
    let manage = read("/manage").await;
    assert!(manage.find(&RELAY_B.to_string()).unwrap() < manage.find(&RELAY_A.to_string()).unwrap());
    assert!(manage.contains(&format!(r#"beech-relay · <span class="device-id">{RELAY_B}</span>"#)));
    let blocked = post(&delete, &[("csrf", &csrf)], StatusCode::CONFLICT).await;
    assert!(
        String::from_utf8(body(blocked).await)
            .unwrap()
            .contains("Move the assigned relays before deleting this site.")
    );

    let revoke = format!("{relay}/revoke");
    post(
        &revoke,
        &[
            ("csrf", &csrf),
            ("confirm", &RELAY_A.to_string()),
            ("reason", "Fictional replacement"),
        ],
        StatusCode::SEE_OTHER,
    )
    .await;
    store
        .call(|db| {
            Box::pin(async move {
                let (kick, _) = db
                    .kicks()
                    .await?
                    .into_iter()
                    .find(|(kick, _)| kick.relay == RELAY_A)
                    .unwrap();
                db.kicked(kick)
            })
        })
        .await
        .unwrap();
    enrolled(&store, &api, &broker, RELAY_A, 42).await;
    assert!(
        read(&relay)
            .await
            .contains(&format!("value=\"{id}\" selected>Willow Gallery"))
    );
    post(&assign, &[("csrf", &csrf), ("site_id", "")], StatusCode::SEE_OTHER).await;
    assert!(read(&relay).await.contains("value=\"\" selected>No site"));
    post(&delete, &[("csrf", &csrf)], StatusCode::SEE_OTHER).await;
    assert!(!read("/fleet").await.contains(">Willow Gallery</h2>"));
    drop((api, gui, store));
    owner.await.unwrap();

    let path = temp.path().join("politburo.db");
    let db = turso::Builder::new_local(path.to_str().unwrap()).build().await.unwrap();
    let conn = db.connect().unwrap();
    let mut audit = conn
        .query(
            "SELECT actor, action, resource FROM audit
         WHERE action LIKE 'site-%' OR action LIKE 'relay-site-%' ORDER BY id",
            (),
        )
        .await
        .unwrap();
    let resource = format!("site/{id}");
    let member = format!("relay/{RELAY_A}/site/{id}");
    for (action, resource) in [
        ("site-created", resource.clone()),
        ("site-created", format!("site/{}", sites[0].id)),
        ("relay-site-assigned", member.clone()),
        ("site-renamed", resource.clone()),
        ("relay-site-unassigned", member),
        ("site-deleted", resource),
    ] {
        let row = audit.next().await.unwrap().unwrap();
        assert_eq!(row.get::<String>(0).unwrap(), "despot");
        assert_eq!(row.get::<String>(1).unwrap(), action);
        assert_eq!(row.get::<String>(2).unwrap(), resource);
    }
    assert!(audit.next().await.unwrap().is_none());
}

#[tokio::test]
async fn fleet_reports_presence_and_ages_status_using_the_configured_heartbeat() {
    let temp = tempdir().unwrap();
    let (store, _) = Storage::open(temp.path(), false).await.unwrap();
    let broker = broker_access();
    let api = Api::new(store.clone(), broker.clone()).router();
    enrolled(&store, &api, &broker, RELAY_A, 26).await;
    let gui = operator(&store);
    let (cookie, _) = session(&gui).await;
    let headers = [("cookie", cookie.as_str())];
    let page = async || {
        let response = request(&gui, "GET", "/fleet", &headers, "").await;
        assert_eq!(response.status(), StatusCode::OK);
        String::from_utf8(body(response).await).unwrap()
    };
    let unknown = page().await;
    assert!(unknown.contains("Unknown") && !unknown.contains(">Missing</small>"));
    assert!(unknown.contains("Pending content <strong>0</strong> · Pending settings <strong>1</strong>"));
    let (config, _) = application_policy(&store, 1).await;
    let content = super::create(&store, "Moon Gallery hours", "Fictional hours").await;
    let revision = super::assign(&store, RELAY_A, content.id).await.revision;
    publication(&store, "set").await;
    assert!(
        page()
            .await
            .contains("Pending content <strong>1</strong> · Pending settings <strong>1</strong>")
    );
    assert!(
        mqtt::ingest(&store, &super::accepted_report(RELAY_A, revision))
            .await
            .unwrap()
    );
    let config_report = ConfigReported {
        v: 1,
        relay: RELAY_A,
        observed_ms: Some(5),
        settings: managed::Accepted {
            revision: Some(config.revision),
            refused: None,
        },
        displays: managed::Accepted::default(),
        wifi: managed::WifiSource::Central,
        ssid: None,
    };
    assert!(
        mqtt::ingest(
            &store,
            &message("config/reported", managed::encode(&config_report).unwrap(), false)
        )
        .await
        .unwrap()
    );
    assert!(
        page()
            .await
            .contains("Pending content <strong>0</strong> · Pending settings <strong>0</strong>")
    );
    let new_content = super::create(&store, "Moon Gallery notice", "Fictional notice").await;
    super::assign(&store, RELAY_A, new_content.id).await;
    let mut status: RelayStatus = managed::decode(
        br#"{"v":1,"relay":"001122334455","mode":"managed",
          "model":"Wio-LR2021","firmware":"1.3.2","build":"fixture-build","uptime_s":500,
          "address":"192.0.2.10","displays":0}"#,
    )
    .unwrap();
    assert!(
        mqtt::ingest(&store, &message("status", managed::encode(&status).unwrap(), true))
            .await
            .unwrap()
    );
    assert!(!page().await.contains(">Missing</small>"));
    let link = r#"href="http://192.0.2.10/""#;
    for path in [
        "/fleet".to_owned(),
        "/manage".to_owned(),
        format!("/manage/relays/{RELAY_A}"),
    ] {
        let response = request(&gui, "GET", &path, &headers, "").await;
        assert!(
            String::from_utf8(body(response).await).unwrap().contains(link),
            "{path}"
        );
    }
    // The relay list shows what the relay runs now, not what it reported at enrollment.
    let response = request(&gui, "GET", "/manage", &headers, "").await;
    let list = String::from_utf8(body(response).await).unwrap();
    assert!(list.contains("1.3.2 · build fixture-build") && !list.contains("at enrollment"));
    status.observed_ms = Some(crate::storage::now_ms().unwrap() as u64 - 200_000);
    assert!(
        mqtt::ingest(&store, &message("status", managed::encode(&status).unwrap(), true))
            .await
            .unwrap()
    );
    assert!(
        mqtt::ingest(&store, &message("availability", b"online".into(), true))
            .await
            .unwrap()
    );
    let old = page().await;
    for text in [
        "managed",
        "fixture-build",
        "Prior evidence · time unknown",
        ">Missing</small>",
        "0 paired on the relay",
        "<strong>0 of 0</strong> up to date",
        &format!("Version {} · build {}", crate::pages::version(), crate::pages::build()),
    ] {
        assert!(old.contains(text), "{text}");
    }

    store
        .call(|db| {
            Box::pin(async move {
                let mut policy = db.relay_policy(RELAY_A).await?;
                policy.relay_settings.heartbeat_s = 120;
                db.set_policy(RELAY_A, policy).await
            })
        })
        .await
        .unwrap();
    assert!(
        mqtt::ingest(&store, &message("availability", b"online".into(), false))
            .await
            .unwrap()
    );
    let current = page().await;
    assert!(current.contains("Since <time") && !current.contains(">Missing</small>"));
    assert!(current.contains("Pending content <strong>1</strong> · Pending settings <strong>1</strong>"));
    assert!(current.contains("New revision awaiting publication"));
}

#[tokio::test]
async fn display_deadline_follows_confirmed_policy_until_adoption_and_retirement() {
    use hopaganda_proto::settings::{Field, PowerMode, fingerprint};
    use managed::{DisplaySettingsState, Fingerprint, PowerSource};

    let temp = tempdir().unwrap();
    let (store, _) = Storage::open(temp.path(), false).await.unwrap();
    let broker = broker_access();
    let api = Api::new(store.clone(), broker.clone()).router();
    let credentials = enrolled(&store, &api, &broker, RELAY_A, 33).await;
    application_policy(&store, 1).await;
    store
        .call(|db| Box::pin(db.decide_pairing(RELAY_A, DISPLAY, None, true, "workshop".into())))
        .await
        .unwrap();
    publication(&store, "displays").await;

    let set = async |usb, battery, jitter, mode| {
        store
            .call(move |db| {
                Box::pin(async move {
                    let mut policy = db.relay_policy(RELAY_A).await?;
                    policy.display_defaults.checkin_usb_s = Some(usb);
                    policy.display_defaults.checkin_battery_s = Some(battery);
                    policy.display_defaults.checkin_jitter_s = Some(jitter);
                    policy.display_defaults.power_mode = Some(mode);
                    db.set_policy(RELAY_A, policy).await
                })
            })
            .await
            .unwrap();
        let config: RelayConfig = managed::decode(&publication(&store, "config").await).unwrap();
        Fingerprint(fingerprint(
            &config.display_record("workshop").encode_completed().unwrap(),
        ))
    };
    let old = set(30, 200, 9, PowerMode::Auto).await;
    let mut report: DisplayStatus = managed::decode(
        br#"{"v":1,"relay":"001122334455","display":"021122334455",
      "model":"E1002","firmware":"1.0.0","content":{},"settings":{}}"#,
    )
    .unwrap();
    let status_path = format!("display/{DISPLAY}/status");
    let send = async |report: &DisplayStatus, retained| {
        mqtt::ingest(
            &store,
            &message(&status_path, managed::encode(report).unwrap(), retained),
        )
        .await
        .unwrap()
    };
    let gui = operator(&store);
    let (cookie, csrf) = session(&gui).await;
    let headers = [
        ("cookie", cookie.as_str()),
        ("content-type", "application/x-www-form-urlencoded"),
    ];
    let relay_path = format!("/manage/relays/{RELAY_A}");
    let read = async |path: &str| {
        let response = request(&gui, "GET", path, &headers[..1], "").await;
        assert_eq!(response.status(), StatusCode::OK);
        String::from_utf8(body(response).await).unwrap()
    };

    report.observed_ms = Some(1000);
    report.power = Some(PowerSource::Charging);
    report.settings = DisplaySettingsState {
        offered: Some(old),
        held: Some(old),
        local: Field::CheckinUsbS.bit(),
        managed: true,
    };
    assert!(send(&report, false).await);
    let unknown = read(&relay_path).await;
    assert!(
        unknown
            .split_once("<dt>Check-in deadline</dt><dd>")
            .unwrap()
            .1
            .trim_start()
            .starts_with("Unknown")
    );
    report.observed_ms = Some(2000);
    report.settings.local = 0;
    assert!(send(&report, false).await);
    let fleet = read("/fleet").await;
    assert!(fleet.contains("data-utc-ms=\"41000\""));
    assert!(fleet.contains("Missing signs <strong>1</strong>"));
    report.observed_ms = Some(3000);
    report.power = Some(PowerSource::Battery);
    assert!(send(&report, false).await);
    assert!(read(&relay_path).await.contains("data-utc-ms=\"212000\""));

    let new = set(15, 60, 2, PowerMode::Usb).await;
    report.observed_ms = Some(4000);
    report.settings.offered = Some(new);
    report.settings.local = Field::PowerMode.bit();
    assert!(send(&report, false).await);
    assert!(read(&relay_path).await.contains("data-utc-ms=\"213000\""));
    report.settings.held = Some(new);
    report.settings.local = 0;
    report.observed_ms = Some(3500);
    assert!(!send(&report, true).await);
    assert!(read(&relay_path).await.contains("data-utc-ms=\"213000\""));
    report.observed_ms = Some(5000);
    assert!(send(&report, false).await);
    assert!(!send(&report, true).await);
    assert!(read(&relay_path).await.contains("data-utc-ms=\"22000\""));

    let retirement = format!("{relay_path}/displays/{DISPLAY}/retire");
    let form = format!("csrf={csrf}");
    assert_eq!(
        request(&gui, "POST", &retirement, &headers, form.clone())
            .await
            .status(),
        StatusCode::SEE_OTHER
    );
    let list: RelayDisplays = managed::decode(&publication(&store, "displays").await).unwrap();
    assert!(list.displays.is_empty());
    assert_eq!(
        request(&gui, "POST", &retirement, &headers, form).await.status(),
        StatusCode::SEE_OTHER
    );
    assert!(super::next(&store).await.is_none());
    let pending = PairingRequest {
        display: DISPLAY,
        bond: None,
        model: "E1002".into(),
        firmware: "1.0.0".into(),
        build: None,
        name: "workshop".into(),
        request: None,
    };
    let response: PairingReply =
        value(device_json(&api, "displays/pending", Some(&credentials.device_token), &pending).await).await;
    assert_eq!(response.state, Decision::Rejected);
    let fleet = read("/fleet").await;
    assert!(!fleet.contains("data-utc-ms=\"22000\""));
    assert!(fleet.contains("Missing signs <strong>0</strong>"));
    let detail = read(&relay_path).await;
    assert!(detail.contains(">Retired</h3>") && detail.contains(&status_path));
    assert!(!detail.contains(">Missing</span>"));
}

#[tokio::test]
async fn display_status_preserves_application_and_checks_identity_and_revision() {
    let temp = tempdir().unwrap();
    let (store, _) = Storage::open(temp.path(), false).await.unwrap();
    let broker = broker_access();
    let api = Api::new(store.clone(), broker.clone()).router();
    enrolled(&store, &api, &broker, RELAY_A, 27).await;
    let (image, package) = store
        .call(|db| {
            Box::pin(async move {
                let image = db.store_firmware(relay_file()).await?;
                let package = db.store_firmware(display_file("1.2.3")).await?;
                let mut policy = db.relay_policy(RELAY_A).await?;
                policy.relay_settings.relay_firmware = Some(crate::files::package(&image.digest, image.size)?);
                policy.relay_settings.display_firmware = Some(crate::files::package(&package.digest, package.size)?);
                db.set_policy(RELAY_A, policy).await?;
                Ok((image, package))
            })
        })
        .await
        .unwrap();
    store
        .call(|db| Box::pin(db.decide_pairing(RELAY_A, DISPLAY, None, true, "workshop".into())))
        .await
        .unwrap();
    let content = super::create(&store, "Display status", "First fictional frame").await;
    let old = super::assign(&store, RELAY_A, content.id).await.revision as u64;
    let other = super::assign(&store, RELAY_B, content.id).await.revision as u64;
    let content = super::create(&store, "Current content", "Second fictional frame").await;
    let current = super::assign(&store, RELAY_A, content.id).await.revision as u64;

    let mut relay: RelayStatus = managed::decode(
        br#"{"v":1,"relay":"001122334455","observed_ms":60,"mode":"managed",
          "model":"Wio-LR2021","firmware":"1.3.2","uptime_s":50,"displays":1}"#,
    )
    .unwrap();
    relay.content_revision = Some(current);
    relay.relay_firmware = Some(managed::PackageStatus {
        sha256: crate::files::fingerprint(&image.digest).unwrap(),
        state: managed::PackageState::RolledBack,
    });
    relay.display_firmware = Some(managed::PackageStatus {
        sha256: managed::Fingerprint([21; 32]),
        state: managed::PackageState::Invalid,
    });
    assert!(
        mqtt::ingest(&store, &message("status", managed::encode(&relay).unwrap(), true))
            .await
            .unwrap()
    );

    let fingerprint = managed::Fingerprint([11; 32]);
    let mut status = DisplayStatus {
        v: 1,
        relay: RELAY_A,
        display: DISPLAY,
        observed_ms: Some(50),
        model: "E1002".into(),
        firmware: "1.2.3".into(),
        build: Some("07070707".into()),
        power: Some(managed::PowerSource::Charging),
        battery_mv: Some(3710),
        battery_since_ms: None,
        full_ms: None,
        rssi_dbm: Some(-63),
        settings: managed::DisplaySettingsState {
            offered: Some(fingerprint),
            held: Some(fingerprint),
            local: 0,
            managed: true,
        },
        content: managed::DisplayContent {
            stored: Some(old),
            applied: Some(old),
            error: None,
        },
    };
    let path = format!("display/{DISPLAY}/status");
    let first = message(&path, managed::encode(&status).unwrap(), true);
    assert!(mqtt::ingest(&store, &first).await.unwrap());
    assert!(!mqtt::ingest(&store, &first).await.unwrap());

    status.observed_ms = Some(61_000);
    status.content.stored = Some(current);
    status.content.applied = None;
    assert!(
        mqtt::ingest(&store, &message(&path, managed::encode(&status).unwrap(), false))
            .await
            .unwrap()
    );
    status.observed_ms = Some(99_000);
    for (relay, display, revision) in [
        (RELAY_B, DISPLAY, current),
        (RELAY_A, SECOND, current),
        (RELAY_A, DISPLAY, other),
        (RELAY_A, DISPLAY, current + 1),
    ] {
        status.relay = relay;
        status.display = display;
        status.content.stored = Some(revision);
        assert!(
            !mqtt::ingest(&store, &message(&path, managed::encode(&status).unwrap(), false))
                .await
                .unwrap()
        );
    }

    let gui = operator(&store);
    let (cookie, _) = session(&gui).await;
    for path in ["/fleet".into(), format!("/manage/relays/{RELAY_A}")] {
        let response = request(&gui, "GET", &path, &[("cookie", &cookie)], "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let html = String::from_utf8(body(response).await).unwrap();
        for expected in [
            "Rolled back</span>".into(),
            "Invalid</span>".into(),
            "Matches current assignment".into(),
            "Different file from current assignment".into(),
            image.digest.clone(),
            package.digest.clone(),
            "<dt>Running firmware</dt><dd>\n          1.2.3 · build 07070707".into(),
            "<dt>Assigned package</dt><dd>1.2.3\n".into(),
            "Assign another file".into(),
            "<time datetime=\"1970-01-01T00:01:01Z\" data-utc-ms=\"61000\">1970-01-01 00:01:01 UTC</time>".into(),
            "3710 mV".into(),
            "<dd>Charging\n".into(),
            "-63 dBm".into(),
            "Adopted".into(),
            format!("<dt>Stored current content</dt><dd>Yes\n           · {current}"),
            "<dt>Applied current content</dt><dd>No</dd>".into(),
            format!("<dt>Last confirmed application</dt><dd>{old}</dd>"),
        ] {
            assert!(html.contains(&expected), "{path}: missing {expected}");
        }
        let check_in = html
            .split_once("<dt>Last check-in</dt>")
            .unwrap()
            .1
            .split("</dd>")
            .next()
            .unwrap();
        assert!(check_in.contains(" days ago"));
        assert!(!check_in.contains("UTC ms"));
        assert!(!html.contains("1970-01-01T00:01:39Z"));
    }

    // A relay with the old flash layout needs a visit, not another file.
    relay.observed_ms = Some(70);
    relay.relay_firmware = None;
    relay.display_firmware = Some(managed::PackageStatus {
        sha256: crate::files::fingerprint(&package.digest).unwrap(),
        state: managed::PackageState::NoRoom,
    });
    assert!(
        mqtt::ingest(&store, &message("status", managed::encode(&relay).unwrap(), true))
            .await
            .unwrap()
    );
    let path = format!("/manage/relays/{RELAY_A}");
    let response = request(&gui, "GET", &path, &[("cookie", &cookie)], "").await;
    let html = String::from_utf8(body(response).await).unwrap();
    assert!(html.contains("Needs flashing over USB</span>"));
    assert!(!html.contains("Assign another file"));
}

#[tokio::test]
async fn managed_reports_keep_observed_times_and_check_scope() {
    let temp = tempdir().unwrap();
    let (store, _) = Storage::open(temp.path(), false).await.unwrap();
    let broker = broker_access();
    let api = Api::new(store.clone(), broker.clone()).router();
    enrolled(&store, &api, &broker, RELAY_A, 16).await;
    let (config, _) = application_policy(&store, 1).await;
    store
        .call(|db| Box::pin(db.decide_pairing(RELAY_A, DISPLAY, None, true, "workshop".into())))
        .await
        .unwrap();
    let displays: RelayDisplays = managed::decode(&publication(&store, "displays").await).unwrap();
    let object = super::create(&store, "Bench sign", "Welcome to the workshop").await;
    let assignment = super::assign(&store, RELAY_A, object.id).await;
    publication(&store, "set").await;
    assert!(
        mqtt::ingest(&store, &super::accepted_report(RELAY_A, assignment.revision))
            .await
            .unwrap()
    );
    assert_eq!(
        store.call(|db| Box::pin(db.received(RELAY_A))).await.unwrap(),
        (Some(assignment.revision), None)
    );
    let report = ConfigReported {
        v: 1,
        relay: RELAY_A,
        observed_ms: Some(50),
        settings: managed::Accepted {
            revision: Some(config.revision),
            refused: None,
        },
        displays: managed::Accepted {
            revision: Some(displays.revision),
            refused: None,
        },
        wifi: managed::WifiSource::Central,
        ssid: Some("Fictional-Wi-Fi".into()),
    };
    let first = message("config/reported", managed::encode(&report).unwrap(), true);
    assert!(mqtt::ingest(&store, &first).await.unwrap());
    assert!(!mqtt::ingest(&store, &first).await.unwrap());

    let mut status: RelayStatus = managed::decode(
        br#"{"v":1,"relay":"001122334455","observed_ms":60,"mode":"managed",
        "model":"Wio-LR2021","firmware":"1.3.0","uptime_s":50,"displays":1}"#,
    )
    .unwrap();
    status.content_revision = Some(assignment.revision as u64);
    assert!(
        mqtt::ingest(&store, &message("status", managed::encode(&status).unwrap(), false))
            .await
            .unwrap()
    );
    let display = DisplayStatus {
        v: 1,
        relay: RELAY_A,
        display: DISPLAY,
        observed_ms: Some(61),
        model: "E1002".into(),
        firmware: "1.2.0".into(),
        build: None,
        power: None,
        battery_mv: None,
        battery_since_ms: None,
        full_ms: None,
        rssi_dbm: None,
        settings: Default::default(),
        content: Default::default(),
    };
    assert!(
        !mqtt::ingest(
            &store,
            &message(
                &format!("display/{SECOND}/status"),
                managed::encode(&display).unwrap(),
                false
            )
        )
        .await
        .unwrap()
    );
    assert!(
        mqtt::ingest(
            &store,
            &message(
                &format!("display/{DISPLAY}/status"),
                managed::encode(&display).unwrap(),
                false
            )
        )
        .await
        .unwrap()
    );

    assert!(
        mqtt::ingest(
            &store,
            &message("availability", Availability::Online.as_bytes().into(), true)
        )
        .await
        .unwrap()
    );
    let rows = store.call(|db| Box::pin(db.observed_rows(RELAY_A))).await.unwrap();
    assert_eq!(rows[0]["topic"], "availability");
    assert!(rows[0]["observed_ms"].is_null());
    assert_eq!(rows[1]["observed_ms"], 50);
    assert!(
        mqtt::ingest(
            &store,
            &message("availability", Availability::Offline.as_bytes().into(), false)
        )
        .await
        .unwrap()
    );
    assert!(
        !mqtt::ingest(&store, &message("availability", b" online".into(), false))
            .await
            .unwrap()
    );
    let rows = store.call(|db| Box::pin(db.observed_rows(RELAY_A))).await.unwrap();
    assert!(rows[0]["observed_ms"].is_number() && rows[0]["prior"] == false);

    store
        .call(|db| {
            Box::pin(async move {
                let mut policy = db.relay_policy(RELAY_A).await?;
                policy.relay_settings.hostname = "changed-workshop".into();
                db.set_policy(RELAY_A, policy).await
            })
        })
        .await
        .unwrap();
    let refused: RelayConfig = managed::decode(&publication(&store, "config").await).unwrap();
    let mut report = report;
    report.observed_ms = Some(62);
    report.settings.refused = Some(managed::Refused {
        revision: refused.revision,
        reason: managed::Refusal::Storage,
    });
    assert!(
        mqtt::ingest(
            &store,
            &message("config/reported", managed::encode(&report).unwrap(), false)
        )
        .await
        .unwrap()
    );

    let gui = operator(&store);
    let (cookie, _) = session(&gui).await;
    let page = request(
        &gui,
        "GET",
        &format!("/manage/relays/{RELAY_A}"),
        &[("cookie", &cookie)],
        "",
    )
    .await;
    assert_eq!(page.status(), StatusCode::OK);
    let html = String::from_utf8(body(page).await).unwrap();
    for (label, state) in [
        ("Content", "delivered"),
        ("Settings", "pending"),
        ("Displays", "delivered"),
    ] {
        let card = html
            .split_once(&format!("{label} delivery\">"))
            .unwrap()
            .1
            .split("</section>")
            .next()
            .unwrap();
        assert!(card.contains(&format!(">{state}</span>")), "{card}");
        if label == "Settings" {
            assert!(card.contains(&format!("{} · <code>storage</code>", refused.revision)));
        }
        if label == "Content" {
            assert!(card.contains("data-utc-ms=\"60\""));
        }
    }
    assert!(html.contains("transition observed"));
    assert!(html.contains("<h3>Pending</h3>") && html.contains("<h3>Approved</h3>"));

    // Saving unchanged settings sends nothing, unless the relay runs on other Wi-Fi: then it ends that.
    let save = async || {
        store
            .call(|db| {
                Box::pin(async move {
                    let policy = db.relay_policy(RELAY_A).await?;
                    db.set_policy(RELAY_A, policy).await?;
                    let settings = db.delivery(RELAY_A, &[]).await?.streams.swap_remove(1);
                    Ok(settings.desired.max(settings.published))
                })
            })
            .await
            .unwrap()
    };
    let before = save().await;
    assert_eq!(save().await, before);
    for (at, wifi) in [
        (1_000, managed::WifiSource::Override),
        (2_000, managed::WifiSource::Reverted),
    ] {
        let mut strayed = report.clone();
        strayed.wifi = wifi;
        strayed.observed_ms = Some(at);
        let strayed = message("config/reported", managed::encode(&strayed).unwrap(), false);
        assert!(mqtt::ingest(&store, &strayed).await.unwrap());
        let sent = save().await;
        assert!(save().await > sent && sent > before);
    }
}

#[tokio::test]
async fn managed_outbox_retains_exact_bytes_after_late_ack_and_rebuild() {
    let temp = tempdir().unwrap();
    let (store, _) = Storage::open(temp.path(), false).await.unwrap();
    let broker = broker_access();
    let api = Api::new(store.clone(), broker.clone()).router();
    enrolled(&store, &api, &broker, RELAY_A, 17).await;
    application_policy(&store, 1).await;

    let update = |name| {
        store.call(move |db| {
            Box::pin(async move {
                let mut policy = db.relay_policy(RELAY_A).await?;
                policy.relay_settings.hostname = String::from(name);
                db.set_policy(RELAY_A, policy).await
            })
        })
    };
    update("workshop-first").await.unwrap();
    let older = super::next(&store).await.unwrap();
    update("workshop-current").await.unwrap();
    store
        .call(move |db| Box::pin(db.ack_stream(older.relay, older.stream, older.generation)))
        .await
        .unwrap();
    let latest = super::next(&store).await.unwrap();
    let config: RelayConfig = managed::decode(&latest.payload).unwrap();
    assert_eq!(config.relay_settings.hostname, "workshop-current");
    assert_eq!(config.revision, latest.generation as u64);
    assert!(config.issued_ms > 0 && config.issued_ms <= config.revision);

    let generation = latest.generation;
    store
        .call(move |db| Box::pin(db.ack_stream(RELAY_A.to_string(), "config".into(), generation)))
        .await
        .unwrap();
    assert!(super::next(&store).await.is_none());
    store.call(|db| Box::pin(db.rebuild())).await.unwrap();
    let rebuilt = loop {
        let queued = super::next(&store).await.unwrap();
        if queued.stream == "config" {
            break queued;
        }
        store
            .call(move |db| Box::pin(db.ack_stream(queued.relay, queued.stream, queued.generation)))
            .await
            .unwrap();
    };
    assert_eq!(rebuilt, latest);
}

#[tokio::test]
async fn despot_pairs_a_display_by_code_and_its_submission_is_approved_once() {
    use crate::commands::Commands;
    use hopaganda_proto::managed::{
        ApprovedDisplay, Command, CommandReport, CommandState, FEATURE_REMOTE_PAIRING, Mode, PairingCode, RelayCommand,
    };
    const THIRD: DeviceId = DeviceId([0x02, 0x11, 0x22, 0x33, 0x44, 0x57]);
    let temp = tempdir().unwrap();
    let (store, _) = Storage::open(temp.path(), false).await.unwrap();
    let broker = broker_access();
    let api = Api::new(store.clone(), broker.clone()).router();
    let auth = enrolled(&store, &api, &broker, RELAY_A, 11).await;
    application_policy(&store, 1).await;
    let commands = Commands::default();
    let gui = http::operator_with(store.clone(), Auth::new(PHC.clone()).unwrap(), None, commands.clone()).unwrap();
    let (cookie, csrf) = session(&gui).await;
    let headers = [
        ("cookie", cookie.as_str()),
        ("content-type", "application/x-www-form-urlencoded"),
    ];
    let relay_page = format!("/manage/relays/{RELAY_A}");
    let page =
        async || String::from_utf8(body(request(&gui, "GET", &relay_page, &headers[..1], "").await).await).unwrap();
    let pairing_path = format!("/manage/relays/{RELAY_A}/pairing");
    let pair = async |code: &str, name: &str| {
        let form = form_body(&[("csrf", csrf.as_str()), ("code", code), ("name", name)]);
        request(&gui, "POST", &pairing_path, &headers, form).await
    };
    let sent = |commands: &Commands| -> RelayCommand {
        let command = commands.take(0).unwrap();
        assert_eq!(command.relay, RELAY_A);
        managed::decode(&command.payload).unwrap()
    };
    let report = |request, state, display| {
        let report = CommandReport {
            v: managed::VERSION,
            relay: RELAY_A,
            request,
            observed_ms: None,
            state,
            reason: None,
            failures: 0,
            display,
        };
        message("command/reported", managed::encode(&report).unwrap(), false)
    };
    let submit = async |display, request: Option<u64>, name: &str| {
        let pairing = PairingRequest {
            display,
            bond: None,
            model: "E1002".into(),
            firmware: "1.3.0".into(),
            build: None,
            name: name.into(),
            request,
        };
        value::<PairingReply>(device_json(&api, "displays/pending", Some(&auth.device_token), &pairing).await)
            .await
            .state
    };

    // The form needs firmware that says it can, a relay online and a broker session.
    assert!(
        page()
            .await
            .contains("This relay&#39;s firmware cannot pair from Politburo")
    );
    let status = RelayStatus {
        v: managed::VERSION,
        relay: RELAY_A,
        observed_ms: None,
        mode: Mode::Managed,
        model: "Wio-LR2021".into(),
        firmware: "1.5.0".into(),
        build: None,
        uptime_s: 60,
        rssi_dbm: None,
        address: None,
        content_revision: None,
        displays: 0,
        display_firmware: None,
        relay_firmware: None,
        heap_free: None,
        heap_min: None,
        psram_free: None,
        features: vec![FEATURE_REMOTE_PAIRING.into()],
        link: None,
    };
    assert!(
        mqtt::ingest(&store, &message("status", managed::encode(&status).unwrap(), true))
            .await
            .unwrap()
    );
    assert!(page().await.contains("The relay is offline."));
    assert!(
        mqtt::ingest(&store, &message("availability", b"online".into(), false))
            .await
            .unwrap()
    );
    assert!(page().await.contains("Politburo is not connected to the MQTT broker."));
    assert_eq!(
        pair("482915", "entrance").await.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    commands.set_connected(true);
    assert!(page().await.contains(&format!(r#"action="{pairing_path}""#)));

    for (code, name) in [("48291", "entrance"), ("4829x5", "entrance"), ("482915", "bad name!")] {
        let refused = pair(code, name).await;
        assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(
            String::from_utf8(body(refused).await)
                .unwrap()
                .contains(r#"id="pair-error""#)
        );
    }
    assert!(commands.take(0).is_none());

    // The code goes into one command with a minute to live; a second window waits for the first.
    assert_eq!(pair(" 482915 ", "entrance").await.status(), StatusCode::SEE_OTHER);
    let command = sent(&commands);
    assert_eq!(
        (command.op, command.expires_ms - command.issued_ms),
        (
            Command::Pair {
                code: PairingCode::new("482915").unwrap()
            },
            60_000
        )
    );
    let first = command.request;
    let busy = pair("123456", "other").await;
    assert_eq!(busy.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(String::from_utf8(body(busy).await).unwrap().contains("already open"));
    let html = page().await;
    assert!(html.contains("Waiting for the relay to open its pairing window") && html.contains("Cancel pairing"));
    assert!(
        mqtt::ingest(&store, &report(first, CommandState::Opened, None))
            .await
            .unwrap()
    );
    assert!(page().await.contains("pairing window is open"));
    let foreign = CommandReport {
        v: managed::VERSION,
        relay: RELAY_B,
        request: first,
        observed_ms: None,
        state: CommandState::Expired,
        reason: None,
        failures: 0,
        display: None,
    };
    assert!(
        !store
            .call(move |db| Box::pin(db.command_report(RELAY_B, foreign)))
            .await
            .unwrap()
    );

    // Only this relay's open request approves, under the despot's name, and only one display.
    assert_eq!(submit(SECOND, Some(first + 100), "lobby").await, Decision::Pending);
    assert_eq!(submit(DISPLAY, Some(first), "cafe").await, Decision::Approved);
    let displays: RelayDisplays = managed::decode(&publication(&store, "displays").await).unwrap();
    assert_eq!(
        displays.displays,
        [ApprovedDisplay {
            display: DISPLAY,
            bond: None,
            name: "entrance".into()
        }]
    );
    assert!(
        page()
            .await
            .contains(&format!("{DISPLAY} paired and approved as entrance."))
    );
    assert_eq!(submit(SECOND, Some(first), "lobby").await, Decision::Pending);
    assert_eq!(submit(DISPLAY, Some(first), "cafe").await, Decision::Approved);
    assert!(
        store
            .call(|db| Box::pin(db.next_publication()))
            .await
            .unwrap()
            .is_none()
    );

    // Cancelling sends a cancel for the same request, which then approves nothing.
    assert_eq!(pair("246810", "kiosk").await.status(), StatusCode::SEE_OTHER);
    let second = sent(&commands).request;
    let cancel = request(
        &gui,
        "POST",
        &format!("{pairing_path}/cancel"),
        &headers,
        form_body(&[("csrf", csrf.as_str())]),
    )
    .await;
    assert_eq!(cancel.status(), StatusCode::SEE_OTHER);
    let cancel = sent(&commands);
    assert_eq!((cancel.request, cancel.op), (second, Command::CancelPair));
    assert!(page().await.contains("Pairing cancelled."));
    assert_eq!(submit(THIRD, Some(second), "kiosk").await, Decision::Pending);

    // A name already approved falls back to the relay's; an enrolled display is approved after the window, too.
    assert_eq!(pair("135790", "entrance").await.status(), StatusCode::SEE_OTHER);
    let third = sent(&commands).request;
    assert!(
        mqtt::ingest(&store, &report(third, CommandState::Enrolled, Some(THIRD)))
            .await
            .unwrap()
    );
    assert!(page().await.contains(&format!("{THIRD} paired. Waiting for the relay")));
    assert_eq!(submit(THIRD, Some(third), "kiosk").await, Decision::Approved);
    let displays: RelayDisplays = managed::decode(&publication(&store, "displays").await).unwrap();
    assert_eq!(displays.displays[1].name, "kiosk");

    // The codes reached the commands only, never the state directory.
    for entry in std::fs::read_dir(temp.path()).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            let bytes = std::fs::read(&path).unwrap();
            for code in ["482915", "246810", "135790"] {
                assert!(
                    !bytes.windows(6).any(|w| w == code.as_bytes()),
                    "{code} in {}",
                    path.display()
                );
            }
        }
    }
}

#[tokio::test]
async fn pages_show_where_relays_connect_from() {
    use tower::ServiceExt;

    let temp = tempdir().unwrap();
    let (store, _) = Storage::open(temp.path(), false).await.unwrap();
    let broker = broker_access();
    let api = Api::new(store.clone(), broker.clone()).router();
    let credentials = enrolled(&store, &api, &broker, RELAY_A, 61).await;
    let callbacks = broker::callbacks(store.clone(), CentralAccount::new("politburo", "central", "fictional"));
    let gui = operator(&store);
    let (cookie, _) = session(&gui).await;
    let page = async |path: &str| {
        String::from_utf8(body(request(&gui, "GET", path, &[("cookie", &cookie)], "").await).await).unwrap()
    };
    // The TLS listener records each connection's source address; a mapped IPv4 address reads as IPv4.
    let revisions = async |from: &str| {
        let auth = bearer(&credentials.device_token);
        let request = axum::http::Request::post("/device/v1/revisions")
            .header("content-type", "application/json")
            .header("authorization", auth)
            .extension(from.parse::<std::net::IpAddr>().unwrap())
            .body(axum::body::Body::from(
                managed::encode(&RevisionCheck::default()).unwrap(),
            ))
            .unwrap();
        assert_eq!(api.clone().oneshot(request).await.unwrap().status(), StatusCode::OK);
    };
    let login = async |from: Option<&str>| {
        let mut fields = vec![
            ("username", credentials.mqtt.username.as_str()),
            ("clientid", credentials.mqtt.client_id.as_str()),
            ("password", credentials.mqtt.password.as_str()),
            ("protocol", "4"),
        ];
        fields.extend(from.map(|from| ("ipaddress", from)));
        assert_eq!(callback(&callbacks, "/mqtt/auth", &fields).await, "allow");
    };
    assert!(!page("/fleet").await.contains("Where the relay connects"));
    login(None).await;
    assert!(!page("/fleet").await.contains("Where the relay connects"));

    revisions("::ffff:203.0.113.7").await;
    login(Some("198.51.100.9:51234")).await;
    let both = "203.0.113.7 (HTTPS) · 198.51.100.9 (MQTT)";
    assert!(page("/fleet").await.contains(&format!("From {both}")));
    assert!(page("/manage").await.contains(&format!("Connects from {both}")));
    assert!(
        page(&format!("/manage/relays/{RELAY_A}"))
            .await
            .contains(&format!("Connects from {both}"))
    );

    revisions("198.51.100.9").await;
    assert!(page("/fleet").await.contains(">From 198.51.100.9</small>"));
}
