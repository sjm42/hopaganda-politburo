use std::{path::Path, process::Command, sync::LazyLock};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
    response::Response,
};
use hopaganda_proto::{DeviceId, Message, Operation, Report, ReportResult, Target, decode, encode, state::Decision};
use rumqttc::{Publish, QoS};
use serde_json::{Value, json};
use storage::{Assignment, Publication};
use tempfile::tempdir;
use tower::ServiceExt;

use crate::{
    auth::{self, Auth},
    content::IfMatch,
    error::Error,
    http, mqtt,
    simulator::Simulator,
    storage::{self, Storage},
};

#[path = "tests/broker.rs"]
mod broker;
#[path = "tests/https.rs"]
mod https;

const RELAY_A: DeviceId = DeviceId([0, 0x11, 0x22, 0x33, 0x44, 0x55]);
const RELAY_B: DeviceId = DeviceId([0, 0x11, 0x22, 0x33, 0x44, 0x56]);
const PASSWORD: &str = "Fictional test despot password";
static PHC: LazyLock<String> = LazyLock::new(|| auth::hash_password(PASSWORD).unwrap());

async fn create(store: &Storage, name: &'static str, text: &'static str) -> storage::Object {
    store
        .call(move |db| Box::pin(db.create(name.into(), Operation::PlainText(text.into()))))
        .await
        .unwrap()
}

async fn assign(store: &Storage, id: DeviceId, object: i64) -> Assignment {
    store.call(move |db| Box::pin(db.add_relay(id))).await.unwrap();
    store.call(move |db| Box::pin(db.assign(id, object))).await.unwrap()
}

async fn next(store: &Storage) -> Option<Publication> {
    store.call(|db| Box::pin(db.next_publication())).await.unwrap()
}

async fn acknowledge(store: &Storage, publish: Publication) {
    store
        .call(move |db| Box::pin(db.acknowledge(publish.relay, publish.generation)))
        .await
        .unwrap();
}

fn accepted_report(relay: DeviceId, revision: i64) -> Publish {
    let report = Message::Report(Report {
        relay,
        target: Target::Relay(relay),
        revision: revision as u64,
        result: ReportResult::Accepted,
    });
    let mut message = Publish::new(
        format!("hopaganda/v1/relay/{relay}/reported"),
        QoS::AtLeastOnce,
        encode(&report).unwrap(),
    );
    message.retain = true;
    message
}

#[tokio::test]
async fn two_relay_write_path() {
    fleet(&[RELAY_A, RELAY_B], 1).await;
}

#[tokio::test]
#[ignore = "explicit Linux fleet simulation with 20 portable relays and 100 BLE display clients"]
async fn fleet_load() {
    let relays: Vec<_> = (1..=20).map(|id| DeviceId([0, 0x11, 0x22, 0x33, 0x44, id])).collect();
    fleet(&relays, 5).await;
}

async fn fleet(relays: &[DeviceId], per_relay: u8) {
    let dir = tempdir().unwrap();
    let (store, _) = Storage::open(dir.path(), false).await.unwrap();
    let object = create(&store, "Visitor display", "Welcome to the fictional workshop").await;
    for &relay in relays {
        assign(&store, relay, object.id).await;
    }
    let mut visits = 0;
    for &id in relays {
        let mut relay = Simulator::new(id, per_relay);
        let first = next(&store).await.unwrap();
        assert_eq!(first.relay, id.to_string());
        assert_eq!(
            decode(&first.payload).unwrap(),
            Message::Content(hopaganda_proto::Content {
                target: Target::Relay(id),
                revision: first.generation as u64,
                issued_at: super::storage::test_issued(&store, first.generation).await,
                operation: object.operation.clone(),
            })
        );
        let topic = mqtt::set_topic(&first.relay);
        let (decision, report) = relay.receive(&topic, &first.payload, true);
        assert_eq!(decision, Decision::Replace);
        let fixture = accepted_report(id, first.generation);
        let legacy = Publish::new(fixture.topic.clone(), QoS::AtLeastOnce, report);
        assert!(matches!(
            decode(&legacy.payload).unwrap(),
            Message::Report(Report { revision: 1, .. })
        ));
        assert!(!mqtt::ingest(&store, &legacy).await.unwrap());
        assert!(mqtt::ingest(&store, &fixture).await.unwrap());
        relay.reboot();
        assert_eq!(relay.receive(&topic, &first.payload, true).0, Decision::Ignore);
        visits += relay.visit_all();
        assert_eq!(relay.visit_all(), usize::from(per_relay));
        acknowledge(&store, first).await;
    }
    assert_eq!(visits, relays.len() * usize::from(per_relay));
    assert!(next(&store).await.is_none());
}

