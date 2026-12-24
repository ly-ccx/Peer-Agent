//! Lenient serde deserializers for wire responses so explicit `null`, float/int
//! mismatches, stringified scalars, or `null` collection elements never crash
//! an entire typed RPC response decode.
//!
//! Security-sensitive authorization/permission structs and request validators
//! must NOT opt into these helpers blindly; use them on read/projection DTOs.

use serde::{Deserialize, Deserializer};
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(untagged)]
enum MaybeValid<T> {
    Valid(T),
    Invalid(serde::de::IgnoredAny),
}

impl<T> MaybeValid<T> {
    fn value(self) -> Option<T> {
        match self {
            Self::Valid(value) => Some(value),
            Self::Invalid(_) => {
                #[cfg(debug_assertions)]
                if std::env::var_os("PEER_CONTRACT_TRACE").is_some() {
                    eprintln!(
                        "ignored malformed field of type {}",
                        std::any::type_name::<T>()
                    );
                }
                None
            }
        }
    }
}

pub(crate) fn ignore<'de, D: Deserializer<'de>>(d: D) -> Result<(), D::Error> {
    serde::de::IgnoredAny::deserialize(d).map(drop)
}

/// Converts explicit JSON `null` (or omitted field via `#[serde(default)]`) to `T::default()`.
pub fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(MaybeValid::<Option<T>>::deserialize(deserializer)?
        .value()
        .flatten()
        .unwrap_or_default())
}

fn format_finite_f64(f: f64) -> String {
    if f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
        (f as i64).to_string()
    } else {
        f.to_string()
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Stringish {
    Text(String),
    Bool(bool),
    Int(i64),
    Uint(u64),
    Float(f64),
    Ignored(serde::de::IgnoredAny),
}

impl Stringish {
    fn into_string(self) -> Option<String> {
        match self {
            Self::Ignored(_) => None,
            Self::Text(s) => Some(s),
            Self::Bool(b) => Some(b.to_string()),
            Self::Int(i) => Some(i.to_string()),
            Self::Uint(u) => Some(u.to_string()),
            Self::Float(f) => f.is_finite().then(|| format_finite_f64(f)),
        }
    }
}

/// Accepts `null` (`""`), string, number, or boolean and returns a `String`.
pub fn null_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(opt_lenient_string(deserializer)?.unwrap_or_default())
}

/// Accepts `null` (`None`), string, number, or boolean and returns `Option<String>`.
pub fn opt_lenient_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<Stringish>::deserialize(deserializer)?.and_then(Stringish::into_string))
}

/// Alias for timestamp fields encoded as ISO strings, epoch ints, floats, or `null`.
pub fn lenient_timestamp_str<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    opt_lenient_string(deserializer)
}

/// Accepts `null` (`Vec::new()`) or a sequence, skipping any `null` elements.
pub fn null_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(opt_null_vec(deserializer)?.unwrap_or_default())
}

/// Accepts `null` (`None`) or a sequence, skipping any `null` elements.
pub fn opt_null_vec<'de, D, T>(deserializer: D) -> Result<Option<Vec<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(
        MaybeValid::<Vec<MaybeValid<Option<T>>>>::deserialize(deserializer)?
            .value()
            .map(|items| {
                items
                    .into_iter()
                    .filter_map(MaybeValid::value)
                    .flatten()
                    .collect()
            }),
    )
}

/// Accepts `null` (`Vec::new()`) or an array of string/number/bool/null, dropping nulls.
pub fn null_vec_string<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(opt_null_vec_string(deserializer)?.unwrap_or_default())
}

/// Accepts `null` (`None`) or an array of string/number/bool/null, dropping nulls.
pub fn opt_null_vec_string<'de, D>(deserializer: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(
        MaybeValid::<Vec<Option<Stringish>>>::deserialize(deserializer)?
            .value()
            .map(|items| {
                items
                    .into_iter()
                    .flatten()
                    .filter_map(Stringish::into_string)
                    .collect()
            }),
    )
}

/// Accepts `null` (`BTreeMap::new()`) or an object, dropping entries with `null` values.
pub fn null_map<'de, D, V>(deserializer: D) -> Result<BTreeMap<String, V>, D::Error>
where
    V: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(opt_null_map(deserializer)?.unwrap_or_default())
}

