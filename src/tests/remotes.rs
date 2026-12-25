//! Relays reached over LoRa through an enrolled one.
use axum::{Router, http::StatusCode, response::Response};
use hopaganda_proto::{
    DeviceId,
    managed::{
        self, Decision, DisplayImport, DisplayStatus, ErrorCode, Import, PairingMark, PairingReply, PairingRequest,
        RelayConfig, RelayDisplays, RelayStatus, RemoteDetails, RemoteEnrollment, RemoteLink, RemoteList, RemoteOffer,
        RemotePairing, RemoteReply, RemoteState,
    },
};
use rumqttc::{Publish, QoS};
use serde_json::json;
use tempfile::{TempDir, tempdir};

use super::{
    RELAY_A, RELAY_B, body,
    managed::{
        broker_access, callback, collected, confirm, decide, device_error, device_json, enrolled, enrollment,
        form_body, mqtt_login, operator, value,
    },
    request, session,
};
use crate::{
    broker::{self, CentralAccount},
    device::Api,
    mqtt,
    storage::{DEFAULT_BACKUP_QUOTA_BYTES, Storage},
};

const DISPLAY: DeviceId = DeviceId([0x02, 0x11, 0x22, 0x33, 0x44, 0x57]);

/// Politburo with relay A enrolled, for relay B behind it.
struct Site {
    store: Storage,
    api: Router,
    callbacks: Router,
    gui: Router,
    cookie: (String, String),
    bridge: managed::Credentials,
    _state: TempDir,
}

fn link(relay: DeviceId, mark: u8) -> RemoteLink {
    RemoteLink {
        relay,
        pairing: PairingMark([mark; 8]),
    }
}

fn details() -> RemoteDetails {
    RemoteDetails {
        model: "Wio-LR2021".into(),
        firmware: "1.9.0".into(),
        build: Some("0a0b0c0d".into()),
        import: Import {
            hostname: "pier".into(),
            time_zone: "EET-2EEST,M3.5.0/3,M10.5.0/4".into(),
            oled_timeout_s: Some(45),
            ..Import::default()
        },
    }
}

impl Site {
    async fn new() -> Self {
        Self::with_backup_quota(DEFAULT_BACKUP_QUOTA_BYTES).await
    }

    async fn with_backup_quota(quota: i64) -> Self {
        let state = tempdir().unwrap();
        let (store, _) = Storage::open_configured(state.path(), None, quota).await.unwrap();
        let broker = broker_access();
        let api = Api::new(store.clone(), broker.clone()).router();
        let bridge = enrolled(&store, &api, &broker, RELAY_A, 71).await;
        let callbacks = broker::callbacks(store.clone(), CentralAccount::new("politburo", "central", "fictional"));
        let gui = operator(&store);
        let cookie = session(&gui).await;
        Self {
            store,
            api,
            callbacks,
            gui,
            cookie,
            bridge,
            _state: state,
        }
    }

    async fn post(&self, path: &str, body: &(impl managed::Validate + serde::Serialize)) -> Response {
        device_json(&self.api, path, Some(&self.bridge.device_token), body).await
    }

    async fn list(&self, remotes: &[RemoteLink]) -> Vec<RemoteState> {
        let list = RemoteList {
            remotes: remotes.to_vec(),
        };
        states(self.post("remotes", &list).await).await
    }

    async fn enroll(&self, link: RemoteLink) -> Response {
        let details = details();
        self.post("remotes/enroll", &RemoteEnrollment { link, details }).await
    }

    async fn submit(&self, relay: DeviceId) -> Response {
        let pairing = PairingRequest {
            display: DISPLAY,
            bond: None,
            model: "E1002".into(),
            firmware: "1.5.2".into(),
            build: None,
            name: "quay".into(),
            request: None,
        };
        self.post("remotes/displays/pending", &RemotePairing { relay, pairing })
            .await
    }

    async fn acl(&self, client: DeviceId, access: &str, topic: String) -> bool {
        let client = client.to_string();
        let form = [
            ("username", &*client),
            ("clientid", &*client),
            ("access", access),
            ("topic", &*format!("hopaganda/v1/relay/{topic}")),
        ];
        callback(&self.callbacks, "/mqtt/acl", &form).await == "allow"
    }

    async fn page(&self, path: &str) -> String {
        let response = request(&self.gui, "GET", path, &[("cookie", &self.cookie.0)], "").await;
        assert_eq!(response.status(), StatusCode::OK);
        String::from_utf8(body(response).await).unwrap()
    }

    async fn submit_form(&self, path: &str, form: &[(&str, &str)]) -> Response {
        let form = [&[("csrf", self.cookie.1.as_str())], form].concat();
        let headers = [
            ("cookie", self.cookie.0.as_str()),
            ("content-type", "application/x-www-form-urlencoded"),
            ("accept", "application/json"),
        ];
        request(&self.gui, "POST", path, &headers, form_body(&form)).await
    }

    async fn report(&self, relay: DeviceId, topic: &str, payload: Vec<u8>, retained: bool) -> bool {
        let topic = format!("hopaganda/v1/relay/{relay}/{topic}");
        let mut message = Publish::new(topic, QoS::AtLeastOnce, payload);
        message.retain = retained;
        mqtt::ingest(&self.store, &message).await.unwrap()
    }

