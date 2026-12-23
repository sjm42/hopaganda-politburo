//! Operator pages as Askama templates, compiled into the binary. Each struct is one page and holds what its template
//! shows; a template syntax error, an unknown field or a type mismatch fails the build.

use std::net::Ipv4Addr;

use askama::Template;
use hopaganda_proto::{
    DeviceId,
    managed::{RelaySettings, ServiceWifi},
};
use serde::Serialize;

use crate::{
    files::Firmware,
    storage::{
        Availability, BackupRow, CheckIn, ContentEntry, ContentLabel, Delivery, DisplayRow, EnrollmentRow,
        FirmwareEntry, FleetGroup, LinkSignals, PendingPairing, RelayRow, Rollout, ServiceAccess, Site, Via,
    },
};

/// What every page's frame in `base.html` needs: the session's CSRF token for signing out, and the current tab. The
/// sign-in page has no tab.
pub struct Chrome {
    pub csrf: String,
    pub navigation: &'static str,
}

/// Politburo's version, for the page header.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// The running executable's build: the first 8 hex digits of its SHA-256, as relay and display builds are of their
/// images. `unknown` when the executable cannot be read.
pub fn build() -> &'static str {
    static BUILD: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    BUILD.get_or_init(|| executable_digest().unwrap_or_else(|_| "unknown".to_owned()))
}

fn executable_digest() -> std::io::Result<String> {
    use std::io::Read;

    use sha2::{Digest, Sha256};

    // Linux keeps /proc/self/exe readable even after an upgrade replaces the file on disk.
    let mut file = std::fs::File::open("/proc/self/exe").or_else(|_| std::fs::File::open(std::env::current_exe()?))?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match file.read(&mut buffer)? {
            0 => break,
            read => digest.update(&buffer[..read]),
        }
    }
    Ok(hex::encode(&digest.finalize()[..4]))
}

/// The content version in asset URLs, so browsers may cache assets for good.
pub fn asset_tag() -> &'static str {
    crate::http::asset_tag()
}

