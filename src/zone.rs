//! The server's time zone, from `TZ` or `/etc/localtime` as the C library reads them. Relays without a zone of their
//! own get its rule, and pages show times in it. Read once at start: restart Politburo after changing it.

use std::{fs, path::Path, sync::OnceLock};

use hopaganda_proto::settings::{valid_time_zone, zone_names};

const LOCALTIME: &str = "/etc/localtime";
const ZONEINFO: &str = "/usr/share/zoneinfo";

#[derive(Debug, Eq, PartialEq)]
pub struct Zone {
    /// As the tz database names it, for people and browsers.
    pub name: String,
    /// The POSIX rule for relays, empty for UTC.
    pub rule: String,
}

static SERVER: OnceLock<Zone> = OnceLock::new();
static UTC: Zone = Zone {
    name: String::new(),
    rule: String::new(),
};

/// The server's zone, or UTC while none was read.
pub fn server() -> &'static Zone {
    SERVER.get().unwrap_or(&UTC)
}

impl Zone {
    /// The zone's name, for pages.
    pub fn label(&self) -> &str {
        if self.name.is_empty() { "UTC" } else { &self.name }
    }
}

/// Read the server's zone and use it from now on.
pub fn load() -> &'static Zone {
    SERVER.get_or_init(|| {
        let variable = std::env::var("TZ").ok();
        read(variable.as_deref(), Path::new(LOCALTIME), Path::new(ZONEINFO)).unwrap_or_else(|| {
            tracing::warn!("The server's time zone could not be read; using UTC");
            named(String::new(), String::new())
        })
    })
}

fn read(variable: Option<&str>, localtime: &Path, zoneinfo: &Path) -> Option<Zone> {
    if let Some(text) = variable.map(|text| text.strip_prefix(':').unwrap_or(text)) {
        // Set but empty is UTC.
        if text.is_empty() {
            return Some(named(String::new(), String::new()));
        }
        // An absolute path replaces `zoneinfo`.
        let file = zoneinfo.join(text);
        return match file_rule(&file) {
            Some(rule) => Some(named(zone_name(&file).unwrap_or_default(), rule)),
            None => valid_time_zone(text).then(|| named(String::new(), text.to_owned())),
        };
    }
    if !localtime.exists() {
        return Some(named(String::new(), String::new()));
    }
    let target = fs::read_link(localtime).unwrap_or_default();
    Some(named(zone_name(&target).unwrap_or_default(), file_rule(localtime)?))
}

/// Without a name, as when `/etc/localtime` is a copy, any zone with the same rule serves.
fn named(name: String, rule: String) -> Zone {
    let rule = if rule == "UTC0" { String::new() } else { rule };
    let name = match (name.is_empty(), rule.is_empty()) {
        (false, _) => name,
        (true, true) => "UTC".to_owned(),
        (true, false) => zone_names(&rule).next().unwrap_or_default().to_owned(),
    };
    Zone { name, rule }
}

/// `Europe/Helsinki` from `../usr/share/zoneinfo/Europe/Helsinki`.
fn zone_name(path: &Path) -> Option<String> {
    let (_, name) = path.to_str()?.rsplit_once("zoneinfo/")?;
    Some(name.to_owned())
}

/// The rule for times after the last listed transition, which ends a TZif file from version 2 on (RFC 9636).
fn file_rule(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    if !bytes.starts_with(b"TZif") || *bytes.get(4)? < b'2' {
        return None;
    }
    let body = bytes.strip_suffix(b"\n")?;
    let start = body.iter().rposition(|&byte| byte == b'\n')? + 1;
    let rule = std::str::from_utf8(&body[start..]).ok()?;
    (!rule.is_empty() && valid_time_zone(rule)).then(|| rule.to_owned())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    const HELSINKI: &str = "EET-2EEST,M3.5.0/3,M10.5.0/4";

    fn zone(name: &str, rule: &str) -> Option<Zone> {
        Some(Zone {
            name: name.to_owned(),
            rule: rule.to_owned(),
        })
    }

    #[test]
    fn the_server_zone_is_read_as_the_c_library_does() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("zoneinfo");
        fs::create_dir_all(root.join("Europe")).unwrap();
        let file = |rule: &str| [b"TZif2 anything\n", rule.as_bytes(), b"\n"].concat();
        fs::write(root.join("Europe/Helsinki"), file(HELSINKI)).unwrap();
        fs::write(root.join("UTC"), file("UTC0")).unwrap();
        fs::write(root.join("old"), b"TZif\0 anything\nEET-2\n").unwrap();
        let at = |name: &str| dir.path().join(name);

        // The usual link, a copy without a name, UTC and a missing file.
        symlink(root.join("Europe/Helsinki"), at("link")).unwrap();
        assert_eq!(read(None, &at("link"), &root), zone("Europe/Helsinki", HELSINKI));
        fs::write(at("copy"), file(HELSINKI)).unwrap();
        let copy = read(None, &at("copy"), &root).unwrap();
        assert!(copy.rule == HELSINKI && zone_names(HELSINKI).any(|name| name == copy.name));
        symlink(root.join("UTC"), at("utc")).unwrap();
        assert_eq!(read(None, &at("utc"), &root), zone("UTC", ""));
        assert_eq!(read(None, &at("missing"), &root), zone("UTC", ""));
        // Files without a usable rule.
        for (name, bytes) in [
            ("text", b"EET-2\n".to_vec()),
            ("bad", file("nonsense")),
            ("none", file("")),
        ] {
            fs::write(at(name), bytes).unwrap();
            assert_eq!(read(None, &at(name), &root), None, "{name}");
        }
        assert_eq!(read(None, &root.join("old"), &root), None);

        // TZ comes first: a name, a path, a rule or nothing.
        let link = at("utc");
        for text in ["Europe/Helsinki", ":Europe/Helsinki"] {
            assert_eq!(read(Some(text), &link, &root), zone("Europe/Helsinki", HELSINKI));
        }
        let path = root.join("Europe/Helsinki");
        assert_eq!(read(path.to_str(), &link, &root), zone("Europe/Helsinki", HELSINKI));
        assert_eq!(read(Some("EST5"), &link, &root).unwrap().rule, "EST5");
        assert_eq!(read(Some(""), &at("link"), &root), zone("UTC", ""));
        assert_eq!(read(Some("Europe/Nowhere"), &link, &root), None);
    }
}