#[tokio::test]
async fn coalescing_survives_restart_and_old_ack() {
    let dir = tempdir().unwrap();
    let (store, owner) = Storage::open(dir.path(), false).await.unwrap();
    let object = create(&store, "Gallery", "First exhibit").await;
    let assignment = assign(&store, RELAY_A, object.id).await;
    let initial = next(&store).await.unwrap();
    assert_eq!(initial.generation, assignment.revision);
    let mut version = object;
    for text in ["Second exhibit", "Final exhibit"] {
        let condition = IfMatch::parse(&version.etag()).unwrap();
        let id = version.id;
        version = store
            .call(move |db| Box::pin(db.replace(id, condition, "Gallery".into(), Operation::PlainText(text.into()))))
            .await
            .unwrap();
    }
    acknowledge(&store, initial).await;
    let latest = next(&store).await.unwrap();
    assert!(latest.generation > assignment.revision);
    drop(store);
    owner.await.unwrap();

    let (store, _) = Storage::open(dir.path(), false).await.unwrap();
    assert_eq!(next(&store).await.as_ref(), Some(&latest));
    let mut stale = accepted_report(RELAY_A, assignment.revision);
    assert!(!mqtt::ingest(&store, &stale).await.unwrap());
    stale.topic = format!("hopaganda/v1/relay/{RELAY_B}/reported");
    assert!(!mqtt::ingest(&store, &stale).await.unwrap());
    let future = accepted_report(RELAY_A, latest.generation + 1);
    assert!(!mqtt::ingest(&store, &future).await.unwrap());
    let proper = accepted_report(RELAY_A, latest.generation);
    assert!(mqtt::ingest(&store, &proper).await.unwrap());
    let evidence = store.call(|db| Box::pin(db.received(RELAY_A))).await.unwrap();
    assert!(!mqtt::ingest(&store, &proper).await.unwrap());
    assert_eq!(store.call(|db| Box::pin(db.received(RELAY_A))).await.unwrap(), evidence);
    acknowledge(&store, next(&store).await.unwrap()).await;
    assert!(next(&store).await.is_none());
    store.call(|db| Box::pin(db.rebuild())).await.unwrap();
    assert_eq!(next(&store).await, Some(latest));
}

#[tokio::test]
async fn snapshot_restore_and_interrupted_transaction() {
    let dir = tempdir().unwrap();
    let (store, owner) = Storage::open(dir.path(), false).await.unwrap();
    assert!(Storage::open(dir.path(), false).await.is_err());
    let object = create(&store, "Gallery", "First exhibit").await;
    let initial = assign(&store, RELAY_A, object.id).await;
    let before = next(&store).await.unwrap();
    let copy = dir.path().join("export.db");
    for overwrite in [false, true] {
        let path = copy.clone();
        let snapshot = store
            .call(move |db| Box::pin(async move { db.snapshot(&path).await }))
            .await;
        assert_eq!(snapshot.is_err(), overwrite, "{snapshot:?}");
    }
    let pending = dir
        .path()
        .read_dir()
        .unwrap()
        .filter_map(std::result::Result::ok)
        .any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".politburo-incomplete-")
        });
    assert!(!pending);
    let newer = assign(&store, RELAY_B, object.id).await;
    assert!(newer.revision > initial.revision);
    drop(store);
    owner.await.unwrap();

    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::interrupted_writer_child"])
        .env("POLITBURO_TEST_INTERRUPTED_DB", dir.path())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(19));
    let (reopened, _) = Storage::open(dir.path(), false).await.unwrap();
    let id = object.id;
    assert_eq!(
        reopened.call(move |db| Box::pin(db.object(id))).await.unwrap().name,
        "Gallery"
    );
    assert_eq!(reopened.call(|db| Box::pin(db.integrity())).await.unwrap(), "ok");

    let restored_dir = tempdir().unwrap();
    std::fs::copy(copy, restored_dir.path().join("politburo.db")).unwrap();
    let (restored, _) = Storage::open(restored_dir.path(), false).await.unwrap();
    assert_eq!(next(&restored).await, Some(before));
    assert_eq!(restored.call(|db| Box::pin(db.integrity())).await.unwrap(), "ok");
    let restored_new = assign(&restored, RELAY_B, object.id).await;
    assert!(restored_new.revision > newer.revision);
}

