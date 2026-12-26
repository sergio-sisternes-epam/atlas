//! Port of `core/jsonutil.py` (strict JSON: no duplicate keys, no NaN /
//! Infinity) plus Python-flavoured error text helpers shared by commands.

use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use std::fmt;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct StrictJsonError(pub String);

impl fmt::Display for StrictJsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

struct StrictValue(Value);

impl<'de> de::Deserialize<'de> for StrictValue {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(StrictVisitor).map(StrictValue)
    }
}

struct StrictVisitor;

impl<'de> Visitor<'de> for StrictVisitor {
    type Value = Value;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }
    fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
        Ok(Value::from(v))
    }
    fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
        Ok(Value::from(v))
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Value, E> {
        serde_json::Number::from_f64(v)
            .map(Value::Number)
            .ok_or_else(|| E::custom("non-finite number"))
    }
    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(Value::String(v.to_string()))
    }
    fn visit_string<E>(self, v: String) -> Result<Value, E> {
        Ok(Value::String(v))
    }
    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_none<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut out = Vec::new();
        while let Some(StrictValue(v)) = seq.next_element()? {
            out.push(v);
        }
        Ok(Value::Array(out))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut out = Map::new();
        while let Some(k) = map.next_key::<String>()? {
            let StrictValue(v) = map.next_value()?;
            if out.contains_key(&k) {
                return Err(de::Error::custom(format!("__dup__{}", crate::pyjson::py_repr_str(&k))));
            }
            out.insert(k, v);
        }
        Ok(Value::Object(out))
    }
}

/// `json.loads(text)` without the strict checks (Python's lenient loader:
/// duplicate keys keep the last value).
pub fn loads(text: &str) -> Result<Value, StrictJsonError> {
    serde_json::from_str::<Value>(text).map_err(|e| StrictJsonError(py_json_error(&e, text)))
}

/// `loads_strict(text)`.
pub fn loads_strict(text: &str) -> Result<Value, StrictJsonError> {
    let mut de = serde_json::Deserializer::from_str(text);
    match <StrictValue as de::Deserialize>::deserialize(&mut de) {
        Ok(StrictValue(v)) => {
            de.end().map_err(|e| StrictJsonError(py_json_error(&e, text)))?;
            Ok(v)
        }
        Err(e) => {
            let msg = e.to_string();
            if let Some(rest) = msg.strip_prefix("__dup__") {
                let key = rest.split(" at line ").next().unwrap_or(rest);
                return Err(StrictJsonError(format!("duplicate key {key}")));
            }
            for c in ["NaN", "Infinity", "-Infinity"] {
                if json_has_constant(text, c) {
                    return Err(StrictJsonError(format!("non-standard constant '{c}'")));
                }
            }
            Err(StrictJsonError(py_json_error(&e, text)))
        }
    }
}

fn json_has_constant(text: &str, c: &str) -> bool {
    let mut in_str = false;
    let mut esc = false;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
        } else if b == b'"' {
            in_str = true;
        } else if bytes[i..].starts_with(c.as_bytes()) {
            return true;
        }
        i += 1;
    }
    false
}

/// Approximate Python `json.JSONDecodeError` text from a serde error.
pub fn py_json_error(e: &serde_json::Error, text: &str) -> String {
    let line = e.line();
    let col = e.column();
    let pos: usize = text
        .split_inclusive('\n')
        .take(line.saturating_sub(1))
        .map(|l| l.chars().count())
        .sum::<usize>()
        + col.saturating_sub(1);
    let what = match e.classify() {
        serde_json::error::Category::Eof => {
            if text.trim().is_empty() {
                "Expecting value"
            } else {
                "Expecting ',' delimiter"
            }
        }
        _ => {
            let m = e.to_string();
            if m.contains("key must be a string") {
                "Expecting property name enclosed in double quotes"
            } else if m.contains("trailing characters") {
                "Extra data"
            } else if m.contains("expected `:`") {
                "Expecting ':' delimiter"
            } else if m.contains("expected `,` or") {
                "Expecting ',' delimiter"
            } else {
                "Expecting value"
            }
        }
    };
    format!("{what}: line {line} column {col} (char {pos})")
}

/// `load_strict(path)`.
pub fn load_strict(path: &Path) -> Result<Value, StrictJsonError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| StrictJsonError(format!("cannot read {}: {}", path.display(), oserror(&e, path))))?;
    loads_strict(&text)
}

/// `str(OSError)` as Python renders it: `[Errno 2] No such file or directory: '/x'`.
pub fn oserror(e: &std::io::Error, path: &Path) -> String {
    let code = e.raw_os_error();
    let msg = match code {
        Some(1) => "Operation not permitted".to_string(),
        Some(2) => "No such file or directory".to_string(),
        Some(13) => "Permission denied".to_string(),
        Some(17) => "File exists".to_string(),
        Some(20) => "Not a directory".to_string(),
        Some(21) => "Is a directory".to_string(),
        Some(28) => "No space left on device".to_string(),
        Some(30) => "Read-only file system".to_string(),
        Some(39) | Some(66) => "Directory not empty".to_string(),
        _ => {
            let s = e.to_string();
            s.split(" (os error").next().unwrap_or(&s).to_string()
        }
    };
    match code {
        Some(c) => format!(
            "[Errno {c}] {msg}: {}",
            crate::pyjson::py_repr_str(&path.to_string_lossy())
        ),
        None => msg,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_rejects_duplicates_and_constants() {
        assert_eq!(loads_strict(r#"{"a": 1, "a": 2}"#).unwrap_err().0, "duplicate key 'a'");
        assert_eq!(
            loads_strict(r#"{"a": NaN}"#).unwrap_err().0,
            "non-standard constant 'NaN'"
        );
        assert!(loads_strict(r#"{"a": "NaN"}"#).is_ok());
        let v = loads_strict(r#"{"b": 1.0, "a": [1]}"#).unwrap();
        assert_eq!(crate::pyjson::dumps(&v), r#"{"b": 1.0, "a": [1]}"#);
    }

    #[test]
    fn strict_reports_unquoted_multibyte_text_instead_of_panicking() {
        for text in ["{\"a\": é}", "[1, ü]", "é", "{\"k\": \"v\", ☃: 1}"] {
            let err = loads_strict(text).unwrap_err().0;
            assert!(err.starts_with("Expecting "), "{text:?}: {err}");
        }
        assert_eq!(
            loads_strict("{\"é\": NaN}").unwrap_err().0,
            "non-standard constant 'NaN'"
        );
    }
}
