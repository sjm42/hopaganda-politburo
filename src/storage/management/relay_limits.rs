// SPDX-License-Identifier: MIT
//! Validation compatible with the relay's settings parser.
use std::net::Ipv4Addr;

use hopaganda_proto::{
    managed::{Validate, WifiProfile},
    settings::PASSWORD_BYTES,
};

pub(super) fn wifi_error(profile: &WifiProfile) -> Option<&'static str> {
    if profile.enterprise() {
        if profile.server_domain.is_empty() || !profile.ca.contains("-----BEGIN CERTIFICATE-----") {
            return Some("Enterprise Wi-Fi needs a RADIUS server name or address and a PEM CA certificate.");
        }
    } else if !PASSWORD_BYTES.contains(&profile.password.len())
        || !profile.identity.is_empty()
        || !profile.server_domain.is_empty()
    {
        return Some("WPA-Personal requires an 8–63 byte passphrase and empty Enterprise identity and server fields.");
    }
    if profile.ca.contains('\0') {
        return Some("Wi-Fi CA text must contain no NUL bytes.");
    }
    let addresses = [&profile.address, &profile.mask, &profile.gateway, &profile.dns];
    if addresses.iter().any(|value| !value.is_empty()) {
        let valid = addresses.iter().all(|value| {
            value
                .parse::<Ipv4Addr>()
                .is_ok_and(|ip| !ip.is_unspecified() && !ip.is_multicast())
        });
        let mask = profile.mask.parse::<Ipv4Addr>().is_ok_and(|mask| {
            let bits = u32::from(mask);
            bits.leading_ones() + bits.trailing_zeros() == 32
        });
        if !valid || !mask {
            return Some("Fixed IPv4 requires address, subnet mask, gateway and DNS, with a contiguous subnet mask.");
        }
    }
    profile
        .validate()
        .err()
        .map(|_| "Check Wi-Fi network names, credentials and Enterprise fields against the profile limits.")
}

// Match the grammar in hopaganda-relay's timezone::Zone::parse. Only validation is needed here.
pub(super) fn valid_time_zone(text: &str) -> bool {
    if text.is_empty() {
        return true;
    }
    if text.len() > 64 || !text.bytes().all(|b| b.is_ascii_graphic()) {
        return false;
    }
    let mut parser = ZoneParser(text.as_bytes());
    parser.zone().is_some() && parser.0.is_empty()
}

struct ZoneParser<'a>(&'a [u8]);

impl ZoneParser<'_> {
    fn zone(&mut self) -> Option<()> {
        self.name()?;
        self.offset()?;
        if self.0.is_empty() {
            return Some(());
        }
        self.name()?;
        if self.0.first().is_some_and(|&byte| byte != b',') {
            self.offset()?;
        }
        if self.0.is_empty() {
            return Some(());
        }
        self.expect(b',')?;
        self.rule()?;
        self.expect(b',')?;
        self.rule()
    }

    fn name(&mut self) -> Option<()> {
        let len = if self.0.starts_with(b"<") {
            self.expect(b'<')?;
            let len = self.0.iter().position(|&b| b == b'>')?;
            self.0 = &self.0[len + 1..];
            len
        } else {
            let len = self.0.iter().take_while(|b| b.is_ascii_alphabetic()).count();
            self.0 = &self.0[len..];
            len
        };
        (len >= 3).then_some(())
    }

    fn offset(&mut self) -> Option<i32> {
        if self.0.starts_with(b"-") || self.0.starts_with(b"+") {
            self.0 = &self.0[1..];
        }
        let mut seconds = self.number()? * 3600;
        for scale in [60, 1] {
            if self.expect(b':').is_none() {
                break;
            }
            let part = self.number()?;
            if part > 59 {
                return None;
            }
            seconds += part * scale;
        }
        Some(seconds)
    }

    fn rule(&mut self) -> Option<()> {
        let valid = match self.0.first()? {
            b'J' => {
                self.expect(b'J')?;
                (1..=365).contains(&self.number()?)
            }
            b'M' => {
                self.expect(b'M')?;
                let month = self.number()?;
                self.expect(b'.')?;
                let week = self.number()?;
                self.expect(b'.')?;
                let day = self.number()?;
                (1..=12).contains(&month) && (1..=5).contains(&week) && day <= 6
            }
            _ => self.number()? <= 365,
        };
        if !valid || self.expect(b'/').is_some() && self.offset()? > 167 * 3600 {
            return None;
        }
        Some(())
    }

    fn expect(&mut self, byte: u8) -> Option<()> {
        let (&first, rest) = self.0.split_first()?;
        if first != byte {
            return None;
        }
        self.0 = rest;
        Some(())
    }

    fn number(&mut self) -> Option<i32> {
        let len = self.0.iter().take(4).take_while(|b| b.is_ascii_digit()).count();
        let (digits, rest) = self.0.split_at(len);
        self.0 = rest;
        std::str::from_utf8(digits).ok()?.parse().ok()
    }
}
