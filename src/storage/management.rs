use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use hopaganda_proto::{
    DeviceId,
    managed::{
        self, ApprovedDisplay, Credentials, Decision, EnrollmentReply, EnrollmentRequest, FirmwarePackage, Import,
        MqttAccess, PairingRequest, RelayConfig, RelayDisplays, RelaySettings, RevisionCheck, RevisionReply, Secret,
        Standing,
    },
    settings::DisplaySettings,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use super::*;

mod artifacts;
mod backups;
mod cadence;
mod enrollment;
mod pairing;
mod policy;
mod remotes;
mod reports;
mod revocation;
mod service;
mod sites;

pub use artifacts::FirmwareEntry;
pub use backups::BackupRow;
pub use enrollment::EnrollmentRow;
pub use enrollment::{Collection, ImportChoices, MqttIdentity, digest};
pub use pairing::{COMMAND_TTL_MS, PairingAttempt};
pub use policy::PendingPairing;
pub use policy::{HOSTNAME_HELP, Policy, field_error};
pub use remotes::Via;
pub use reports::{
    Availability, CheckIn, ContentLabel, Delivery, DisplayRow, FleetGroup, LinkSignals, Rollout,
    approved_display_status, firmware_rollout, relay_link, version_build,
};
pub use revocation::Kick;
pub use revocation::{Channel, RelayRow};
pub use service::{ServiceAccess, service_wifi};
pub use sites::Site;

pub(super) use enrollment::Enrollments;
use policy::{config, publish_config, publish_displays};
pub(super) use revocation::Journal;
