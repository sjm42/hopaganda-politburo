// SPDX-License-Identifier: MIT
//! Gzip the operator UI's text assets and page templates once at build time, as the relay and display firmware do.
//! The logo is a PNG and already compressed.

use std::{env, fs, io::Write, path::Path};

use flate2::{Compression, write::GzEncoder};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = env::var("OUT_DIR")?;
    for (source, name) in [
        ("templates/content.js", "content.js.gz"),
        ("templates/live.js", "live.js.gz"),
        ("templates/operator.css", "operator.css.gz"),
        ("images/favicon.svg", "favicon.svg.gz"),
        ("templates/base.html", "base.html.gz"),
        ("templates/login.html", "login.html.gz"),
        ("templates/manage.html", "manage.html.gz"),
        ("templates/relay.html", "relay.html.gz"),
        ("templates/firmware.html", "firmware.html.gz"),
        ("templates/content.html", "content.html.gz"),
        ("templates/content-edit.html", "content-edit.html.gz"),
        ("templates/fleet.html", "fleet.html.gz"),
        ("templates/sites.html", "sites.html.gz"),
        ("templates/display-status.html", "display-status.html.gz"),
        ("templates/firmware-rollout.html", "firmware-rollout.html.gz"),
    ] {
        println!("cargo:rerun-if-changed={source}");
        let mut gzip = GzEncoder::new(Vec::new(), Compression::best());
        gzip.write_all(&fs::read(source)?)?;
        fs::write(Path::new(&out).join(name), gzip.finish()?)?;
    }
    Ok(())
}