    /// Everything waiting to be published for `relay`, by stream, and acknowledge it.
    async fn published(&self, relay: DeviceId) -> Vec<(String, Vec<u8>)> {
        let mut all = Vec::new();
        while let Some(next) = super::next(&self.store).await {
            if next.relay == relay.to_string() {
                all.push((next.stream.clone(), next.payload.clone()));
            }
            let (relay, stream, generation) = (next.relay, next.stream, next.generation);
            self.store
                .call(move |db| Box::pin(db.ack_stream(relay, stream, generation)))
                .await
                .unwrap();
        }
        all
    }

    async fn revoke(&self, relay: DeviceId) {
        self.store
            .call(move |db| Box::pin(async move { db.revoke(relay, &relay.to_string(), "test".into()).await }))
            .await
            .unwrap();
    }

    async fn kicks(&self) -> Vec<DeviceId> {
        let kicks = self.store.call(|db| Box::pin(db.kicks())).await.unwrap();
        for (kick, _) in kicks.clone() {
            self.store
                .call(move |db| Box::pin(async move { db.kicked(kick) }))
                .await
                .unwrap();
        }
        kicks.into_iter().map(|(_, client)| client).collect()
    }
}

async fn states(response: Response) -> Vec<RemoteState> {
    assert_eq!(response.status(), StatusCode::OK);
    let reply: RemoteReply = value(response).await;
    reply.remotes.into_iter().map(|remote| remote.state).collect()
}

fn stream<T: managed::Validate + serde::de::DeserializeOwned>(all: &[(String, Vec<u8>)], stream: &str) -> T {
    managed::decode(&all.iter().rfind(|(name, _)| name == stream).unwrap().1).unwrap()
}

#[tokio::test]
async fn an_enrolled_bridge_enrolls_its_remote_relay() {
    let site = Site::new().await;
    let content = super::create(&site.store, "Harbour hours", "Fictional hours").await;
    super::assign(&site.store, RELAY_A, content.id).await;
    let pairing = link(RELAY_B, 1);
    assert_eq!(site.list(&[pairing]).await, [RemoteState::Unknown]);
    device_error(site.submit(RELAY_B).await, StatusCode::NOT_FOUND, ErrorCode::NotFound).await;
    let set = |relay: DeviceId| format!("{relay}/set");
    assert!(!site.acl(RELAY_A, "1", set(RELAY_B)).await);

    site.published(RELAY_A).await;
    assert_eq!(states(site.enroll(pairing).await).await, [RemoteState::Enrolled]);
    // Its own settings, without Wi-Fi or firmware, and the bridge's content.
    let all = site.published(RELAY_B).await;
    let config: RelayConfig = stream(&all, "config");
    let settings = &config.relay_settings;
    assert_eq!((settings.hostname.as_str(), settings.oled_timeout_s), ("pier", 45));
    assert!(settings.wifi_local && settings.wifi.is_empty() && settings.relay_firmware.is_none());
    assert_eq!(stream::<RelayDisplays>(&all, "displays").displays, []);
    assert!(all.iter().any(|(stream, _)| stream == "set"));
    // Again is the same, and changes nothing.
    assert_eq!(states(site.enroll(pairing).await).await, [RemoteState::Enrolled]);
    assert_eq!(site.list(&[pairing]).await, [RemoteState::Enrolled]);
    assert!(site.published(RELAY_B).await.is_empty());

    // The bridge has its topics, and only with their usual directions. Nobody signs in as the remote relay.
    for (access, suffix, allowed) in [
        ("1", "set", true),
        ("1", "command", true),
        ("2", "status", true),
        ("2", "availability", true),
        ("2", "config/reported", true),
        ("2", "set", false),
        ("1", "status", false),
    ] {
        assert_eq!(site.acl(RELAY_A, access, format!("{RELAY_B}/{suffix}")).await, allowed);
        assert!(!site.acl(RELAY_B, access, format!("{RELAY_B}/{suffix}")).await);
        assert!(!site.acl(RELAY_B, access, format!("{RELAY_A}/{suffix}")).await);
    }
    assert!(site.acl(RELAY_A, "1", set(RELAY_A)).await);

    // Its displays are decided on as usual.
    let reply: PairingReply = value(site.submit(RELAY_B).await).await;
    assert_eq!(reply.state, Decision::Pending);
    let path = format!("/manage/relays/{RELAY_B}");
    let form = [("name", "quay"), ("decision", "approve")];
    let approved = site.submit_form(&format!("{path}/displays/{DISPLAY}"), &form).await;
    assert_eq!(approved.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        value::<PairingReply>(site.submit(RELAY_B).await).await.state,
        Decision::Approved
    );
    let displays: RelayDisplays = stream(&site.published(RELAY_B).await, "displays");
    assert_eq!(displays.displays[0].display, DISPLAY);

    // A pairing that is gone takes the topics away. When it is back nothing else has changed.
    assert!(site.list(&[]).await.is_empty());
    assert!(!site.acl(RELAY_A, "1", set(RELAY_B)).await);
    device_error(site.submit(RELAY_B).await, StatusCode::NOT_FOUND, ErrorCode::NotFound).await;
    assert_eq!(site.list(&[link(RELAY_B, 2)]).await, [RemoteState::Enrolled]);
    assert!(site.acl(RELAY_A, "1", set(RELAY_B)).await);
    assert!(site.published(RELAY_B).await.is_empty());
    // No relay is its own bridge.
    let own = RemoteList {
        remotes: vec![link(RELAY_A, 1)],
    };
    device_error(
        site.post("remotes", &own).await,
        StatusCode::BAD_REQUEST,
        ErrorCode::Invalid,
    )
    .await;
}

