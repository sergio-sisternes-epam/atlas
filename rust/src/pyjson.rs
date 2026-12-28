//! Byte-for-byte reimplementation of Python's `json.dumps` so `--json`
//! output, written JSON files and digests match the Python CLI.
//!
//! `serde_json` is built with `preserve_order`, so object key order is the
//! insertion order, exactly like a Python dict.

use serde_json::Value;
use std::fmt::Write;

#[derive(Clone, Copy, Debug)]
pub struct Opts {
    pub indent: Option<usize>,
    pub sort_keys: bool,
    pub ensure_ascii: bool,
    /// `separators=(",", ":")`
    pub compact: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            indent: None,
            sort_keys: false,
            ensure_ascii: true,
            compact: false,
        }
    }
}

impl Opts {
    pub fn indent(n: usize) -> Self {
        Opts {
            indent: Some(n),
            ..Default::default()
        }
    }
    pub fn sorted(mut self) -> Self {
        self.sort_keys = true;
        self
    }
    pub fn unicode(mut self) -> Self {
        self.ensure_ascii = false;
        self
    }
    pub fn compact(mut self) -> Self {
        self.compact = true;
        self
    }
}

/// Python `repr(float)`.
pub fn py_float_repr(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    crate::pyyaml_dump::float_repr(f)
}

fn write_str(out: &mut String, s: &str, ensure_ascii: bool) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c if ensure_ascii && (c as u32) > 0x7e => {
                let mut buf = [0u16; 2];
                for u in c.encode_utf16(&mut buf) {
                    let _ = write!(out, "\\u{:04x}", u);
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_num(out: &mut String, n: &serde_json::Number) {
    if let Some(i) = n.as_i64() {
        let _ = write!(out, "{i}");
    } else if let Some(u) = n.as_u64() {
        let _ = write!(out, "{u}");
    } else if let Some(f) = n.as_f64() {
        out.push_str(&py_float_repr(f));
    }
}

fn write_val(out: &mut String, v: &Value, o: &Opts, level: usize) {
    let (item_sep, key_sep) = if o.compact {
        (",", ":")
    } else if o.indent.is_some() {
        (",", ": ")
    } else {
        (", ", ": ")
    };
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => write_num(out, n),
        Value::String(s) => write_str(out, s, o.ensure_ascii),
        Value::Array(a) => {
            if a.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, item) in a.iter().enumerate() {
                if i > 0 {
                    out.push_str(item_sep);
                }
                if let Some(n) = o.indent {
                    out.push('\n');
                    out.push_str(&" ".repeat(n * (level + 1)));
                }
                write_val(out, item, o, level + 1);
            }
            if let Some(n) = o.indent {
                out.push('\n');
                out.push_str(&" ".repeat(n * level));
            }
            out.push(']');
        }
        Value::Object(m) => {
            if m.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            let mut keys: Vec<&String> = m.keys().collect();
            if o.sort_keys {
                keys.sort();
            }
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push_str(item_sep);
                }
                if let Some(n) = o.indent {
                    out.push('\n');
                    out.push_str(&" ".repeat(n * (level + 1)));
                }
                write_str(out, k, o.ensure_ascii);
                out.push_str(key_sep);
                write_val(out, &m[*k], o, level + 1);
            }
            if let Some(n) = o.indent {
                out.push('\n');
                out.push_str(&" ".repeat(n * level));
            }
            out.push('}');
        }
    }
}

pub fn dumps_with(v: &Value, o: &Opts) -> String {
    let mut out = String::new();
    write_val(&mut out, v, o, 0);
    out
}

/// `json.dumps(v)`
pub fn dumps(v: &Value) -> String {
    dumps_with(v, &Opts::default())
}

/// `json.dumps(v, indent=2)`
pub fn dumps2(v: &Value) -> String {
    dumps_with(v, &Opts::indent(2))
}

/// `json.dumps(v, sort_keys=True, separators=(",", ":"), ensure_ascii=False)`
pub fn dumps_canonical(v: &Value) -> String {
    dumps_with(v, &Opts::default().sorted().unicode().compact())
}

/// `json.dumps(v, separators=(",", ":"))`
pub fn dumps_compact(v: &Value) -> String {
    dumps_with(v, &Opts::default().compact())
}

/// Python `repr(str)`.
pub fn py_repr_str(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn float_repr_matches_python() {
        assert_eq!(py_float_repr(1.0), "1.0");
        assert_eq!(py_float_repr(0.1), "0.1");
        assert_eq!(py_float_repr(1e-5), "1e-05");
        assert_eq!(py_float_repr(0.0001), "0.0001");
        assert_eq!(py_float_repr(1e16), "1e+16");
        assert_eq!(py_float_repr(1234567890123456.0), "1234567890123456.0");
        assert_eq!(py_float_repr(-2.5e-7), "-2.5e-07");
        assert_eq!(py_float_repr(0.30000000000000004), "0.30000000000000004");
        assert_eq!(py_float_repr(2171434199828883.2), "2171434199828883.2");
    }

    #[test]
    fn dumps_matches_python_layout() {
        let v = json!({"b": [1, 2.0, {}], "a": "é\n", "c": []});
        assert_eq!(dumps(&v), r#"{"b": [1, 2.0, {}], "a": "\u00e9\n", "c": []}"#);
        assert_eq!(
            dumps2(&v),
            "{\n  \"b\": [\n    1,\n    2.0,\n    {}\n  ],\n  \"a\": \"\\u00e9\\n\",\n  \"c\": []\n}"
        );
        assert_eq!(dumps_canonical(&v), "{\"a\":\"é\\n\",\"b\":[1,2.0,{}],\"c\":[]}");
    }

    #[test]
    fn repr_str_matches_python() {
        assert_eq!(py_repr_str("a'b"), "\"a'b\"");
        assert_eq!(py_repr_str("ab"), "'ab'");
        assert_eq!(py_repr_str("a'\"b"), "'a\\'\"b'");
    }
}