/// Accepts `null` (`None`) or an object, dropping entries with `null` values.
pub fn opt_null_map<'de, D, V>(deserializer: D) -> Result<Option<BTreeMap<String, V>>, D::Error>
where
    V: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(
        MaybeValid::<BTreeMap<String, MaybeValid<Option<V>>>>::deserialize(deserializer)?
            .value()
            .map(|entries| {
                entries
                    .into_iter()
                    .filter_map(|(k, v)| v.value().flatten().map(|item| (k, item)))
                    .collect()
            }),
    )
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Boolish {
    Bool(bool),
    Int(i64),
    Uint(u64),
    Float(f64),
    Text(String),
    Ignored(serde::de::IgnoredAny),
}

/// Accepts `null` (`false`), booleans, numbers (`!= 0`), and `"true"/"1"/"yes"/"false"/"0"/"no"`.
pub fn lenient_bool<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(opt_lenient_bool(deserializer)?.unwrap_or(false))
}

/// Accepts `null` (`None`), booleans, numbers (`!= 0`), and `"true"/"1"/"yes"/"false"/"0"/"no"`.
pub fn opt_lenient_bool<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    match Option::<Boolish>::deserialize(deserializer)? {
        None | Some(Boolish::Ignored(_)) => Ok(None),
        Some(Boolish::Bool(b)) => Ok(Some(b)),
        Some(Boolish::Int(i)) => Ok(Some(i != 0)),
        Some(Boolish::Uint(u)) => Ok(Some(u != 0)),
        Some(Boolish::Float(f)) => Ok(f.is_finite().then_some(f != 0.0)),
        Some(Boolish::Text(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Ok(Some(true)),
            "false" | "0" | "no" | "off" | "" => Ok(Some(false)),
            _ => Ok(None),
        },
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Numberish {
    Uint(u64),
    Int(i64),
    Float(f64),
    Text(String),
    Ignored(serde::de::IgnoredAny),
}

/// Accepts `null` (`0`), integer, non-negative finite float, or numeric string as `u64`.
pub fn lenient_u64<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(opt_lenient_u64(deserializer)?.unwrap_or(0))
}

/// Accepts `null` (`None`), integer, non-negative finite float, or numeric string as `Option<u64>`.
pub fn opt_lenient_u64<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    match Option::<Numberish>::deserialize(deserializer)? {
        None | Some(Numberish::Ignored(_)) => Ok(None),
        Some(Numberish::Uint(u)) => Ok(Some(u)),
        Some(Numberish::Int(i)) => Ok(u64::try_from(i).ok()),
        Some(Numberish::Float(f)) => {
            Ok((f.is_finite() && f >= 0.0 && f < u64::MAX as f64).then_some(f.round() as u64))
        }
        Some(Numberish::Text(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            if let Ok(u) = trimmed.parse::<u64>() {
                return Ok(Some(u));
            }
            if let Ok(f) = trimmed.parse::<f64>()
                && f.is_finite()
                && f >= 0.0
                && f < u64::MAX as f64
            {
                return Ok(Some(f.round() as u64));
            }
            Ok(None)
        }
    }
}

/// Accepts `null` (`0`), integer, finite float, or numeric string as `i64`.
pub fn lenient_i64<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(opt_lenient_i64(deserializer)?.unwrap_or(0))
}

/// Accepts `null` (`None`), integer, finite float, or numeric string as `Option<i64>`.
pub fn opt_lenient_i64<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    match Option::<Numberish>::deserialize(deserializer)? {
        None | Some(Numberish::Ignored(_)) => Ok(None),
        Some(Numberish::Int(i)) => Ok(Some(i)),
        Some(Numberish::Uint(u)) => Ok(i64::try_from(u).ok()),
        Some(Numberish::Float(f)) => Ok((f.is_finite()
            && f >= i64::MIN as f64
            && f < i64::MAX as f64)
            .then_some(f.round() as i64)),
        Some(Numberish::Text(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            if let Ok(i) = trimmed.parse::<i64>() {
                return Ok(Some(i));
            }
            if let Ok(f) = trimmed.parse::<f64>()
                && f.is_finite()
                && f >= i64::MIN as f64
                && f < i64::MAX as f64
            {
                return Ok(Some(f.round() as i64));
            }
            Ok(None)
        }
    }
}

/// Accepts `null` (`0.0`), integer, float, or numeric string as `f64`.
pub fn lenient_f64<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(opt_lenient_f64(deserializer)?.unwrap_or(0.0))
}

fn parse_f64_item<E: serde::de::Error>(item: Numberish) -> Result<Option<f64>, E> {
    match item {
        Numberish::Ignored(_) => Ok(None),
        Numberish::Float(f) => Ok(f.is_finite().then_some(f)),
        Numberish::Int(i) => Ok(Some(i as f64)),
        Numberish::Uint(u) => Ok(Some(u as f64)),
        Numberish::Text(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            match trimmed.parse::<f64>() {
                Ok(f) if f.is_finite() => Ok(Some(f)),
                _ => Ok(None),
            }
        }
    }
}

