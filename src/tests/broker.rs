use std::{
    net::{SocketAddr, TcpListener},
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::Duration,
};

use hopaganda_proto::{DeviceId, Operation, decode_content, state::Decision};
use rumqttc::{AsyncClient, ConnectionError, Event, EventLoop, MqttOptions, Packet, Publish, QoS, SubscribeReasonCode};
use tempfile::{TempDir, tempdir};
use tokio::{
    net::TcpStream,
    task::JoinSet,
    time::{sleep, timeout},
};

use super::{RELAY_A, RELAY_B, accepted_report, assign, create, https::write_certificates, next};
use crate::{content::IfMatch, mqtt, simulator::Simulator, storage::Storage, tls};

const CENTRAL_PASSWORD: &str = "fictional-central-password";
const RELAY_PASSWORD: &str = "fictional-relay-password";
const TIMEOUT: Duration = Duration::from_secs(30);

struct Broker {
    temp: TempDir,
    port: u16,
    cert: PathBuf,
    child: Option<Child>,
}

impl Broker {
    fn new() -> Self {
        let temp = tempdir().unwrap();
        let mqtt_port = TcpListener::bind("127.0.0.1:0").unwrap();
        let rpc_port = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = mqtt_port.local_addr().unwrap().port();
        let rpc = rpc_port.local_addr().unwrap().port();
        let (cert, key) = write_certificates(temp.path());
        let plugins = temp.path().join("plugins");
        std::fs::create_dir(&plugins).unwrap();
        std::fs::write(
            plugins.join("rmqtt-retainer.toml"),
            "storage.type = \"ram\"\nmax_payload_size = \"16KB\"\nretained_message_ttl = \"0s\"\n",
        )
        .unwrap();

        let mut rules = format!(
            r#"
disconnect_if_pub_rejected = true
rules = [
    ["allow", {{ user = "politburo", clientid = "politburo", protocol = 4, password = "{CENTRAL_PASSWORD}" }},
     "connect"],
    ["allow", {{ user = "politburo", clientid = "politburo" }}, "publish", ["hopaganda/v1/relay/+/set"]],
    ["allow", {{ user = "politburo", clientid = "politburo" }},
     "subscribe", [{{ eq = "hopaganda/v1/relay/+/reported" }}, {{ eq = "hopaganda/v1/relay/+/config/reported" }},
                   {{ eq = "hopaganda/v1/relay/+/status" }}, {{ eq = "hopaganda/v1/relay/+/availability" }},
                   {{ eq = "hopaganda/v1/relay/+/display/+/status" }},
                   {{ eq = "hopaganda/v1/relay/+/command/reported" }}]],
"#
        );
        for id in [RELAY_A, RELAY_B] {
            rules += &format!(
                r#"
    ["allow", {{ user = "{id}", clientid = "{id}", protocol = 4, password = "{RELAY_PASSWORD}" }}, "connect"],
    ["allow", {{ user = "{id}", clientid = "{id}" }},
     "subscribe", [{{ eq = "hopaganda/v1/relay/{id}/set" }}]],
    ["allow", {{ user = "{id}", clientid = "{id}" }},
     "publish", [{{ eq = "hopaganda/v1/relay/{id}/reported" }}]],
"#
            );
        }
        rules += "    [\"deny\", \"all\"]\n]\n";
        std::fs::write(plugins.join("rmqtt-acl.toml"), rules).unwrap();
        std::fs::write(
            temp.path().join("broker.toml"),
            format!(
                r#"
node.id = 1
node.busy.check_enable = false
rpc.server_addr = "127.0.0.1:{rpc}"
log.to = "console"
log.level = "warn"
plugins.dir = "{}"
plugins.default_startups = ["rmqtt-retainer"]
plugins.disabled_default_startups = ["rmqtt-http-api", "rmqtt-shared-subscription"]

[listener.tls.devices]
addr = "127.0.0.1:{port}"
cert = "{}"
key = "{}"
allow_anonymous = false
cross_certificate = false
max_packet_size = "32KB"
message_expiry_interval = "0s"
"#,
                plugins.display(),
                cert.display(),
                key.display()
            ),
        )
        .unwrap();
        Self {
            temp,
            port,
            cert,
            child: None,
        }
    }

    fn configure_callbacks(&self, callbacks: std::net::SocketAddr, management: std::net::SocketAddr, token: &str) {
        let config_path = self.temp.path().join("broker.toml");
        let config = std::fs::read_to_string(&config_path)
            .unwrap()
            .replace(
                r#"["rmqtt-retainer"]"#,
                r#"["rmqtt-retainer", "rmqtt-auth-http", "rmqtt-http-api"]"#,
            )
            .replace(
                r#"["rmqtt-http-api", "rmqtt-shared-subscription"]"#,
                r#"["rmqtt-shared-subscription"]"#,
            );
        std::fs::write(config_path, config).unwrap();
        let plugins = self.temp.path().join("plugins");
        std::fs::write(plugins.join("rmqtt-acl.toml"), r#"rules = [["deny", "all"]]"#).unwrap();
        std::fs::write(
            plugins.join("rmqtt-auth-http.toml"),
            format!(
                r#"
http_timeout = "3s"
deny_if_error = true
disconnect_if_pub_rejected = true
http_auth_req.url = "http://{callbacks}/mqtt/auth"
http_auth_req.method = "post"
http_auth_req.headers = {{ content-type = "application/x-www-form-urlencoded" }}
http_auth_req.params = {{ clientid = "%c", username = "%u", password = "%P", protocol = "%r", ipaddress = "%a" }}
http_acl_req.url = "http://{callbacks}/mqtt/acl"
http_acl_req.method = "post"
http_acl_req.headers = {{ content-type = "application/x-www-form-urlencoded" }}
http_acl_req.params = {{ access = "%A", username = "%u", clientid = "%c", topic = "%t" }}
"#
            ),
        )
        .unwrap();
        std::fs::write(
            plugins.join("rmqtt-http-api.toml"),
            format!(
                r#"
http_laddr = "{management}"
http_request_log = false
http_bearer_token = "{token}"
"#
            ),
        )
        .unwrap();
    }

    async fn start(&mut self) {
        let binary = std::env::var_os("RMQTTD").unwrap_or_else(|| "rmqttd".into());
        self.child = Some(
            Command::new(binary)
                .current_dir(self.temp.path())
                .args(["--config", "broker.toml"])
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit())
                .spawn()
                .expect("start the installed rmqttd 0.24.0 test broker"),
        );
        timeout(TIMEOUT, async {
            loop {
                assert!(
                    self.child.as_mut().unwrap().try_wait().unwrap().is_none(),
                    "rmqttd exited during startup"
                );
                if TcpStream::connect(("127.0.0.1", self.port)).await.is_ok() {
                    break;
                }
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("wait for the disposable RMQTT TLS listener");
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn options(&self, id: &str, user: &str, password: &str) -> MqttOptions {
        let mut options = MqttOptions::new(id, "127.0.0.1", self.port);
        options.set_transport(tls::mqtt_transport(&self.cert).unwrap());
        options.set_credentials(user, password);
        options
    }

    async fn subscribe(&self, relay: DeviceId, retained: bool) -> (AsyncClient, EventLoop, Publish) {
        let key = relay.to_string();
        let (client, mut driver) = AsyncClient::new(self.options(&key, &key, RELAY_PASSWORD), 8);
        assert!(matches!(poll(&mut driver).await, Event::Incoming(Packet::ConnAck(_))));
        client.subscribe(mqtt::set_topic(&key), QoS::AtLeastOnce).await.unwrap();
        assert_eq!(
            suback(&mut driver).await,
            [SubscribeReasonCode::Success(QoS::AtLeastOnce)]
        );
        let publish = timeout(TIMEOUT, async {
            loop {
                if let Event::Incoming(Packet::Publish(publish)) = poll(&mut driver).await
                    && (!retained || publish.retain)
                {
                    break publish;
                }
            }
        })
        .await
        .expect("receive the retained default");
        assert_eq!(publish.qos, QoS::AtLeastOnce);
        assert_eq!(publish.topic, mqtt::set_topic(&key));
        (client, driver, publish)
    }
}

struct Gate1Server {
    child: Option<Child>,
    config: PathBuf,
    device: SocketAddr,
}

impl Gate1Server {
    fn new(state: &std::path::Path, broker: &Broker) -> Self {
        let sockets = [(); 4].map(|_| TcpListener::bind("127.0.0.1:0").unwrap());
        let [operator, device, callbacks, management] = sockets.each_ref().map(|socket| socket.local_addr().unwrap());
        let (cert, key) = write_certificates(state);
        let password = state.join("fictional-mqtt-password");
        let token = state.join("fictional-management-token");
        std::fs::write(&password, CENTRAL_PASSWORD).unwrap();
        std::fs::write(&token, "1a".repeat(32)).unwrap();
        let config = state.join("gate1.toml");
        std::fs::write(
            &config,
            format!(
                r#"
state_dir = "{}"
[operator]
bind = "{operator}"
certificate = "{}"
key = "{}"
[device]
bind = "{device}"
certificate = "{}"
key = "{}"
[mqtt]
host = "127.0.0.1"
port = {}
client_id = "politburo"
username = "politburo"
password_file = "{}"
ca = "{}"
[broker_control]
bind = "{callbacks}"
management = "{management}"
management_token_file = "{}"
"#,
                state.display(),
                cert.display(),
                key.display(),
                cert.display(),
                key.display(),
                broker.port,
                password.display(),
                broker.cert.display(),
                token.display()
            ),
        )
        .unwrap();
        Self {
            child: None,
            config,
            device,
        }
    }

    async fn start(&mut self) {
        self.child = Some(
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "tests::broker::gate1_server_child"])
                .env("POLITBURO_TEST_GATE1_CONFIG", &self.config)
                .spawn()
                .unwrap(),
        );
        timeout(TIMEOUT, async {
            loop {
                assert!(
                    self.child.as_mut().unwrap().try_wait().unwrap().is_none(),
                    "Politburo exited during startup"
                );
                if TcpStream::connect(self.device).await.is_ok() {
                    break;
                }
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("wait for Politburo's device listener");
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            child.kill().unwrap();
            child.wait().unwrap();
        }
    }
}

impl Drop for Gate1Server {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[tokio::test]
async fn gate1_server_child() {
    let Some(path) = std::env::var_os("POLITBURO_TEST_GATE1_CONFIG") else {
        return;
    };
    let config = toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    crate::serve(config).await.unwrap();
}

impl Drop for Broker {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn poll(driver: &mut EventLoop) -> Event {
    timeout(TIMEOUT, driver.poll())
        .await
        .expect("MQTT event timed out")
        .unwrap()
}

async fn suback(driver: &mut EventLoop) -> Vec<SubscribeReasonCode> {
    timeout(TIMEOUT, async {
        loop {
            if let Event::Incoming(Packet::SubAck(ack)) = poll(driver).await {
                break ack.return_codes;
            }
        }
    })
    .await
    .expect("receive broker SUBACK")
}

async fn drain(store: &Storage) {
    timeout(TIMEOUT, async {
        while next(store).await.is_some() {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("Politburo committed broker acknowledgements");
}

#[tokio::test]
#[ignore = "starts a disposable RMQTT 0.24.0 broker on loopback with generated TLS and fictional static accounts"]
async fn rmqtt_tls_delivery_and_restart() {
    let dir = tempdir().unwrap();
    let (store, owner) = Storage::open(dir.path(), false).await.unwrap();
    store
        .call(|db| Box::pin(db.set_password(super::PHC.clone(), false)))
        .await
        .unwrap();
    let object = create(&store, "Gallery", "Opening soon").await;
    let original = assign(&store, RELAY_A, object.id).await;
    assign(&store, RELAY_B, object.id).await;

    let mut broker = Broker::new();
    broker.start().await;
    let mut central = JoinSet::new();
    central.spawn(mqtt::run(
        store.clone(),
        broker.options("politburo", "politburo", CENTRAL_PASSWORD),
        Default::default(),
    ));
    drain(&store).await;

    let mut a = Simulator::new(RELAY_A, 0);
    let mut b = Simulator::new(RELAY_B, 0);
    let (relay_a, mut wire_a, first) = broker.subscribe(RELAY_A, true).await;
    let (_, wire_b, second) = broker.subscribe(RELAY_B, true).await;
    assert_eq!(a.receive(&first.topic, &first.payload, true).0, Decision::Replace);
    assert_eq!(b.receive(&second.topic, &second.payload, true).0, Decision::Replace);

    // Drive a managed-format report fixture through the real broker and Politburo's subscribed client.
    let report = accepted_report(RELAY_A, original.revision);
    relay_a
        .publish_bytes(report.topic, report.qos, report.retain, report.payload)
        .await
        .unwrap();
    timeout(TIMEOUT, async {
        loop {
            if matches!(poll(&mut wire_a).await, Event::Incoming(Packet::PubAck(_))) {
                break;
            }
        }
        loop {
            if store.call(|db| Box::pin(db.received(RELAY_A))).await.unwrap().0 == Some(original.revision) {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("record the relay acceptance");
    relay_a
        .subscribe(mqtt::set_topic(&RELAY_B.to_string()), QoS::AtLeastOnce)
        .await
        .unwrap();
    assert_eq!(suback(&mut wire_a).await, [SubscribeReasonCode::Failure]);
    for (client_id, password) in [
        (RELAY_A.to_string(), "wrong"),
        ("fictional-wrong-client-id".into(), RELAY_PASSWORD),
    ] {
        let (_, mut unauthorized) = AsyncClient::new(broker.options(&client_id, &RELAY_A.to_string(), password), 1);
        assert!(matches!(
            timeout(TIMEOUT, unauthorized.poll()).await.unwrap(),
            Err(ConnectionError::ConnectionRefused(_))
        ));
    }
    relay_a
        .publish(
            mqtt::set_topic(&RELAY_A.to_string()),
            QoS::AtLeastOnce,
            true,
            b"fictional denied payload".to_vec(),
        )
        .await
        .unwrap();
    timeout(TIMEOUT, async {
        while let Ok(event) = wire_a.poll().await {
            match event {
                Event::Incoming(Packet::PubAck(_)) => panic!("relay write to central content was acknowledged"),
                Event::Incoming(Packet::Disconnect) => break,
                _ => {}
            }
        }
    })
    .await
    .expect("broker disconnects a relay that attempts a central publication");
    drop((wire_a, wire_b));
    let (_, relay_a_check, retained) = broker.subscribe(RELAY_A, true).await;
    assert_eq!(retained.payload, first.payload);
    drop(relay_a_check);
    broker.stop();

    let mut object = object;
    for text in ["Closed for setup", "Now open"] {
        let condition = IfMatch::parse(&object.etag()).unwrap();
        let id = object.id;
        object = store
            .call(move |db| Box::pin(db.replace(id, condition, "Gallery".into(), Operation::PlainText(text.into()))))
            .await
            .unwrap();
    }
    let pending = next(&store).await.unwrap();
    assert_eq!(pending.relay, RELAY_A.to_string());
    assert!(pending.generation > original.revision);
    assert_eq!(
        decode_content(&pending.payload, hopaganda_proto::Target::Relay(RELAY_A))
            .unwrap()
            .operation,
        object.operation
    );

    // Lose the publisher and database owner while the coalesced edit is still pending.
    central.shutdown().await;
    drop(store);
    owner.await.unwrap();

    let mut server = Gate1Server::new(dir.path(), &broker);
    broker.start().await;
    server.start().await;
    for (id, sim) in [(RELAY_A, &mut a), (RELAY_B, &mut b)] {
        let (_, wire, _) = broker.subscribe(id, false).await;
        drop(wire);
        let (_, _wire, publish) = broker.subscribe(id, true).await;
        assert_eq!(
            decode_content(&publish.payload, hopaganda_proto::Target::Relay(id))
                .unwrap()
                .operation,
            object.operation
        );
        assert_eq!(sim.receive(&publish.topic, &publish.payload, true).0, Decision::Replace);
        if id == RELAY_A {
            assert_eq!(publish.payload.as_ref(), pending.payload);
        }
    }

    // Restart the full server process against another empty broker and the same on-disk database.
    server.stop();
    broker.stop();
    broker.start().await;
    server.start().await;
    let (_, wire, _) = broker.subscribe(RELAY_A, false).await;
    drop(wire);
    let (_, _wire, rebuilt) = broker.subscribe(RELAY_A, true).await;
    assert_eq!(rebuilt.payload.as_ref(), pending.payload);
    assert_eq!(a.receive(&rebuilt.topic, &rebuilt.payload, true).0, Decision::Ignore);
}

#[tokio::test]
#[ignore = "starts disposable RMQTT with the real Politburo callbacks and management API"]
async fn rmqtt_managed_callbacks_and_kick() {
    use crate::{
        broker::{CentralAccount, Management, callbacks},
        device::Api,
        storage::MqttIdentity,
    };
    use hopaganda_proto::managed::{
        self, Availability, Command as RelayOp, CommandReport, CommandState, PairingCode, RelayCommand, RelayConfig,
        RelayDisplays,
    };

    let dir = tempdir().unwrap();
    let (store, _) = Storage::open(dir.path(), false).await.unwrap();
    let callback = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let socket = callback.local_addr().unwrap();
    let management = TcpListener::bind("127.0.0.1:0").unwrap();
    let management_addr = management.local_addr().unwrap();
    let token = "1a".repeat(32);
    let mut tasks = JoinSet::new();
    let control = callbacks(
        store.clone(),
        CentralAccount::new("politburo", "central", CENTRAL_PASSWORD),
    );
    tasks.spawn(async move { axum::serve(callback, control).await.unwrap() });

    let mut broker = Broker::new();
    broker.configure_callbacks(socket, management_addr, &token);
    let access = MqttIdentity {
        uri: format!("mqtts://127.0.0.1:{}", broker.port),
        ca: std::fs::read_to_string(&broker.cert).unwrap(),
    };
    let api = Api::new(store.clone(), access.clone()).router();
    let credentials = super::managed::approved_credentials(&store, &api, &access, RELAY_A, 20).await;
    drop(management);
    broker.start().await;
    let relay = || {
        broker.options(
            credentials.mqtt.client_id.as_str(),
            credentials.mqtt.username.as_str(),
            credentials.mqtt.password.as_str(),
        )
    };
    let (client, mut driver) = AsyncClient::new(relay(), 8);
    assert!(matches!(poll(&mut driver).await, Event::Incoming(Packet::ConnAck(_))));
    assert_eq!(
        super::managed::confirm(&api, &credentials).await.status(),
        axum::http::StatusCode::NO_CONTENT
    );
    let central = broker.options("politburo", "central", CENTRAL_PASSWORD);
    let store_2 = store.clone();
    let commands = crate::commands::Commands::default();
    let commands_2 = commands.clone();
    tasks.spawn(async move { mqtt::run(store_2, central, commands_2).await.unwrap() });
    drain(&store).await;

    client
        .subscribe_many(["config", "displays"].map(|stream| {
            rumqttc::SubscribeFilter::new(format!("hopaganda/v1/relay/{RELAY_A}/{stream}"), QoS::AtLeastOnce)
        }))
        .await
        .unwrap();
    assert_eq!(
        suback(&mut driver).await,
        [SubscribeReasonCode::Success(QoS::AtLeastOnce); 2]
    );
    let mut config = None;
    let mut displays = None;
    timeout(TIMEOUT, async {
        while config.is_none() || displays.is_none() {
            if let Event::Incoming(Packet::Publish(publish)) = poll(&mut driver).await {
                assert!(publish.retain);
                if publish.topic.ends_with("/config") {
                    config = managed::decode::<RelayConfig>(&publish.payload).ok();
                }
                if publish.topic.ends_with("/displays") {
                    displays = managed::decode::<RelayDisplays>(&publish.payload).ok();
                }
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(config.unwrap().relay, RELAY_A);
    assert!(displays.unwrap().displays.is_empty());
    client
        .subscribe(format!("hopaganda/v1/relay/{RELAY_B}/config"), QoS::AtLeastOnce)
        .await
        .unwrap();
    assert_eq!(suback(&mut driver).await, [SubscribeReasonCode::Failure]);
    client
        .publish(
            format!("hopaganda/v1/relay/{RELAY_A}/availability"),
            QoS::AtLeastOnce,
            true,
            Availability::Online.as_bytes(),
        )
        .await
        .unwrap();
    timeout(TIMEOUT, async {
        while !matches!(poll(&mut driver).await, Event::Incoming(Packet::PubAck(_))) {}
        loop {
            let evidence = store.call(|db| Box::pin(db.observed_rows(RELAY_A))).await.unwrap();
            if evidence.iter().any(|row| row["topic"] == "availability") {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();

    // A pairing command reaches only its relay, unretained, and the relay's report comes back through the ACL.
    client
        .subscribe(format!("hopaganda/v1/relay/{RELAY_A}/command"), QoS::AtLeastOnce)
        .await
        .unwrap();
    assert_eq!(
        suback(&mut driver).await,
        [SubscribeReasonCode::Success(QoS::AtLeastOnce)]
    );
    client
        .subscribe(format!("hopaganda/v1/relay/{RELAY_B}/command"), QoS::AtLeastOnce)
        .await
        .unwrap();
    assert_eq!(suback(&mut driver).await, [SubscribeReasonCode::Failure]);
    timeout(TIMEOUT, async {
        while !commands.connected() {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let (request, issued) = store
        .call(|db| Box::pin(db.start_pairing(RELAY_A, "entrance".into())))
        .await
        .unwrap();
    let issued = u64::try_from(issued).unwrap();
    commands
        .send(&RelayCommand {
            v: managed::VERSION,
            relay: RELAY_A,
            request,
            issued_ms: issued,
            expires_ms: issued + 60_000,
            op: RelayOp::Pair {
                code: PairingCode::new("482915").unwrap(),
            },
        })
        .unwrap();
    let delivered = timeout(TIMEOUT, async {
        loop {
            if let Event::Incoming(Packet::Publish(publish)) = poll(&mut driver).await
                && publish.topic.ends_with("/command")
            {
                break publish;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(delivered.topic, format!("hopaganda/v1/relay/{RELAY_A}/command"));
    assert!(!delivered.retain);
    assert_eq!(
        managed::decode::<RelayCommand>(&delivered.payload).unwrap().request,
        request
    );
    let opened = CommandReport {
        v: managed::VERSION,
        relay: RELAY_A,
        request,
        observed_ms: None,
        state: CommandState::Opened,
        reason: None,
        failures: 0,
        display: None,
    };
    client
        .publish(
            format!("hopaganda/v1/relay/{RELAY_A}/command/reported"),
            QoS::AtLeastOnce,
            false,
            managed::encode(&opened).unwrap(),
        )
        .await
        .unwrap();
    timeout(TIMEOUT, async {
        while !matches!(poll(&mut driver).await, Event::Incoming(Packet::PubAck(_))) {}
        loop {
            let attempt = store.call(|db| Box::pin(db.pairing_attempt(RELAY_A))).await.unwrap();
            if attempt.is_some_and(|a| a.state == "opened") {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();

    // The broker's login callback passes the client's address, which Politburo keeps for its pages once the relay
    // is enrolled: here when the relay reconnects.
    drop((client, driver));
    sleep(Duration::from_millis(200)).await;
    let (_client, mut driver) = AsyncClient::new(relay(), 8);
    assert!(matches!(poll(&mut driver).await, Event::Incoming(Packet::ConnAck(_))));
    let public = store
        .call(|db| Box::pin(db.relay_public_address(RELAY_A)))
        .await
        .unwrap();
    assert_eq!(public.mqtt.as_deref(), Some("127.0.0.1"));

    let manager = Management::new(management_addr, token).unwrap();
    let store_2 = store.clone();
    tasks.spawn(async move { manager.run(store_2).await.unwrap() });
    store
        .call(|db| Box::pin(async move { db.revoke(RELAY_A, "001122334455", "Fictional loss".into()).await }))
        .await
        .unwrap();
    timeout(TIMEOUT, async {
        loop {
            match driver.poll().await {
                Err(_) | Ok(Event::Incoming(Packet::Disconnect)) => break,
                _ => {}
            }
        }
        while !store
            .call(|db| Box::pin(async move { db.kicks() }))
            .await
            .unwrap()
            .is_empty()
        {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let (_, mut refused) = AsyncClient::new(relay(), 8);
    assert!(matches!(
        timeout(TIMEOUT, refused.poll()).await.unwrap(),
        Err(ConnectionError::ConnectionRefused(_))
    ));
}