#[tokio::test]
async fn interrupted_writer_child() {
    let Some(path) = std::env::var_os("POLITBURO_TEST_INTERRUPTED_DB") else {
        return;
    };
    let (store, _) = Storage::open(Path::new(&path), false).await.unwrap();
    store.call(|db| Box::pin(db.interrupt_write())).await.unwrap();
}

#[tokio::test]
async fn failed_fanout_rolls_back_previous_relay_and_edit() {
    let dir = tempdir().unwrap();
    let (store, _) = Storage::open(dir.path(), false).await.unwrap();
    let object = create(&store, "Gallery", "First exhibit").await;
    assign(&store, RELAY_A, object.id).await;
    assign(&store, RELAY_B, object.id).await;
    let old = next(&store).await.unwrap();
    store.call(|db| Box::pin(db.test_clock(i64::MAX - 1))).await.unwrap();
    let condition = IfMatch::parse(&object.etag()).unwrap();
    let id = object.id;
    let failed = store
        .call(move |db| Box::pin(db.replace(id, condition, "Changed".into(), Operation::Blank)))
        .await;
    assert!(matches!(failed, Err(Error::Exhausted)), "{failed:?}");
    assert_eq!(
        store.call(move |db| Box::pin(db.object(id))).await.unwrap().etag(),
        object.etag()
    );
    assert_eq!(next(&store).await, Some(old));
}

async fn request(app: &Router, method: &str, path: &str, headers: &[(&str, &str)], body: impl Into<Body>) -> Response {
    let mut builder = Request::builder().method(method).uri(path);
    for &(key, value) in headers {
        builder = builder.header(key, value);
    }
    app.clone().oneshot(builder.body(body.into()).unwrap()).await.unwrap()
}

async fn body(response: Response) -> Vec<u8> {
    to_bytes(response.into_body(), 2_000_000).await.unwrap().to_vec()
}

fn cookie_pair(response: &Response, name: &str) -> String {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|value| value.starts_with(name))
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

async fn session(app: &Router) -> (String, String) {
    let page = request(app, "GET", "/login", &[], "").await;
    let login_cookie = cookie_pair(&page, auth::LOGIN_COOKIE);
    let login_csrf = login_cookie.split_once('=').unwrap().1;
    let html = String::from_utf8(body(page).await).unwrap();
    assert!(html.contains(login_csrf));
    let form = format!(
        "username=despot&password={}&csrf={login_csrf}",
        PASSWORD.replace(' ', "+")
    );
    let headers = [
        ("content-type", "application/x-www-form-urlencoded"),
        ("cookie", &login_cookie),
    ];
    let login = request(app, "POST", "/login", &headers, form).await;
    assert_eq!(login.status(), StatusCode::SEE_OTHER);
    let cookie = cookie_pair(&login, auth::SESSION_COOKIE);
    let all = login.headers()[header::SET_COOKIE].to_str().unwrap();
    for flag in ["HttpOnly", "Secure", "SameSite=Strict", "Path=/"] {
        assert!(all.contains(flag));
    }
    let info = request(app, "GET", "/api/v1/session", &[("cookie", &cookie)], "").await;
    let info: Value = serde_json::from_slice(&body(info).await).unwrap();
    (cookie, info["csrf_token"].as_str().unwrap().into())
}