/// The wire name of a protocol enum as it appears in JSON, such as `rolled_back` or `managed`.
pub fn wire<T: Serialize>(value: T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// When a relay status was observed, if it says.
pub fn observed_ms(status: &hopaganda_proto::managed::RelayStatus) -> Option<u64> {
    status.observed_ms
}

#[derive(Template)]
#[template(path = "login.html")]
pub struct LoginPage {
    pub chrome: Chrome,
    pub next: Option<String>,
    pub problem: Option<&'static str>,
}

#[derive(Template)]
#[template(path = "fleet.html")]
pub struct FleetPage {
    pub chrome: Chrome,
    pub groups: Vec<FleetGroup>,
}

#[derive(Template)]
#[template(path = "manage.html")]
pub struct ManagePage {
    pub chrome: Chrome,
    pub window_open: bool,
    pub enrollments: Vec<EnrollmentRow>,
    pub relays: Vec<RelayRow>,
    pub files: Vec<FirmwareEntry>,
    /// The Service Wi-Fi of remote relays without one of their own.
    pub service_wifi: Option<ServiceWifi>,
    pub fingerprint: String,
    pub enrollment_url: Option<String>,
}

impl ManagePage {
    /// Whether to show the Service Wi-Fi, which is for relays reached over LoRa.
    fn service_wifi_shown(&self) -> bool {
        self.service_wifi.is_some() || self.relays.iter().any(|relay| relay.via.is_some())
    }
}

#[derive(Template)]
#[template(path = "firmware.html")]
pub struct FirmwarePage {
    pub chrome: Chrome,
    pub firmware: Firmware,
}

#[derive(Template)]
#[template(path = "content.html")]
pub struct ContentPage {
    pub chrome: Chrome,
    pub entries: Vec<ContentEntry>,
}

#[derive(Template)]
#[template(path = "content-edit.html")]
pub struct ContentEditPage {
    pub chrome: Chrome,
    pub id: Option<i64>,
    pub max_pairs: usize,
}

#[derive(Template)]
#[template(path = "sites.html")]
pub struct SitesPage {
    pub chrome: Chrome,
    pub sites: Vec<Site>,
    pub issue: Option<&'static str>,
}

/// Display pairings under one decision, such as "Approved".
pub struct PairingGroup {
    pub label: &'static str,
    pub rows: Vec<PendingPairing>,
}

/// One retained report from the relay or its displays, for the Observations section.
pub struct ObservationRow {
    pub topic: String,
    pub observed_ms: Option<i64>,
    pub prior: bool,
    pub applied: Option<i64>,
    pub payload_text: String,
}

/// A policy field the operator must correct, shown at the top of the policy form and on the field.
pub struct PolicyError {
    pub field: String,
    pub message: String,
}

#[derive(Template)]
#[template(path = "relay.html")]
pub struct RelayPage {
    pub chrome: Chrome,
    pub id: DeviceId,
    pub address: Option<Ipv4Addr>,
    /// Where the relay last reached Politburo from, usually its public address.
    pub public_address: Option<String>,
    /// The bridge of a remote relay, which has its own Wi-Fi.
    pub via: Option<Via>,
    /// How the two hear each other, and when they last did.
    pub link: Option<(LinkSignals, Option<CheckIn>)>,
    pub service: ServiceAccess,
    pub sites: Vec<Site>,
    pub site_id: Option<i64>,
    pub content_entries: Vec<ContentEntry>,
    pub default_content: Option<i64>,
    pub availability: Option<Availability>,
    pub delivery: Delivery,
    pub newer_names: bool,
    pub no_personal: bool,
    pub rollout: [Rollout; 2],
    pub rollout_relay: DeviceId,
    /// Settings with admin tokens removed. Wi-Fi passwords are shown.
    pub settings: RelaySettings,
    pub wifi: String,
    pub defaults: String,
    pub files: Vec<Firmware>,
    /// Whether the policy follows the latest relay image and display package.
    pub firmware_latest: [bool; 2],
    /// The digests of the relay image and display package the policy names.
    pub selected_firmware: [Option<String>; 2],
    pub policy_error: Option<PolicyError>,
    pub display_name_error: Option<String>,
    pub hostname_help: &'static str,
    pub max_hostname_bytes: usize,
    pub pairings: [PairingGroup; 4],
    /// The latest pairing window opened from Politburo, described, while it is open or recent.
    pub pairing_note: Option<String>,
    /// A window opened from Politburo may still be open, so the page offers Cancel instead of the form.
    pub pairing_open: bool,
    /// Why this relay cannot pair from Politburo now.
    pub pair_unavailable: Option<&'static str>,
    pub pair_error: Option<PolicyError>,
    /// The name typed with a refused code, offered again.
    pub pair_name: String,
    pub display_rows: Vec<DisplayRow>,
    pub relay_content_revision: Option<u64>,
    /// The relay's default content, named for the display status.
    pub content: Option<ContentLabel>,
    pub backups: Vec<BackupRow>,
    pub status: Vec<ObservationRow>,
}

impl RelayPage {
    /// What to do about a relay that runs on other Wi-Fi networks than its settings say.
    pub fn wifi_note(&self) -> Option<&'static str> {
        match self.delivery.wifi? {
            hopaganda_proto::managed::WifiSource::Central => None,
            hopaganda_proto::managed::WifiSource::Reverted => Some(
                "The relay did not reach Politburo with the Wi-Fi in its settings and went back to the networks before. \
                 Correct the profiles below. Saving the settings, changed or not, sends them again.",
            ),
            hopaganda_proto::managed::WifiSource::Override => Some(
                "The relay runs on Wi-Fi networks set on its own page. Saving the settings below, changed or not, ends \
                 that. If the relay does not reach Politburo with the Wi-Fi in them, it goes back.",
            ),
        }
    }

    /// The attributes marking a policy field as the one to correct.
    pub fn invalid(&self, field: &str) -> &'static str {
        match &self.policy_error {
            Some(error) if error.field == field => r#" aria-invalid="true" aria-errormessage="policy-error""#,
            _ => "",
        }
    }

    /// The attributes marking a pairing field as the one to correct.
    pub fn pair_invalid(&self, field: &str) -> &'static str {
        match &self.pair_error {
            Some(error) if error.field == field => r#" aria-invalid="true" aria-errormessage="pair-error""#,
            _ => "",
        }
    }

    /// Whether the display name for `display` was refused.
    pub fn name_error(&self, display: &DeviceId) -> bool {
        self.display_name_error.as_deref() == Some(display.to_string().as_str())
    }

    /// Whether `digest` is the file the policy names for `kind` (0 relay, 1 display), not counting Latest.
    pub fn selected(&self, kind: usize, digest: &str) -> bool {
        !self.firmware_latest[kind] && self.selected_firmware[kind].as_deref() == Some(digest)
    }
}
