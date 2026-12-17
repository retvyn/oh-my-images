use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::ssrf::ends_with_ci;

pub const SECRET_MASK_SENTINEL: &str = "******";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldOption {
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldSchema {
    pub name: String,
    pub label: String,
    #[serde(rename = "type")]
    pub field_type: String,
    pub required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<FieldOption>>,
}

impl FieldSchema {
    #[inline]
    pub fn is_secret(&self) -> bool {
        self.field_type == "password" || is_driver_secret_key(&self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderSchema {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub name: String,
    pub description: String,
    pub fields: Vec<FieldSchema>,
}

pub fn parse_field_schemas(spec: &str) -> Vec<FieldSchema> {
    let nz = |s: &str| (!s.is_empty()).then(|| s.to_owned());
    spec.split(";;")
        .filter(|s| !s.is_empty())
        .map(|row| {
            let mut it = row.split('|');
            let mut n = || it.next().unwrap_or("");
            let (fl, name, label, ft, def, ph, desc, opts) =
                (n(), n(), n(), n(), n(), n(), n(), n());
            let default = (!def.is_empty()).then(|| {
                def.strip_prefix(':').map_or_else(
                    || Value::String(def.into()),
                    |j| serde_json::from_str(j).unwrap_or(Value::Null),
                )
            });
            let options = (!opts.is_empty()).then(|| {
                opts.split(';')
                    .filter_map(|p| p.split_once('='))
                    .map(|(l, v)| FieldOption {
                        label: l.into(),
                        value: v.into(),
                    })
                    .collect()
            });
            FieldSchema {
                name: name.into(),
                label: label.into(),
                field_type: ft.into(),
                required: fl == "r",
                default,
                placeholder: nz(ph),
                description: nz(desc),
                options,
            }
        })
        .collect()
}

#[inline]
fn has_ci(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len()
        && haystack
            .windows(needle.len())
            .any(|w| w.eq_ignore_ascii_case(needle))
}

#[inline]
pub fn is_driver_secret_key(key: &str) -> bool {
    let b = key.as_bytes();
    let public_key = key.eq_ignore_ascii_case("access_key_id")
        || key.eq_ignore_ascii_case("access_key")
        || key.eq_ignore_ascii_case("secret_id")
        || has_ci(b, b"public_key")
        || ends_with_ci(b, b"_url")
        || ends_with_ci(b, b"_endpoint");
    !public_key
        && [b"secret".as_slice(), b"password", b"token", b"key"]
            .iter()
            .any(|n| has_ci(b, n))
}

pub fn mask_options<F>(opts: &Map<String, Value>, is_secret: F) -> Map<String, Value>
where
    F: Fn(&str) -> bool,
{
    let mut out = opts.clone();
    for (k, v) in &mut out {
        if is_secret(k) && v.as_str().is_some_and(|s| !s.is_empty()) {
            *v = Value::String(SECRET_MASK_SENTINEL.into());
        }
    }
    out
}

pub fn merge_secrets<F>(
    existing: &Map<String, Value>,
    incoming: &Map<String, Value>,
    is_secret: F,
) -> Map<String, Value>
where
    F: Fn(&str) -> bool,
{
    let mut out = Map::new();
    for (k, v) in existing {
        if is_secret(k) {
            out.insert(k.clone(), v.clone());
        }
    }
    for (k, v) in incoming {
        let blank = v
            .as_str()
            .is_some_and(|s| s.is_empty() || s == SECRET_MASK_SENTINEL);
        let val = if is_secret(k) && blank {
            existing.get(k).unwrap_or(v)
        } else {
            v
        };
        out.insert(k.clone(), val.clone());
    }
    out
}
