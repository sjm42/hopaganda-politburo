//! Test adapter for the portable relay. MQTT and BLE requests enter the same core as on the board.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use hopaganda_proto::{
    DeviceId,
    link::{self, Features, FrameState, Hello, Response, Start, Status},
    state::Decision,
};
use hopaganda_relay::{Address, Relay, Request, Store};
use hopaganda_render::{Format, Frame};
use sha2::{Digest, Sha256};

const TOKEN: &str = "fictional-simulator-admin-token";

#[derive(Default)]
struct Durable {
    content: Vec<u8>,
    displays: Vec<u8>,
    bonds: BTreeMap<String, Vec<u8>>,
    identity: Option<DeviceId>,
    uploaded_backup: Option<[u8; 32]>,
    salts: u8,
}

#[derive(Clone, Default)]
struct Memory(Arc<Mutex<Durable>>);

impl Store for Memory {
    fn replace(&mut self, data: &[u8]) -> hopaganda_relay::Result<()> {
        self.0.lock().map_err(|_| hopaganda_relay::Error::Storage)?.content = data.into();
        Ok(())
    }

    fn replace_displays(&mut self, data: &[u8]) -> hopaganda_relay::Result<()> {
        self.0.lock().map_err(|_| hopaganda_relay::Error::Storage)?.displays = data.into();
        Ok(())
    }

    fn digest(&self, bytes: &[u8]) -> hopaganda_relay::Result<[u8; 32]> {
        Ok(Sha256::digest(bytes).into())
    }

    fn salt(&mut self) -> [u8; 16] {
        let mut state = self.0.lock().unwrap();
        state.salts = state.salts.wrapping_add(1);
        [state.salts; 16]
    }

    fn display_bond(&self, address: Address) -> Option<hopaganda_proto::managed::Fingerprint> {
        self.digest(&address.bytes)
            .ok()
            .map(hopaganda_proto::managed::Fingerprint)
    }

    fn bonds(&self) -> hopaganda_relay::Result<Vec<(String, Vec<u8>)>> {
        Ok(self
            .0
            .lock()
            .map_err(|_| hopaganda_relay::Error::Storage)?
            .bonds
            .clone()
            .into_iter()
            .collect())
    }

    fn restore_bonds(&mut self, bonds: &[(String, Vec<u8>)]) -> hopaganda_relay::Result<()> {
        self.0.lock().map_err(|_| hopaganda_relay::Error::Storage)?.bonds = bonds.iter().cloned().collect();
        Ok(())
    }

    fn adopt_identity(&mut self, id: DeviceId) -> hopaganda_relay::Result<()> {
        self.0.lock().map_err(|_| hopaganda_relay::Error::Storage)?.identity = Some(id);
        Ok(())
    }

    // This relay has no LoRa radio.
    fn radio_enabled(&self) -> bool {
        false
    }

    fn set_radio_enabled(&mut self, _: bool) -> hopaganda_relay::Result<()> {
        Err(hopaganda_relay::Error::RadioOff)
    }

    fn radio_links(&self) -> Option<Vec<u8>> {
        None
    }

    fn set_radio_links(&mut self, _: Option<&[u8]>) -> hopaganda_relay::Result<()> {
        Err(hopaganda_relay::Error::RadioOff)
    }

    fn uploaded_backup(&self) -> Option<[u8; 32]> {
        self.0.lock().ok()?.uploaded_backup
    }

    fn set_uploaded_backup(&mut self, digest: [u8; 32]) -> hopaganda_relay::Result<()> {
        self.0
            .lock()
            .map_err(|_| hopaganda_relay::Error::Storage)?
            .uploaded_backup = Some(digest);
        Ok(())
    }
}

pub struct Simulator {
    id: DeviceId,
    storage: Memory,
    relay: Relay<Memory>,
    displays: Vec<Display>,
}

struct Display {
    id: DeviceId,
    address: Address,
    held: Option<FrameState>,
}