#[tokio::test]
async fn a_revoked_remote_relay_requires_its_own_approved_enrollment() {
    const OTHER_BRIDGE: DeviceId = DeviceId([0x02, 0x11, 0x22, 0x33, 0x44, 0x78]);
    let site = Site::new().await;
    let broker = broker_access();
    let pairing = link(RELAY_B, 1);
    let topic = format!("{RELAY_B}/status");
    assert_eq!(states(site.enroll(pairing).await).await, [RemoteState::Enrolled]);
    assert!(site.acl(RELAY_A, "2", topic.clone()).await);
    site.revoke(RELAY_B).await;
    assert!(!site.acl(RELAY_A, "2", topic.clone()).await);
    let new_pairing = link(RELAY_B, 2);
    assert_eq!(states(site.enroll(new_pairing).await).await, [RemoteState::Removed]);
    assert_eq!(site.kicks().await, [RELAY_A]);
    assert_eq!(site.list(&[pairing]).await, [RemoteState::Removed]);
    assert_eq!(states(site.enroll(pairing).await).await, [RemoteState::Removed]);
    assert_eq!(site.list(&[new_pairing]).await, [RemoteState::Removed]);
    assert_eq!(states(site.enroll(new_pairing).await).await, [RemoteState::Removed]);
    assert!(!site.acl(RELAY_A, "2", topic.clone()).await);

    // Approval of another bridge also leaves the revoked identity out of its chain.
    let mut other = enrollment(OTHER_BRIDGE, 78);
    other.remotes = vec![offer(RELAY_B, Vec::new())];
    site.store
        .call(|db| Box::pin(async move { db.open_enrollment() }))
        .await
        .unwrap();
    assert_eq!(
        device_json(&site.api, "enrollments", None, &other).await.status(),
        StatusCode::ACCEPTED
    );
    decide(&site.store, &other, &broker, true, true).await;
    let other = collected(&site.api, &other.session).await;
    assert_eq!(confirm(&site.api, &other).await.status(), StatusCode::NO_CONTENT);
    let claim = RemoteEnrollment {
        link: new_pairing,
        details: details(),
    };
    let answer = device_json(&site.api, "remotes/enroll", Some(&other.device_token), &claim).await;
    assert_eq!(states(answer).await, [RemoteState::Removed]);
    assert!(!site.acl(OTHER_BRIDGE, "2", topic.clone()).await);

    let own = enrolled(&site.store, &site.api, &broker, RELAY_B, 79).await;
    assert_eq!(mqtt_login(&site.callbacks, &own).await, "allow");
    assert_eq!(site.list(&[new_pairing]).await, [RemoteState::Elsewhere]);
    assert!(!site.acl(RELAY_A, "2", topic).await);
}

#[tokio::test]
async fn bridge_capacity_counts_unlisted_relays_until_the_operator_revokes_one() {
    let site = Site::new().await;
    let remote = |n| link(DeviceId([0x02, 0x11, 0x22, 0x88, 0x44, n]), 1);
    for n in 1..=managed::MAX_REMOTES as u8 {
        assert_eq!(states(site.enroll(remote(n)).await).await, [RemoteState::Enrolled]);
    }
    assert!(site.list(&[]).await.is_empty());
    assert_eq!(states(site.enroll(remote(1)).await).await, [RemoteState::Enrolled]);
    let next = remote(managed::MAX_REMOTES as u8 + 1);
    device_error(
        site.enroll(next).await,
        StatusCode::TOO_MANY_REQUESTS,
        ErrorCode::RateLimited,
    )
    .await;
    assert_eq!(site.list(&[next]).await, [RemoteState::Unknown]);

    let other = enrolled(&site.store, &site.api, &broker_access(), RELAY_B, 76).await;
    let moving = remote(managed::MAX_REMOTES as u8 + 2);
    let claim = RemoteEnrollment {
        link: moving,
        details: details(),
    };
    let enrolled = device_json(&site.api, "remotes/enroll", Some(&other.device_token), &claim).await;
    assert_eq!(states(enrolled).await, [RemoteState::Enrolled]);
    let unlisted = device_json(&site.api, "remotes", Some(&other.device_token), &RemoteList::default()).await;
    assert!(states(unlisted).await.is_empty());
    assert_eq!(site.list(&[moving]).await, [RemoteState::Elsewhere]);
    assert_eq!(states(site.enroll(moving).await).await, [RemoteState::Elsewhere]);

    let relay = remote(1).relay.to_string();
    let path = format!("/manage/relays/{relay}/revoke");
    let form = [("confirm", relay.as_str()), ("reason", "Planned retirement")];
    assert_eq!(site.submit_form(&path, &form).await.status(), StatusCode::SEE_OTHER);
    assert_eq!(states(site.enroll(next).await).await, [RemoteState::Enrolled]);
    assert_eq!(
        site.list(&[remote(1), next]).await,
        [RemoteState::Removed, RemoteState::Enrolled]
    );
}