/// Accepts `null` (`None`), integer, float, or numeric string as `Option<f64>`.
pub fn opt_lenient_f64<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    match Option::<Numberish>::deserialize(deserializer)? {
        None => Ok(None),
        Some(item) => parse_f64_item(item),
    }
}

/// Accepts `null` (`None`) or an array of numbers/numeric strings/null, dropping nulls.
pub fn opt_lenient_vec_f64<'de, D>(deserializer: D) -> Result<Option<Vec<f64>>, D::Error>
where
    D: Deserializer<'de>,
{
    let Some(items) = MaybeValid::<Vec<Option<Numberish>>>::deserialize(deserializer)?.value()
    else {
        return Ok(None);
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items.into_iter().flatten() {
        if let Some(f) = parse_f64_item(item)? {
            out.push(f);
        }
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[derive(Debug, Default, PartialEq, Deserialize)]
    struct Sample {
        #[serde(default, deserialize_with = "null_string")]
        s: String,
        #[serde(default, deserialize_with = "null_vec_string")]
        vs: Vec<String>,
        #[serde(default, deserialize_with = "opt_null_map")]
        m: Option<BTreeMap<String, String>>,
        #[serde(default, deserialize_with = "opt_lenient_bool")]
        b: Option<bool>,
        #[serde(default, deserialize_with = "opt_lenient_u64")]
        u: Option<u64>,
        #[serde(default, deserialize_with = "opt_lenient_i64")]
        i: Option<i64>,
        #[serde(default, deserialize_with = "opt_lenient_f64")]
        f: Option<f64>,
        #[serde(default, deserialize_with = "lenient_timestamp_str")]
        ts: Option<String>,
    }

    #[test]
    fn lenient_helpers_handle_explicit_nulls_and_legacy_scalars() {
        let parsed: Sample = serde_json::from_value(json!({
            "s": null,
            "vs": [null, "a", 42, true],
            "m": {"ok": "v", "drop": null},
            "b": "true",
            "u": 128000.0,
            "i": "-7",
            "f": "0.85",
            "ts": 1798102800000.0
        }))
        .unwrap();
        assert_eq!(parsed.s, "");
        assert_eq!(parsed.vs, vec!["a", "42", "true"]);
        assert_eq!(
            parsed.m,
            Some(BTreeMap::from([("ok".to_owned(), "v".to_owned())]))
        );
        assert_eq!(parsed.b, Some(true));
        assert_eq!(parsed.u, Some(128000));
        assert_eq!(parsed.i, Some(-7));
        assert_eq!(parsed.f, Some(0.85));
        assert_eq!(parsed.ts.as_deref(), Some("1798102800000"));
    }
}

#[cfg(test)]
pub(crate) const SHAPES: &[&str] = &[
    "null",
    "true",
    "false",
    "-42",
    "42",
    "3.14",
    r#""abc""#,
    r#"[1,"x",null,{"k":2}]"#,
    r#"{"nested":[1,true,null]}"#,
    "18446744073709551615",
    "1e100",
];

#[test]
fn tolerant_fields_are_total_and_isolate_bad_entries() {
    for raw in SHAPES {
        macro_rules! check { ($($f:ident),* $(,)?) => { $(assert!($f(&mut serde_json::Deserializer::from_str(raw)).is_ok(), "{} {}",stringify!($f),raw);)* } }
        check!(
            null_string,
            opt_lenient_string,
            lenient_timestamp_str,
            null_vec_string,
            opt_null_vec_string,
            lenient_bool,
            opt_lenient_bool,
            lenient_u64,
            opt_lenient_u64,
            lenient_i64,
            opt_lenient_i64,
            lenient_f64,
            opt_lenient_f64,
            opt_lenient_vec_f64,
        );
        macro_rules! generic { ($($f:ident),* $(,)?) => { $(assert!($f::<_,String>(&mut serde_json::Deserializer::from_str(raw)).is_ok());)* } }
        generic!(null_default, null_vec, opt_null_vec, null_map, opt_null_map);
    }
    assert_eq!(
        null_vec::<_, String>(&mut serde_json::Deserializer::from_str(
            r#"["a",{},12,"b"]"#
        ))
        .unwrap(),
        ["a", "b"]
    );
    assert_eq!(
        null_map::<_, String>(&mut serde_json::Deserializer::from_str(
            r#"{"a":"good","b":123,"c":[]}"#
        ))
        .unwrap()
        .len(),
        1
    );
}
