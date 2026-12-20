use hopaganda_proto::{Content, DeviceId, Message, Operation, Target, encode, json};
use hopaganda_render::{Branding, Document, Profile, Rendered, render};
use serde::{Deserialize, Deserializer};

use crate::error::{Error, Result};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Submission {
    pub name: String,
    operation: Kind,
    #[serde(default, deserialize_with = "present")]
    template_id: Option<u16>,
    #[serde(default, deserialize_with = "present")]
    template_revision: Option<u16>,
    #[serde(default, deserialize_with = "present")]
    values: Option<json::Strict>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Set,
    Blank,
    RemoveOverride,
}

// A control operation omits the template fields. A present null still counts as a supplied field.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(field: D) -> std::result::Result<Option<T>, D::Error> {
    T::deserialize(field).map(Some)
}

impl Submission {
    pub fn into_parts(self) -> Result<(String, Operation<'static>)> {
        let name = self.name.trim();
        if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
            return Err(Error::Invalid(
                "name must have 1–128 UTF-8 bytes and no control characters",
            ));
        }
        let operation = match (self.operation, self.template_id, self.template_revision, self.values) {
            (Kind::Set, Some(id), Some(revision), Some(values)) => json::operation(id, revision, values.0)?,
            (Kind::Blank, None, None, None) => Operation::Blank,
            (Kind::RemoveOverride, None, None, None) => Operation::RemoveOverride,
            (Kind::Set, ..) => return Err(Error::Invalid("set requires template_id, template_revision and values")),
            _ => return Err(Error::Invalid("control operations omit template fields and values")),
        };
        Ok((name.into(), operation))
    }
}

pub fn payload(id: DeviceId, revision: i64, issued_ms: i64, operation: &Operation<'_>) -> Result<Vec<u8>> {
    Ok(encode(&Message::Content(Content {
        target: Target::Relay(id),
        revision: u64::try_from(revision)?,
        issued_at: Some(u64::try_from(issued_ms / 1000)?),
        operation: operation.clone(),
    }))?)
}

pub fn render_operation(operation: &Operation<'_>) -> Result<Option<Rendered>> {
    Ok(Document::with_operation(operation, |document| {
        document
            .map(|doc| render(&doc, &Profile::e1002(), &Branding::built_in()))
            .transpose()
    })?)
}

pub struct IfMatch(Vec<String>);

impl IfMatch {
    pub fn parse(mut input: &str) -> Result<Self> {
        let invalid = Error::Invalid("If-Match must contain quoted entity tags");
        let mut tags = Vec::new();
        loop {
            let item = input.trim_start_matches([' ', '\t']);
            let (weak, item) = item.strip_prefix("W/").map_or((false, item), |tag| (true, tag));
            let (tag, rest) = item
                .strip_prefix('"')
                .and_then(|quoted| quoted.split_once('"'))
                .ok_or(Error::Invalid("If-Match must contain quoted entity tags"))?;
            if !tag.bytes().all(|byte| matches!(byte, 0x21 | 0x23..=0x7e)) {
                return Err(invalid);
            }
            if !weak {
                tags.push(format!("\"{tag}\""));
            }
            let rest = rest.trim_start_matches([' ', '\t']);
            if rest.is_empty() {
                return Ok(Self(tags));
            }
            input = rest.strip_prefix(',').ok_or(Error::Invalid("invalid If-Match list"))?;
        }
    }

    pub fn matches(&self, current: &str) -> bool {
        self.0.iter().any(|tag| tag == current)
    }
}