#[tokio::test]
async fn display_decisions_and_publications_follow_the_current_bond() {
    let site = Site::new().await;
    let pairing = |bond| PairingRequest {
        display: DISPLAY,
        bond: Some(bond),
        model: "E1002".into(),
        firmware: "1.5.2".into(),
        build: None,
        name: "quay".into(),
        request: None,
    };
    let path = format!("/manage/relays/{RELAY_A}/displays/{DISPLAY}");
    let old = pairing(PairingMark([1; 8]));
    let current = pairing(PairingMark([2; 8]));
    let decide = async |bond: &str| {
        site.submit_form(&path, &[("name", "quay"), ("decision", "approve"), ("bond", bond)])
            .await
            .status()
    };
    let reported = async |pairing: &PairingRequest| {
        value::<PairingReply>(site.post("displays/pending", pairing).await)
            .await
            .state
    };
    assert_eq!(reported(&old).await, Decision::Pending);
    assert_eq!(decide(&old.bond.unwrap().to_string()).await, StatusCode::SEE_OTHER);
    let approved: RelayDisplays = stream(&site.published(RELAY_A).await, "displays");
    assert_eq!(approved.displays[0].bond, old.bond);

    assert_eq!(reported(&current).await, Decision::Pending);
    let withdrawn: RelayDisplays = stream(&site.published(RELAY_A).await, "displays");
    assert!(withdrawn.displays.is_empty());
    assert_eq!(decide(&old.bond.unwrap().to_string()).await, StatusCode::CONFLICT);
    assert_eq!(reported(&current).await, Decision::Pending);
    assert_eq!(decide(&current.bond.unwrap().to_string()).await, StatusCode::SEE_OTHER);
    let approved: RelayDisplays = stream(&site.published(RELAY_A).await, "displays");
    assert_eq!(approved.displays[0].bond, current.bond);
    assert_eq!(reported(&current).await, Decision::Approved);
}

#[tokio::test]
async fn a_relay_has_one_way_to_politburo() {
    let site = Site::new().await;
    let broker = broker_access();
    // Enrolled by itself, it is not the bridge's.
    let own = enrolled(&site.store, &site.api, &broker, RELAY_B, 72).await;
    let pairing = link(RELAY_B, 1);
    assert_eq!(site.list(&[pairing]).await, [RemoteState::Elsewhere]);
    assert_eq!(states(site.enroll(pairing).await).await, [RemoteState::Elsewhere]);
    assert!(!site.acl(RELAY_A, "1", format!("{RELAY_B}/set")).await);
    assert_eq!(mqtt_login(&site.callbacks, &own).await, "allow");

    // Another bridge gets a remote relay only once the first has let go of it.
    const THIRD: DeviceId = DeviceId([0x02, 0x11, 0x22, 0x33, 0x44, 0x77]);
    site.enroll(link(THIRD, 1)).await;
    let other = async |mark| {
        let list = RemoteList {
            remotes: vec![link(THIRD, mark)],
        };
        states(device_json(&site.api, "remotes", Some(&own.device_token), &list).await).await
    };
    assert_eq!(other(2).await, [RemoteState::Elsewhere]);
    site.list(&[]).await;
    assert_eq!(other(2).await, [RemoteState::Enrolled]);
    assert_eq!(site.list(&[link(THIRD, 1)]).await, [RemoteState::Elsewhere]);
    assert!(site.acl(RELAY_B, "1", format!("{THIRD}/set")).await);
    assert!(!site.acl(RELAY_A, "1", format!("{THIRD}/set")).await);

    // The despot may give a remote relay a connection of its own. It leaves its bridge then.
    let own = enrolled(&site.store, &site.api, &broker, THIRD, 73).await;
    assert_eq!(mqtt_login(&site.callbacks, &own).await, "allow");
    assert!(site.acl(THIRD, "1", format!("{THIRD}/set")).await);
    assert!(!site.acl(RELAY_B, "1", format!("{THIRD}/set")).await);
    assert_eq!(other(2).await, [RemoteState::Elsewhere]);
}