#[tokio::test]
async fn operator_api_contract() {
    let dir = tempdir().unwrap();
    let (store, _) = Storage::open(dir.path(), false).await.unwrap();
    let app = http::operator(store.clone(), Auth::new(PHC.clone()).unwrap()).unwrap();
    let (cookie, csrf) = session(&app).await;
    let read = [("cookie", cookie.as_str())];
    let write = [read[0], ("x-csrf-token", &csrf), ("content-type", "application/json")];
    let input = json!({
        "name":"Lobby", "operation":"set", "template_id":1, "template_revision":1, "values":{"text":"Welcome"}
    });
    let path = "/api/v1/content";
    assert_eq!(
        request(&app, "POST", path, &write[1..], input.to_string())
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        request(&app, "POST", path, &read, input.to_string()).await.status(),
        StatusCode::FORBIDDEN
    );
    let malformed = input
        .to_string()
        .replace("\"text\":\"Welcome\"", "\"text\":\"Welcome\",\"text\":\"Duplicate\"");
    assert_eq!(
        request(&app, "POST", path, &write, malformed).await.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let mut oversized = input.clone();
    oversized["values"]["text"] = json!("a".repeat(4096));
    assert_eq!(
        request(&app, "POST", path, &write, oversized.to_string())
            .await
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let supplied_null = json!({"name":"Lobby", "operation":"blank", "template_id":null}).to_string();
    assert_eq!(
        request(&app, "POST", path, &write, supplied_null).await.status(),
        StatusCode::BAD_REQUEST
    );
    let created = request(&app, "POST", path, &write, input.to_string()).await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let object_path = created.headers()[header::LOCATION].to_str().unwrap().to_string();
    let etag = created.headers()[header::ETAG].to_str().unwrap().to_string();
    let original = body(created).await;
    let object = request(&app, "GET", &object_path, &read, "").await;
    assert_eq!(object.headers()[header::ETAG], &etag);
    assert_eq!(body(object).await, original);

    let id = serde_json::from_slice::<Value>(&original).unwrap()["id"]
        .as_i64()
        .unwrap();
    store.call(|db| Box::pin(db.add_relay(RELAY_A))).await.unwrap();
    let assignment_path = format!("/api/v1/relays/{RELAY_A}/default");
    let assignment = json!({ "content_id": id }).to_string();
    let assigned = request(&app, "PUT", &assignment_path, &write, assignment.clone()).await;
    assert_eq!(assigned.status(), StatusCode::OK);
    let published = next(&store).await.unwrap();

    assert_eq!(
        request(&app, "PUT", &object_path, &write, input.to_string())
            .await
            .status(),
        StatusCode::PRECONDITION_REQUIRED
    );
    let weak = format!("W/{etag}");
    let weak = [write[0], write[1], write[2], ("if-match", &weak)];
    assert_eq!(
        request(&app, "PUT", &object_path, &weak, input.to_string())
            .await
            .status(),
        StatusCode::PRECONDITION_FAILED
    );
    let strong = [write[0], write[1], write[2], ("if-match", &etag)];
    let unchanged = request(&app, "PUT", &object_path, &strong, input.to_string()).await;
    assert_eq!(unchanged.headers()[header::ETAG], &etag);
    assert_eq!(body(unchanged).await, original);

    let mut rename = input.clone();
    rename["name"] = json!("Reception");
    let renamed = request(&app, "PUT", &object_path, &strong, rename.to_string()).await;
    assert_ne!(renamed.headers()[header::ETAG], etag);
    assert_eq!(
        request(&app, "PUT", &object_path, &strong, input.to_string())
            .await
            .status(),
        StatusCode::PRECONDITION_FAILED
    );
    assert_eq!(next(&store).await, Some(published));
    assert_eq!(
        request(&app, "PUT", &assignment_path, &write, assignment)
            .await
            .status(),
        StatusCode::OK
    );

    let preview = request(&app, "GET", &format!("{object_path}/preview.png"), &read, "").await;
    assert_eq!(preview.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(preview.headers()["x-hopaganda-preview"], "reference");
    assert!(body(preview).await.starts_with(b"\x89PNG\r\n\x1a\n"));
    let device = http::device();
    assert_eq!(
        request(&device, "GET", "/health", &[], "").await.status(),
        StatusCode::OK
    );
    assert_eq!(
        request(&device, "GET", &object_path, &read, "").await.status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn concurrent_editors_cannot_both_replace_the_same_version() {
    let dir = tempdir().unwrap();
    let (store, _) = Storage::open(dir.path(), false).await.unwrap();
    let object = create(&store, "Gallery", "First exhibit").await;
    let id = object.id;
    let initial = assign(&store, RELAY_A, id).await;
    let condition = |name| {
        let condition = IfMatch::parse(&format!("W/\"foreign\", \"foreign,with,commas\", {}", object.etag())).unwrap();
        store.call(move |db| Box::pin(db.replace(id, condition, name, Operation::Blank)))
    };
    let (a, b) = tokio::join!(condition("Editor A".into()), condition("Editor B".into()));
    let updated = match (a, b) {
        (Ok(saved), Err(Error::Stale)) | (Err(Error::Stale), Ok(saved)) => saved,
        results => panic!("expected one accepted edit and one stale edit: {results:?}"),
    };
    assert_eq!(updated.version, object.version + 1);
    let publication = next(&store).await.unwrap();
    assert!(publication.generation > initial.revision);
    assert_eq!(
        hopaganda_proto::decode_content(&publication.payload, Target::Relay(RELAY_A))
            .unwrap()
            .operation,
        Operation::Blank
    );
}

#[tokio::test]
async fn password_reset_and_login_limit() {
    let dir = tempdir().unwrap();
    let (store, owner) = Storage::open(dir.path(), false).await.unwrap();
    assert!(matches!(
        store.call(|db| Box::pin(db.password())).await,
        Err(Error::NotBootstrapped)
    ));
    store
        .call(|db| Box::pin(db.set_password(PHC.clone(), false)))
        .await
        .unwrap();
    assert!(matches!(
        store.call(|db| Box::pin(db.set_password(PHC.clone(), false))).await,
        Err(Error::AlreadyBootstrapped)
    ));
    let auth = Auth::new(store.call(|db| Box::pin(db.password())).await.unwrap()).unwrap();
    let token = auth.login("despot".into(), PASSWORD.into()).await.unwrap();
    for _ in 0..4 {
        assert!(matches!(
            auth.login("despot".into(), "wrong".into()).await,
            Err(Error::Unauthenticated)
        ));
    }
    assert!(matches!(
        auth.login("despot".into(), PASSWORD.into()).await,
        Err(Error::RateLimit)
    ));

    let replacement = "Replacement fictional test password";
    let hash = auth::hash_password(replacement).unwrap();
    store
        .call(move |db| Box::pin(db.set_password(hash, true)))
        .await
        .unwrap();
    drop(store);
    owner.await.unwrap();
    let (store, _) = Storage::open(dir.path(), false).await.unwrap();
    let new_auth = Auth::new(store.call(|db| Box::pin(db.password())).await.unwrap()).unwrap();
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        header::COOKIE,
        format!("{}={token}", auth::SESSION_COOKIE).parse().unwrap(),
    );
    assert!(auth.session(&headers).is_ok());
    assert!(matches!(new_auth.session(&headers), Err(Error::Unauthenticated)));
    assert!(matches!(
        new_auth.login("despot".into(), PASSWORD.into()).await,
        Err(Error::Unauthenticated)
    ));
    assert!(new_auth.login("despot".into(), replacement.into()).await.is_ok());
}
