use std::{
    fs::{self, DirBuilder, File},
    io::Write,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use hopaganda_proto::{
    DeviceId, firmware,
    managed::{Fingerprint, FirmwarePackage, MAX_ARCHIVE_BYTES, MAX_RELAY_IMAGE_BYTES},
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::error::{Error, Result};

#[derive(Clone, Debug, Serialize)]
pub struct Firmware {
    pub digest: String,
    pub kind: String,
    pub size: u32,
    pub model: String,
    pub version: String,
    /// The short build, the first four bytes of the ELF SHA-256 in hex, as relays and displays report it.
    pub build: Option<String>,
}

/// The short build of a relay image or display package, from the application descriptor. A display package keeps it in
/// its first compressed block.
pub fn firmware_build(bytes: &[u8]) -> Option<String> {
    let build = if bytes.starts_with(&firmware::MAGIC) {
        let header = firmware::Header::parse(bytes).ok()?;
        let start = header.header_bytes as usize;
        let first = bytes.get(start..start + header.stream_bytes(0) as usize)?;
        let image =
            miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(first, firmware::BLOCK_BYTES as usize).ok()?;
        firmware::app_build(&image)?
    } else {
        firmware::app_build(bytes)?
    };
    Some(hex::encode(&build[..4]))
}

/// Orders versions by their dotted numbers.
pub fn version_key(version: &str) -> Vec<u64> {
    let number = |part: &str| {
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().unwrap_or(0)
    };
    version.split('.').map(number).collect()
}

/// The file a policy following "latest" takes from `files`, newest upload first: the highest version of `kind`, the
/// newest upload among equal versions. Versions compare by their dotted numbers.
pub fn latest<'a>(files: &'a [Firmware], kind: &str) -> Option<&'a Firmware> {
    let key = |file: &Firmware| version_key(&file.version);
    files
        .iter()
        .filter(|file| file.kind == kind)
        .fold(None, |best: Option<&Firmware>, file| match best {
            Some(best) if key(best) >= key(file) => Some(best),
            _ => Some(file),
        })
}

pub fn firmware_info(bytes: &[u8]) -> Result<Firmware> {
    let (kind, model, version) = if bytes.starts_with(&firmware::MAGIC) {
        let header = firmware::Header::parse(bytes)?;
        if header.project != firmware::DISPLAY_PROJECT || header.package_bytes() != bytes.len() as u64 {
            return Err(Error::Invalid("display package project or length is invalid"));
        }
        ("display", header.model, header.version)
    } else {
        if bytes.len() > MAX_RELAY_IMAGE_BYTES as usize {
            return Err(hopaganda_proto::Error::TooLarge.into());
        }
        let (project, version) =
            firmware::app_descriptor(bytes).ok_or(Error::Invalid("relay image has no valid application descriptor"))?;
        // ESP32-S3 is chip ID 9 in the ESP image header, bytes 12–13, little endian.
        if project != "hopaganda-relay" || bytes.get(12..14) != Some(&[9, 0]) || bytes.len() < firmware::APP_BUILD_END {
            return Err(Error::Invalid("relay image must target hopaganda-relay on ESP32-S3"));
        }
        ("relay", "Wio-LR2021", version)
    };
    if ![model, version].iter().all(|text| !text.chars().any(char::is_control)) {
        return Err(Error::Invalid("firmware metadata contains control characters"));
    }
    Ok(Firmware {
        digest: hex::encode(Sha256::digest(bytes)),
        kind: kind.into(),
        size: u32::try_from(bytes.len())?,
        model: model.into(),
        version: version.into(),
        build: firmware_build(bytes),
    })
}

pub struct ArchiveMetadata {
    pub digest: String,
    pub firmware: Option<String>,
    pub schema: Option<u16>,
}

pub fn archive_metadata(id: DeviceId, bytes: &[u8], header: &str) -> Result<ArchiveMetadata> {
    if bytes.len() > MAX_ARCHIVE_BYTES {
        return Err(hopaganda_proto::Error::TooLarge.into());
    }
    let expected = header
        .strip_prefix("sha-256=:")
        .and_then(|value| value.strip_suffix(':'))
        .and_then(|base64| STANDARD.decode(base64).ok())
        .ok_or(Error::Invalid("invalid Content-Digest"))?;
    if expected.len() != 32 {
        return Err(Error::Invalid("invalid SHA-256 digest length"));
    }
    let actual = Sha256::digest(bytes);
    if !bool::from(actual.as_slice().ct_eq(&expected)) {
        return Err(Error::DigestMismatch);
    }
    let archive: hopaganda_proto::json::Strict =
        serde_json::from_slice(bytes).map_err(|_| Error::Invalid("backup is not a JSON archive"))?;
    let state = archive
        .0
        .get("state")
        .and_then(serde_json::Value::as_object)
        .ok_or(Error::Invalid("backup has no state.device"))?;
    let device = state
        .get("device")
        .and_then(serde_json::Value::as_str)
        .ok_or(Error::Invalid("backup has no state.device"))?;
    if device != id.to_string() {
        return Err(Error::IdentityMismatch);
    }
    let firmware = state
        .get("firmware")
        .and_then(serde_json::Value::as_str)
        .filter(|text| !text.is_empty() && text.len() <= 32 && !text.chars().any(char::is_control))
        .map(str::to_owned);
    let schema = state
        .get("schema")
        .and_then(serde_json::Value::as_u64)
        .and_then(|num| u16::try_from(num).ok());
    Ok(ArchiveMetadata {
        digest: hex::encode(actual),
        firmware,
        schema,
    })
}

pub fn fingerprint(path: &str) -> Result<Fingerprint> {
    if path.len() != 64 || !path.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(Error::NotFound);
    }
    let mut sha = [0; 32];
    hex::decode_to_slice(path, &mut sha).map_err(|_| Error::NotFound)?;
    Ok(Fingerprint(sha))
}

pub fn package(digest: &str, size: u32) -> Result<FirmwarePackage> {
    Ok(FirmwarePackage {
        sha256: fingerprint(digest)?,
        bytes: size,
    })
}

pub fn durable_blob(state_dir: &Path, category: &str, digest: &str, bytes: &[u8]) -> Result<PathBuf> {
    let dir = state_dir.join(category);
    DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
    File::open(state_dir)?.sync_all()?;
    let path = dir.join(digest);
    if !path.try_exists()? {
        let mut staging = tempfile::NamedTempFile::new_in(&dir)?;
        staging.write_all(bytes)?;
        staging.as_file().sync_all()?;
        staging.persist_noclobber(&path).map_err(|e| e.error)?;
    }
    // A previous attempt can have created the link before its directory sync completed.
    File::open(dir)?.sync_all()?;
    Ok(path)
}

pub fn parse_range(value: &str, size: u64) -> Option<(u64, u64)> {
    let (start, end) = value.strip_prefix("bytes=")?.split_once('-')?;
    let parse = |text: &str| {
        (!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
            .then(|| text.parse::<u64>().ok())
            .flatten()
    };
    let last = size.checked_sub(1)?;
    if start.is_empty() {
        let suffix = parse(end)?;
        return (suffix != 0).then_some((size.saturating_sub(suffix), last));
    }
    let start = parse(start)?;
    let end = if end.is_empty() { last } else { parse(end)?.min(last) };
    (start <= end).then_some((start, end))
}

pub fn read_blob(path: &Path, expected_size: u64) -> Result<File> {
    let file = fs::File::open(path)?;
    if file.metadata()?.len() != expected_size {
        return Err(Error::Unavailable);
    }
    Ok(file)
}