#[tokio::test]
async fn pages_show_a_remote_relay_with_its_bridge() {
    let site = Site::new().await;
    site.enroll(link(RELAY_B, 1)).await;
    let path = format!("/manage/relays/{RELAY_B}");
    let through = format!(r#"through <a href="/manage/relays/{RELAY_A}">{RELAY_A}</a>"#);
    assert!(site.page("/fleet").await.contains(&format!("Over LoRa {through}")));
    assert!(site.page("/manage").await.contains(&format!("Over LoRa {through}")));
    let page = site.page(&path).await;
    assert!(page.contains("Remote relay over LoRa"));
    let bridge = site.page(&format!("/manage/relays/{RELAY_A}")).await;
    // Each has what the other lacks, and firmware and backups like any relay.
    let (own, other) = (r#"name="wifi""#, r#"id="service-wifi""#);
    assert!(!page.contains(own) && bridge.contains(own));
    assert!(page.contains(other) && !bridge.contains(other));
    for both in [r#"name="relay_firmware""#, r#"id="rollout""#, r#"id="backups""#] {
        assert!(page.contains(both) && bridge.contains(both), "{both}");
    }

    // The form works without Wi-Fi and firmware, which other relays need.
    site.published(RELAY_B).await;
    let form = [
        ("time_zone", "Europe/Helsinki"),
        ("hostname", "breakwater"),
        ("ntp", ""),
        ("oled_timeout_s", "60"),
        ("heartbeat_s", "60"),
        ("telemetry_s", "300"),
        (
            "display_defaults",
            r#"{"checkin_usb_s":600,"checkin_battery_s":1800,"checkin_jitter_s":0}"#,
        ),
        ("admin_token", ""),
        ("display_admin_token", ""),
    ];
    assert_eq!(site.submit_form(&path, &form).await.status(), StatusCode::SEE_OTHER);
    let config: RelayConfig = stream(&site.published(RELAY_B).await, "config");
    assert_eq!(config.relay_settings.hostname, "breakwater");
    assert!(config.relay_settings.wifi_local);
    let refused = site.submit_form(&format!("/manage/relays/{RELAY_A}"), &form).await;
    assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // It is online only with its bridge.
    assert!(site.report(RELAY_B, "availability", b"online".into(), false).await);
    assert!(site.page("/fleet").await.contains("Its bridge is offline"));
    assert!(site.report(RELAY_A, "availability", b"online".into(), false).await);
    assert!(!site.page("/fleet").await.contains("Its bridge is offline"));
    let now = u64::try_from(crate::storage::now_ms().unwrap()).unwrap();
    let mut status = json!({"v":1,"relay":RELAY_B,"observed_ms":now - 600_000,"mode":"managed","model":"Wio-LR2021",
        "firmware":"1.9.0","uptime_s":60,"displays":1,
        "link":{"bridge":RELAY_A,"rssi_dbm":-97,"snr_quarters":10,"interval_s":60}});
    let report = async |status: &serde_json::Value| {
        let status: RelayStatus = serde_json::from_value(status.clone()).unwrap();
        assert!(
            site.report(RELAY_B, "status", managed::encode(&status).unwrap(), true)
                .await
        );
    };
    report(&status).await;
    assert!(site.page("/fleet").await.contains(">Missing</small>"));
    // Asked every five minutes, ten minutes without a report are nothing unusual.
    status["observed_ms"] = json!(now - 590_000);
    status["link"]["interval_s"] = json!(300);
    let heard = [
        "Bridge hears it at -97 dBm, SNR 2 dB",
        "It hears the bridge at -101 dBm, SNR -4 dB",
    ];
    let fleet = site.page("/fleet").await;
    assert!(fleet.contains(heard[0]) && !fleet.contains("It hears the bridge"));
    status["link"]["remote_rssi_dbm"] = json!(-101);
    status["link"]["remote_snr_quarters"] = json!(-14);
    report(&status).await;
    let fleet = site.page("/fleet").await;
    assert!(heard.iter().all(|text| fleet.contains(text)));
    let page = site.page(&path).await;
    assert!(page.contains("the bridge hears it at -97 dBm") && page.contains("the bridge at -101 dBm"));
    assert!(
        !site
            .page(&format!("/manage/relays/{RELAY_A}"))
            .await
            .contains("LoRa signal")
    );
    assert!(!site.page("/fleet").await.contains(">Missing</small>"));

    // The relay adds its own Wi-Fi to what displays get, so their settings cannot be compared with these. That it
    // took them has to do for their deadline.
    site.submit(RELAY_B).await;
    let form = [("name", "quay"), ("decision", "approve")];
    site.submit_form(&format!("{path}/displays/{DISPLAY}"), &form).await;
    let held = "5a".repeat(32);
    let mut display = json!({"v":1,"relay":RELAY_B,"display":DISPLAY,"observed_ms":now - 300_000,"model":"E1002",
        "firmware":"1.5.2","power":"external","content":{},
        "settings":{"held":held,"offered":held,"managed":true}});
    let mut show = async |ago: u64| {
        display["observed_ms"] = json!(now - ago);
        let status: DisplayStatus = serde_json::from_value(display.clone()).unwrap();
        let payload = managed::encode(&status).unwrap();
        assert!(
            site.report(RELAY_B, &format!("display/{DISPLAY}/status"), payload, true)
                .await
        );
        site.page("/fleet").await.contains("Missing signs <strong>1</strong>")
    };
    assert!(!show(900_000).await);
    let accepted = json!({"v":1,"relay":RELAY_B,"observed_ms":now,"settings":{"revision":config.revision},
        "displays":{},"wifi":"central"});
    let accepted: managed::ConfigReported = serde_json::from_value(accepted).unwrap();
    assert!(
        site.report(RELAY_B, "config/reported", managed::encode(&accepted).unwrap(), true)
            .await
    );
    assert!(show(899_000).await);
    assert!(!show(300_000).await);

    // On battery, with how long and since when.
    let day = 86_400_000;
    let (since, full) = (now - 23 * day - 3_600_000, now - 24 * day);
    display["power"] = json!("battery");
    display["observed_ms"] = json!(now - 1_000);
    let mut fleet = async |fields: serde_json::Value| {
        display
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        display["observed_ms"] = json!(display["observed_ms"].as_u64().unwrap() + 1);
        let status: DisplayStatus = serde_json::from_value(display.clone()).unwrap();
        let payload = managed::encode(&status).unwrap();
        assert!(
            site.report(RELAY_B, &format!("display/{DISPLAY}/status"), payload, true)
                .await
        );
        site.page("/fleet").await
    };
    assert!(fleet(json!({})).await.contains("<dd>On battery\n"));
    let page = fleet(json!({"battery_since_ms":since,"full_ms":full})).await;
    assert!(page.contains("<dd>On battery for 23 days\n"));
    assert!(
        page.contains("<small>Since <time datetime") && page.contains(&format!("data-utc-ms=\"{since}\" data-short"))
    );
    assert!(page.contains("<small>Last full <time") && page.contains(&format!("data-utc-ms=\"{full}\" data-short")));
    let page = fleet(json!({"power":"charged"})).await;
    assert!(page.contains("<dd>Charged\n") && page.contains("<small>Full since <time"));
    assert!(!page.contains("<small>Since <time datetime"));

    site.list(&[]).await;
    assert!(site.page("/fleet").await.contains("No longer paired with its bridge"));
    site.revoke(RELAY_B).await;
    assert!(site.page("/fleet").await.contains("Its bridge no longer reports it"));
}

#[tokio::test]
async fn a_remote_relays_image_waits_until_its_bridge_is_updated() {
    let site = Site::new().await;
    site.enroll(link(RELAY_B, 1)).await;
    let report = async |firmware: &str, observed_ms: u64| {
        let status = json!({"v":1,"relay":RELAY_A,"observed_ms":observed_ms,"mode":"managed","model":"Wio-LR2021",
            "firmware":firmware,"uptime_s":60,"displays":1});
        let status: RelayStatus = serde_json::from_value(status).unwrap();
        assert!(
            site.report(RELAY_A, "status", managed::encode(&status).unwrap(), true)
                .await
        );
    };
    report("2.0.3", 1).await;
    site.published(RELAY_B).await;
    let assign = async |version: &[u8; 5]| {
        let mut image = super::managed::relay_file();
        image[48..53].copy_from_slice(version);
        site.store
            .call(move |db| {
                Box::pin(async move {
                    let image = db.store_firmware(image).await?;
                    let image = crate::files::package(&image.digest, image.size)?;
                    for relay in [RELAY_A, RELAY_B] {
                        let mut policy = db.relay_policy(relay).await?;
                        policy.relay_settings.relay_firmware = Some(image);
                        db.set_policy(relay, policy).await?;
                    }
                    Ok(image)
                })
            })
            .await
            .unwrap()
    };
    let image = async |relay| {
        let all = site.published(relay).await;
        stream::<RelayConfig>(&all, "config").relay_settings.relay_firmware
    };
    // The bridge runs this version already.
    let same = assign(b"2.0.3").await;
    assert_eq!(image(RELAY_B).await, Some(same));

    // It does not run this one. It gets the image itself, and the remote relay the rest of its settings.
    let newer = assign(b"2.1.0").await;
    assert_eq!(image(RELAY_B).await, None);
    assign(b"2.1.0").await;
    let path = format!("/manage/relays/{RELAY_B}");
    let waits = format!("Waiting for {RELAY_A} to be updated first");
    for page in ["/fleet", &*path] {
        assert_eq!(site.page(page).await.matches(&waits).count(), 1, "{page}");
    }
    report("2.0.3", 2).await;
    assert!(site.published(RELAY_B).await.is_empty());
    report("2.1.0", 3).await;
    assert_eq!(image(RELAY_B).await, Some(newer));
    assert!(!site.page("/fleet").await.contains("to be updated first"));
    // Only once.
    report("2.1.0", 4).await;
    assert!(site.published(RELAY_B).await.is_empty());
}

#[tokio::test]
async fn remote_relays_fetch_firmware_over_the_service_wifi() {
    let site = Site::new().await;
    site.enroll(link(RELAY_B, 1)).await;
    let config = async || stream::<RelayConfig>(&site.published(RELAY_B).await, "config").relay_settings;
    assert!(site.page("/manage").await.contains(r#"id="service-wifi""#));
    let first = config().await.downloads.unwrap();
    assert_eq!(first.wifi, None);
    // One default for all of them, or a network of its own.
    let wifi = |downloads: Option<managed::Downloads>| downloads.unwrap().wifi.unwrap().ssid;
    let path = format!("/manage/relays/{RELAY_B}/service-wifi");
    let default = [("ssid", "Field phone"), ("password", "fictional hotspot")];
    let own = [
        ("source", "own"),
        ("ssid", "Pier phone"),
        ("password", "another hotspot"),
    ];
    let back = [
        ("source", "default"),
        ("ssid", "Pier phone"),
        ("password", "another hotspot"),
    ];
    for (path, form, expected) in [
        ("/manage/service-wifi", &default[..], "Field phone"),
        (&path, &own, "Pier phone"),
        (&path, &back, "Field phone"),
    ] {
        assert_eq!(site.submit_form(path, form).await.status(), StatusCode::SEE_OTHER);
        let settings = config().await;
        assert_eq!(settings.downloads.as_ref().unwrap().token, first.token);
        assert_eq!(wifi(settings.downloads), expected);
    }
    // The bridge has a network, and never hears of this one.
    site.published(RELAY_A).await;
    for form in [
        [("ssid", "Field phone"), ("password", "short")],
        [("ssid", ""), ("password", "fictional")],
    ] {
        let refused = site.submit_form("/manage/service-wifi", &form).await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    }
    let missing = format!("/manage/relays/{RELAY_A}/service-wifi");
    assert_eq!(site.submit_form(&missing, &own).await.status(), StatusCode::NOT_FOUND);
    assert!(site.published(RELAY_A).await.is_empty());

    let file = super::managed::display_file("1.5.2");
    let digest = site
        .store
        .call(move |db| {
            Box::pin(async move {
                let file = db.store_firmware(file).await?;
                let mut policy = db.relay_policy(RELAY_B).await?;
                policy.relay_settings.display_firmware = Some(crate::files::package(&file.digest, file.size)?);
                db.set_policy(RELAY_B, policy).await?;
                Ok(file.digest)
            })
        })
        .await
        .unwrap();
    let package = config().await.display_firmware.unwrap();
    let now = crate::storage::now_ms().unwrap();
    let status = json!({"v":1,"relay":RELAY_B,"observed_ms":now,"mode":"managed","model":"Wio-LR2021","firmware":"2.0.0",
        "uptime_s":60,"displays":1,"display_firmware":{"sha256":package.sha256,"state":"waiting"}});
    let status: RelayStatus = serde_json::from_value(status).unwrap();
    assert!(
        site.report(RELAY_B, "status", managed::encode(&status).unwrap(), true)
            .await
    );
    let page = format!("/manage/relays/{RELAY_B}");
    assert!(site.page("/fleet").await.contains("Firmware waiting for a visit"));
    assert!(site.page(&page).await.contains("No visit yet."));

    // Its token opens its firmware files and nothing else.
    let bearer = format!("Bearer {}", first.token.as_str());
    let get = async |path: String| {
        let headers = [("authorization", bearer.as_str())];
        request(&site.api, "GET", &path, &headers, "").await.status()
    };
    assert_eq!(get(format!("/device/v1/firmware/{digest}")).await, StatusCode::OK);
    assert_eq!(
        get(format!("/device/v1/firmware/{}", "0".repeat(64))).await,
        StatusCode::NOT_FOUND
    );
    let list = RemoteList { remotes: Vec::new() };
    let other = device_json(&site.api, "remotes", Some(&first.token), &list).await;
    assert_eq!(other.status(), StatusCode::UNAUTHORIZED);
    assert!(site.page(&page).await.contains("Last visit"));
    site.revoke(RELAY_B).await;
    assert_eq!(
        get(format!("/device/v1/firmware/{digest}")).await,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_bridge_brings_the_backups_of_its_remote_relays() {
    const OTHER_REMOTE: DeviceId = DeviceId([0x02, 0x11, 0x22, 0x33, 0x44, 0x75]);
    let site = Site::with_backup_quota(managed::MAX_ARCHIVE_BYTES as i64).await;
    site.enroll(link(RELAY_B, 1)).await;
    let put = async |relay: DeviceId, device: DeviceId| {
        let mut archive = json!({"state":{"device":device,"firmware":"2.0.0","schema":1}})
            .to_string()
            .into_bytes();
        archive.resize(managed::MAX_ARCHIVE_BYTES, b' ');
        let digest = {
            use base64::Engine;
            use sha2::Digest;
            base64::engine::general_purpose::STANDARD.encode(sha2::Sha256::digest(&archive))
        };
        let bearer = format!("Bearer {}", site.bridge.device_token.as_str());
        let digest = format!("sha-256=:{digest}:");
        let headers = [
            ("authorization", bearer.as_str()),
            ("content-type", "application/octet-stream"),
            ("content-digest", digest.as_str()),
        ];
        let path = format!("/device/v1/remotes/{relay}/backup");
        request(&site.api, "PUT", &path, &headers, archive).await.status()
    };
    assert_eq!(put(RELAY_B, RELAY_B).await, StatusCode::CREATED);
    assert_eq!(put(RELAY_B, RELAY_B).await, StatusCode::OK);
    assert_eq!(put(RELAY_B, RELAY_A).await, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(put(RELAY_A, RELAY_A).await, StatusCode::NOT_FOUND);
    let page = site.page(&format!("/manage/relays/{RELAY_B}")).await;
    assert!(page.contains("Download archive"));
    site.list(&[]).await;
    assert_eq!(put(RELAY_B, RELAY_B).await, StatusCode::NOT_FOUND);

    // The bridge is still charged for its earlier upload after the remote pairing ends.
    assert_eq!(
        states(site.enroll(link(OTHER_REMOTE, 1)).await).await,
        [RemoteState::Enrolled]
    );
    assert_eq!(put(OTHER_REMOTE, OTHER_REMOTE).await, StatusCode::TOO_MANY_REQUESTS);
}

fn import(display: DeviceId, name: &str) -> DisplayImport {
    DisplayImport {
        display,
        bond: None,
        name: name.into(),
        model: "E1002".into(),
        firmware: "2.0.0".into(),
    }
}

fn offer(relay: DeviceId, displays: Vec<DisplayImport>) -> RemoteOffer {
    let mut details = details();
    details.import.displays = displays;
    RemoteOffer {
        link: link(relay, 1),
        details: Some(details),
    }
}

/// The names under which a relay's displays are approved.
fn approved(all: &[(String, Vec<u8>)]) -> Vec<(DeviceId, String)> {
    let displays = stream::<RelayDisplays>(all, "displays").displays;
    displays.into_iter().map(|d| (d.display, d.name)).collect()
}

#[tokio::test]
async fn approving_a_bridge_accepts_its_whole_chain() {
    const BRIDGE: DeviceId = DeviceId([0x02, 0x11, 0x22, 0x33, 0x44, 0x81]);
    const REMOTE: DeviceId = DeviceId([0x02, 0x11, 0x22, 0x33, 0x44, 0x82]);
    const SILENT: DeviceId = DeviceId([0x02, 0x11, 0x22, 0x33, 0x44, 0x83]);
    let sign = |n| DeviceId([0x02, 0x11, 0x22, 0x33, 0x55, n]);
    let site = Site::new().await;
    let broker = broker_access();
    // Relay A has a sign that the new chain also claims.
    let taken = PairingRequest {
        display: sign(9),
        bond: None,
        model: "E1002".into(),
        firmware: "2.0.0".into(),
        build: None,
        name: "stairs".into(),
        request: None,
    };
    site.post("displays/pending", &taken).await;
    let path = format!("/manage/relays/{RELAY_A}/displays/{}", sign(9));
    let form = [("name", "stairs"), ("decision", "approve")];
    assert_eq!(site.submit_form(&path, &form).await.status(), StatusCode::SEE_OTHER);

    let mut request = enrollment(BRIDGE, 81);
    request.import.displays = vec![import(sign(1), "lobby"), import(sign(2), "")];
    let signs = vec![
        import(sign(3), "quay"),
        import(sign(4), "Quay"),
        import(sign(9), "stairs"),
    ];
    request.remotes = vec![
        offer(REMOTE, signs),
        RemoteOffer {
            link: link(SILENT, 1),
            details: None,
        },
    ];
    let open = async || {
        let window = site.store.call(|db| Box::pin(async move { db.open_enrollment() }));
        window.await.unwrap();
    };
    open().await;
    let answer = device_json(&site.api, "enrollments", None, &request).await;
    assert_eq!(answer.status(), StatusCode::ACCEPTED);

    // The despot sees it all before approving, and what will not come along.
    let page = site.page("/manage").await;
    for shown in [
        "lobby",
        "quay",
        &sign(2).to_string(),
        "pier",
        &REMOTE.to_string(),
        &SILENT.to_string(),
        "Not heard from yet",
        &format!("belongs to relay {RELAY_A}"),
    ] {
        assert!(page.contains(shown), "{shown}");
    }
    decide(&site.store, &request, &broker, true, true).await;
    let credentials = collected(&site.api, &request.session).await;
    site.published(BRIDGE).await;
    assert_eq!(confirm(&site.api, &credentials).await.status(), StatusCode::NO_CONTENT);

    let mut own = Vec::new();
    let mut behind = Vec::new();
    while let Some(next) = super::next(&site.store).await {
        let entry = (next.stream.clone(), next.payload.clone());
        if next.relay == BRIDGE.to_string() {
            own.push(entry);
        } else if next.relay == REMOTE.to_string() {
            behind.push(entry);
        }
        let (relay, stream, generation) = (next.relay, next.stream, next.generation);
        let ack = site
            .store
            .call(move |db| Box::pin(db.ack_stream(relay, stream, generation)));
        ack.await.unwrap();
    }
    assert_eq!(approved(&own), [(sign(1), "lobby".into()), (sign(2), String::new())]);
    // A name that is taken falls back to the default one, and relay A keeps its sign.
    assert_eq!(approved(&behind), [(sign(3), "quay".into()), (sign(4), String::new())]);
    assert_eq!(stream::<RelayConfig>(&behind, "config").relay_settings.hostname, "pier");
    let list = RemoteList {
        remotes: vec![link(REMOTE, 1), link(SILENT, 1)],
    };
    let answer = device_json(&site.api, "remotes", Some(&credentials.device_token), &list).await;
    assert_eq!(states(answer).await, [RemoteState::Enrolled, RemoteState::Unknown]);

    // Enrolled anew, the chain keeps what the despot decided: a rejected sign stays out, and a new one joins.
    let path = format!("/manage/relays/{REMOTE}/displays/{}", sign(3));
    let form = [("name", "quay"), ("decision", "reject")];
    assert_eq!(site.submit_form(&path, &form).await.status(), StatusCode::SEE_OTHER);
    site.revoke(BRIDGE).await;
    site.kicks().await;
    let mut again = enrollment(BRIDGE, 82);
    again.import.displays = vec![import(sign(1), "lobby")];
    again.remotes = vec![offer(REMOTE, vec![import(sign(3), "quay"), import(sign(5), "mole")])];
    open().await;
    device_json(&site.api, "enrollments", None, &again).await;
    assert!(site.page("/manage").await.contains("rejected or removed here before"));
    decide(&site.store, &again, &broker, true, true).await;
    let credentials = collected(&site.api, &again.session).await;
    site.published(REMOTE).await;
    confirm(&site.api, &credentials).await;
    let signs = approved(&site.published(REMOTE).await);
    assert_eq!(signs, [(sign(4), String::new()), (sign(5), "mole".into())]);
}

#[tokio::test]
async fn the_largest_chain_enrolls_at_once() {
    const BRIDGE: DeviceId = DeviceId([0x02, 0x11, 0x22, 0x33, 0x66, 0]);
    let site = Site::new().await;
    let signs = |relay: u8| -> Vec<DisplayImport> {
        let sign = |n| {
            import(
                DeviceId([2, 0, 0, 0, relay, n]),
                &format!("relay-{relay}-a-long-hostname-{n:07}"),
            )
        };
        (0..managed::MAX_DISPLAYS as u8).map(sign).collect()
    };
    let mut request = enrollment(BRIDGE, 90);
    request.import.displays = signs(0);
    let remote = |n| DeviceId([0x02, 0x11, 0x22, 0x33, 0x66, n]);
    request.remotes = (1..=managed::MAX_REMOTES as u8)
        .map(|n| offer(remote(n), signs(n)))
        .collect();
    let size = managed::encode(&request).unwrap().len();
    assert!(size > 3 * managed::MAX_BODY_BYTES, "{size}");
    site.store
        .call(|db| Box::pin(async move { db.open_enrollment() }))
        .await
        .unwrap();
    let answer = device_json(&site.api, "enrollments", None, &request).await;
    assert_eq!(answer.status(), StatusCode::ACCEPTED);
    decide(&site.store, &request, &broker_access(), true, true).await;
    let credentials = collected(&site.api, &request.session).await;
    assert_eq!(confirm(&site.api, &credentials).await.status(), StatusCode::NO_CONTENT);
    let mut accepted = std::collections::BTreeMap::new();
    while let Some(next) = super::next(&site.store).await {
        if next.stream == "displays" {
            let displays: RelayDisplays = managed::decode(&next.payload).unwrap();
            assert!(displays.displays.iter().all(|d| !d.name.is_empty()));
            accepted.insert(next.relay.clone(), displays.displays.len());
        }
        let (relay, stream, generation) = (next.relay, next.stream, next.generation);
        site.store
            .call(move |db| Box::pin(db.ack_stream(relay, stream, generation)))
            .await
            .unwrap();
    }
    accepted.remove(&RELAY_A.to_string());
    assert_eq!(accepted.len(), 1 + managed::MAX_REMOTES);
    assert!(accepted.values().all(|n| *n == managed::MAX_DISPLAYS));
}