impl Simulator {
    pub fn new(id: DeviceId, displays: u8) -> Self {
        let storage = Memory::default();
        let relay = Relay::open(id, storage.clone(), None).unwrap();
        let mut sim = Self {
            id,
            storage,
            relay,
            displays: Vec::new(),
        };
        if displays != 0 {
            let config = serde_json::json!({ "admin_token": TOKEN }).to_string();
            assert!(matches!(
                sim.admin("PUT", "settings", config.as_bytes(), true),
                200 | 201
            ));
        }
        for index in 1..=displays {
            let mut id = id.0;
            id[0] = 0x02;
            id[4] = index;
            let display = Display {
                id: DeviceId(id),
                address: Address {
                    bytes: id,
                    random: false,
                },
                held: None,
            };
            assert_eq!(
                sim.admin("POST", "displays/enroll", br#"{"code":"012345"}"#, false),
                202
            );
            assert!(sim.relay.ble_peer_allowed(display.address, 2));
            sim.relay.ble_paired(display.address, true, 3);
            let hello = display.greet(&mut sim.relay, 4);
            assert!(matches!(
                link::decode_response(&hello),
                Ok(Response::Welcome {
                    status: Status::Enrolled,
                    ..
                })
            ));
            sim.displays.push(display);
        }
        assert_eq!(sim.relay.display_count(), usize::from(displays));
        sim
    }

    pub fn receive(&mut self, topic: &str, payload: &[u8], retained: bool) -> (Decision, Vec<u8>) {
        let decision = self
            .relay
            .mqtt(topic, payload, retained, 10, Some(1_800_000_000))
            .unwrap();
        (decision, self.relay.acceptance().unwrap())
    }

    pub fn reboot(&mut self) {
        let state = self.storage.0.lock().unwrap();
        self.relay = Relay::open(self.id, self.storage.clone(), Some(&state.content)).unwrap();
        self.relay.load_displays(Some(&state.displays));
    }

    pub fn visit_all(&mut self) -> usize {
        let (input, revision) = self.relay.render_input();
        let rendered = hopaganda_relay::render(&input, revision, hopaganda_render::Profile::e1002());
        self.relay.set_rendering(input, rendered, 11);
        for display in &mut self.displays {
            display.visit(&mut self.relay);
        }
        self.displays.len()
    }

    fn admin(&mut self, method: &str, path: &str, body: &[u8], maintenance_ap: bool) -> u16 {
        self.relay
            .handle(Request {
                method,
                path: &format!("/api/v1/{path}"),
                token: TOKEN,
                maintenance_ap,
                body,
                uptime: 1,
                utc: None,
                metrics: serde_json::Value::Null,
            })
            .status
    }
}

impl Display {
    fn greet(&self, relay: &mut Relay<Memory>, uptime: u64) -> Vec<u8> {
        self.exchange(
            relay,
            link::Request::Hello(Hello {
                display: self.id,
                model: "E1002",
                firmware: "0.1.0",
                build: None,
                width: 800,
                height: 480,
                format: 3,
                features: Features::default(),
                start: Start::Button,
                battery_mv: None,
                power: None,
                relay_rssi_dbm: None,
                stored: self.held,
                applied: None,
                settings: None,
                address: None,
            }),
            uptime,
        )
    }

    fn exchange(&self, relay: &mut Relay<Memory>, request: link::Request<'_>, uptime: u64) -> Vec<u8> {
        relay
            .ble_exchange(
                self.address,
                true,
                None,
                &link::encode_request(&request).unwrap(),
                uptime,
                None,
            )
            .0
    }

    fn visit(&mut self, relay: &mut Relay<Memory>) {
        assert!(matches!(
            link::decode_response(&self.greet(relay, 12)),
            Ok(Response::Welcome {
                status: Status::Known,
                ..
            })
        ));
        let reply = self.exchange(relay, link::Request::Sync, 13);
        let response = link::decode_response(&reply).unwrap();
        if self.held.is_some() {
            assert_eq!(response, Response::Current);
            return;
        }
        let Response::Offer(offer) = response else {
            panic!("expected a frame offer")
        };
        let mut stream = Vec::new();
        while stream.len() < offer.bytes as usize {
            let reply = self.exchange(
                relay,
                link::Request::Fetch {
                    revision: offer.revision,
                    offset: stream.len() as u32,
                },
                14,
            );
            let Response::Chunk { offset, data } = link::decode_response(&reply).unwrap() else {
                panic!("expected a frame chunk")
            };
            assert_eq!(offset as usize, stream.len());
            assert!(!data.is_empty());
            stream.extend_from_slice(data);
        }
        assert_eq!(stream.len(), offer.bytes as usize);
        assert_eq!((offer.format, offer.width, offer.height), (3, 800, 480));
        Frame::decompress(
            Format::Color6,
            offer.width,
            offer.height,
            &stream,
            Some(&offer.fingerprint),
        )
        .unwrap();
        let held = FrameState {
            revision: offer.revision,
            fingerprint: offer.fingerprint,
        };
        let reply = self.exchange(relay, link::Request::Stored(held), 15);
        assert_eq!(link::decode_response(&reply).unwrap(), Response::Ack);
        self.held = Some(held);
    }
}
