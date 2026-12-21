// SPDX-License-Identifier: MIT
//! Gzip the operator UI's text assets once at build time, as the relay and display firmware do. The logo is a PNG and
//! already compressed. Page templates are compiled by Askama.

use std::{env, fs, io::Write, path::Path};

use flate2::{Compression, write::GzEncoder};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = env::var("OUT_DIR")?;
    for (source, name) in [
        ("templates/content.js", "content.js.gz"),
        ("templates/live.js", "live.js.gz"),
        ("templates/operator.css", "operator.css.gz"),
        ("images/favicon.svg", "favicon.svg.gz"),
    ] {
        println!("cargo:rerun-if-changed={source}");
        let mut gzip = GzEncoder::new(Vec::new(), Compression::best());
        gzip.write_all(&fs::read(source)?)?;
        fs::write(Path::new(&out).join(name), gzip.finish()?)?;
    }
    Ok(())
}
