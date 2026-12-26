//! PyYAML `SafeLoader`-compatible loading on top of `yaml-rust2`'s event
//! parser. Scalars are resolved with YAML 1.1 implicit resolvers (as PyYAML
//! does), not yaml-rust2's YAML 1.2 core schema, so `yes`, `0o17`, `1_000`
//! and `2024-01-01` mean the same thing to both CLIs.

use regex::Regex;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::OnceLock;
use yaml_rust2::parser::{Event, Parser, Tag};
use yaml_rust2::scanner::TScalarStyle;

#[derive(Clone, Debug, PartialEq)]
pub enum YVal {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    /// A resolved timestamp, stored as Python's `str()` of the date/datetime.
    Timestamp(String),
    Seq(Vec<YVal>),
    Map(Vec<(YVal, YVal)>),
}

#[derive(Clone, Copy, Debug)]
pub struct LoadOpts {
    /// YAML 1.1 bool resolver (`yes`/`no`/`on`/`off`...). PyYAML default on.
    pub bools: bool,
    /// YAML 1.1 timestamp resolver. PyYAML default on.
    pub timestamps: bool,
    /// Reject aliases, merge keys and local `!` tags (SCHEMA 2.0 frontmatter).
    pub strict: bool,
    /// Reject duplicate mapping keys.
    pub unique_keys: bool,
    pub max_events: Option<usize>,
    /// Reject collections nested deeper than this while parsing (SCHEMA 2.0 event scan).
    pub max_depth: Option<usize>,
}

impl Default for LoadOpts {
    fn default() -> Self {
        LoadOpts {
            bools: true,
            timestamps: true,
            strict: false,
            unique_keys: false,
            max_events: None,
            max_depth: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct YamlError(pub String);

impl std::fmt::Display for YamlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// PyYAML's `str(MarkedYAMLError)` puts the context ("while parsing a flow
/// sequence") on its own first line, before the problem.
fn scan_error_text(msg: &str) -> String {
    match msg.split_once(", ") {
        Some((context, problem)) if context.starts_with("while ") => format!("{context}\n{problem}"),
        _ => msg.to_string(),
    }
}

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).unwrap())
}

static BOOL_RE: OnceLock<Regex> = OnceLock::new();
static INT_RE: OnceLock<Regex> = OnceLock::new();
static FLOAT_RE: OnceLock<Regex> = OnceLock::new();
static NULL_RE: OnceLock<Regex> = OnceLock::new();
static TS_RE: OnceLock<Regex> = OnceLock::new();

fn parse_int(s: &str) -> Option<i64> {
    let v = s.replace('_', "");
    let (sign, body) = match v.strip_prefix('-') {
        Some(b) => (-1i64, b.to_string()),
        None => (1i64, v.strip_prefix('+').unwrap_or(&v).to_string()),
    };
    if body == "0" {
        return Some(0);
    }
    let n = if let Some(b) = body.strip_prefix("0b") {
        i64::from_str_radix(b, 2).ok()?
    } else if let Some(h) = body.strip_prefix("0x") {
        i64::from_str_radix(h, 16).ok()?
    } else if let Some(o) = body.strip_prefix('0') {
        i64::from_str_radix(o, 8).ok()?
    } else if body.contains(':') {
        let mut acc = 0i64;
        for part in body.split(':') {
            acc = acc.checked_mul(60)?.checked_add(part.parse::<i64>().ok()?)?;
        }
        acc
    } else {
        body.parse::<i64>().ok()?
    };
    Some(sign * n)
}

fn parse_float(s: &str) -> Option<f64> {
    let v = s.replace('_', "").to_lowercase();
    let (sign, body) = match v.strip_prefix('-') {
        Some(b) => (-1.0, b.to_string()),
        None => (1.0, v.strip_prefix('+').unwrap_or(&v).to_string()),
    };
    if body == ".inf" {
        return Some(sign * f64::INFINITY);
    }
    if body == ".nan" {
        return Some(f64::NAN);
    }
    if body.contains(':') {
        let mut acc = 0.0f64;
        for part in body.split(':') {
            acc = acc * 60.0 + part.parse::<f64>().ok()?;
        }
        return Some(sign * acc);
    }
    body.parse::<f64>().ok().map(|f| sign * f)
}

fn timestamp_str(caps: &regex::Captures) -> String {
    let y = &caps["y"];
    let mo: u32 = caps["mo"].parse().unwrap_or(0);
    let d: u32 = caps["d"].parse().unwrap_or(0);
    let date = format!("{y}-{mo:02}-{d:02}");
    let Some(h) = caps.name("h") else {
        return date;
    };
    let h: u32 = h.as_str().parse().unwrap_or(0);
    let mi = &caps["mi"];
    let sec = &caps["s"];
    let mut out = format!("{date} {h:02}:{mi}:{sec}");
    if let Some(f) = caps.name("f") {
        let mut frac = f.as_str().to_string();
        frac.truncate(6);
        while frac.len() < 6 {
            frac.push('0');
        }
        if frac != "000000" {
            out.push('.');
            out.push_str(&frac);
        }
    }
    if let Some(tz) = caps.name("tz") {
        let tz = tz.as_str();
        if tz == "Z" {
            out.push_str("+00:00");
        } else {
            let sign = &tz[..1];
            let rest: Vec<&str> = tz[1..].split(':').collect();
            let th: u32 = rest[0].parse().unwrap_or(0);
            let tm: u32 = rest.get(1).and_then(|m| m.parse().ok()).unwrap_or(0);
            out.push_str(&format!("{sign}{th:02}:{tm:02}"));
        }
    }
    out
}

/// PyYAML implicit resolution of a plain scalar.
pub fn resolve_plain(s: &str, opts: &LoadOpts) -> YVal {
    if re(&NULL_RE, r"^(?:~|null|Null|NULL|)$").is_match(s) {
        return YVal::Null;
    }
    if opts.bools
        && re(
            &BOOL_RE,
            r"^(?:yes|Yes|YES|no|No|NO|true|True|TRUE|false|False|FALSE|on|On|ON|off|Off|OFF)$",
        )
        .is_match(s)
    {
        return YVal::Bool(matches!(s.to_lowercase().as_str(), "yes" | "true" | "on"));
    }
    if re(
        &INT_RE,
        r"^(?:[-+]?0b[0-1_]+|[-+]?0[0-7_]+|[-+]?(?:0|[1-9][0-9_]*)|[-+]?0x[0-9a-fA-F_]+|[-+]?[1-9][0-9_]*(?::[0-5]?[0-9])+)$",
    )
    .is_match(s)
        && let Some(i) = parse_int(s)
    {
        return YVal::Int(i);
    }
    if re(
        &FLOAT_RE,
        r"^(?:[-+]?(?:[0-9][0-9_]*)\.[0-9_]*(?:[eE][-+][0-9]+)?|\.[0-9][0-9_]*(?:[eE][-+][0-9]+)?|[-+]?[0-9][0-9_]*(?::[0-5]?[0-9])+\.[0-9_]*|[-+]?\.(?:inf|Inf|INF)|\.(?:nan|NaN|NAN))$",
    )
    .is_match(s)
        && let Some(f) = parse_float(s)
    {
        return YVal::Float(f);
    }
    if opts.timestamps
        && let Some(c) = re(
            &TS_RE,
            r"^(?P<y>[0-9]{4})-(?P<mo>[0-9]{1,2})-(?P<d>[0-9]{1,2})(?:(?:[Tt]|[ \t]+)(?P<h>[0-9]{1,2}):(?P<mi>[0-9]{2}):(?P<s>[0-9]{2})(?:\.(?P<f>[0-9]*))?(?:[ \t]*(?P<tz>Z|[-+][0-9]{1,2}(?::[0-9]{2})?))?)?$",
        )
        .captures(s)
    {
        // A date-only timestamp must be the strict YYYY-MM-DD form.
        if c.name("h").is_some() || (c["mo"].len() == 2 && c["d"].len() == 2) {
            return YVal::Timestamp(timestamp_str(&c));
        }
    }
    YVal::Str(s.to_string())
}

fn tag_name(t: &Tag) -> String {
    if t.handle == "!!" || t.handle == "tag:yaml.org,2002:" {
        format!("tag:yaml.org,2002:{}", t.suffix)
    } else {
        format!("{}{}", t.handle, t.suffix)
    }
}

fn explicit(tag: &str, v: &str, opts: &LoadOpts) -> Result<YVal, YamlError> {
    let suffix = tag.strip_prefix("tag:yaml.org,2002:").unwrap_or(tag);
    Ok(match suffix {
        "str" => YVal::Str(v.to_string()),
        "null" => YVal::Null,
        "bool" => YVal::Bool(matches!(v.to_lowercase().as_str(), "yes" | "true" | "on")),
        "int" => YVal::Int(parse_int(v).ok_or_else(|| YamlError(format!("invalid int {v:?}")))?),
        "float" => YVal::Float(parse_float(v).ok_or_else(|| YamlError(format!("invalid float {v:?}")))?),
        "timestamp" => match resolve_plain(
            v,
            &LoadOpts {
                timestamps: true,
                ..*opts
            },
        ) {
            t @ YVal::Timestamp(_) => t,
            _ => return Err(YamlError(format!("invalid timestamp {v:?}"))),
        },
        _ => {
            return Err(YamlError(format!(
                "could not determine a constructor for the tag '{tag}'"
            )));
        }
    })
}

struct Builder<'o> {
    opts: &'o LoadOpts,
    anchors: HashMap<usize, YVal>,
}

enum Frame {
    Seq(usize, Vec<YVal>),
    Map(usize, Vec<(YVal, YVal)>, Option<YVal>),
}

impl Builder<'_> {
    /// Python `key in seen` for hashable keys: `1 == 1.0 == True`; PyYAML
    /// builds every `.nan` from one shared object, so NaN keys collide too.
    fn hashable_eq(a: &YVal, b: &YVal) -> bool {
        fn num(v: &YVal) -> Option<f64> {
            match v {
                YVal::Bool(b) => Some(f64::from(u8::from(*b))),
                YVal::Int(i) => Some(*i as f64),
                YVal::Float(f) => Some(*f),
                _ => None,
            }
        }
        match (a, b) {
            (YVal::Int(x), YVal::Int(y)) => x == y,
            (YVal::Bool(x), YVal::Int(y)) | (YVal::Int(y), YVal::Bool(x)) => i64::from(*x) == *y,
            _ => match (num(a), num(b)) {
                (Some(x), Some(y)) => x == y || (x.is_nan() && y.is_nan()),
                (None, None) => a == b,
                _ => false,
            },
        }
    }

    fn load(&mut self, text: &str) -> Result<Option<YVal>, YamlError> {
        let mut parser = Parser::new_from_str(text);
        let mut stack: Vec<Frame> = Vec::new();
        let mut docs: Vec<YVal> = Vec::new();
        let mut count = 0usize;
        let mut doc_count = 0usize;
        loop {
            let (ev, mark) = parser
                .next_token()
                .map_err(|e| YamlError(scan_error_text(&e.to_string())))?;
            count += 1;
            if let Some(max) = self.opts.max_events
                && count > max
            {
                return Err(YamlError("frontmatter exceeds event limit".into()));
            }
            let value: Option<(YVal, usize)> = match ev {
                Event::StreamEnd => break,
                Event::StreamStart | Event::Nothing | Event::DocumentEnd => None,
                Event::DocumentStart => {
                    doc_count += 1;
                    if doc_count > 1 {
                        return Err(YamlError(format!(
                            "expected a single document in the stream (line {})",
                            mark.line()
                        )));
                    }
                    None
                }
                Event::Alias(id) => {
                    if self.opts.strict {
                        return Err(YamlError("YAML aliases are not supported".into()));
                    }
                    let v = self
                        .anchors
                        .get(&id)
                        .cloned()
                        .ok_or_else(|| YamlError("found undefined alias".into()))?;
                    Some((v, 0))
                }
                Event::Scalar(s, style, anchor, tag) => {
                    let v = match tag {
                        Some(t) => {
                            let name = tag_name(&t);
                            if self.opts.strict && (name.starts_with('!') || name.ends_with(":merge")) {
                                return Err(YamlError(format!("unsupported YAML tag {name}")));
                            }
                            explicit(&name, &s, self.opts)?
                        }
                        None if style == TScalarStyle::Plain => resolve_plain(&s, self.opts),
                        None => YVal::Str(s),
                    };
                    Some((v, anchor))
                }
                Event::SequenceStart(anchor, tag) => {
                    self.check_depth(stack.len())?;
                    self.check_tag(tag.as_ref(), "seq")?;
                    stack.push(Frame::Seq(anchor, Vec::new()));
                    None
                }
                Event::MappingStart(anchor, tag) => {
                    self.check_depth(stack.len())?;
                    self.check_tag(tag.as_ref(), "map")?;
                    stack.push(Frame::Map(anchor, Vec::new(), None));
                    None
                }
                Event::SequenceEnd => match stack.pop() {
                    Some(Frame::Seq(a, items)) => Some((YVal::Seq(items), a)),
                    _ => return Err(YamlError("unbalanced sequence".into())),
                },
                Event::MappingEnd => match stack.pop() {
                    Some(Frame::Map(a, items, _)) => Some((YVal::Map(items), a)),
                    _ => return Err(YamlError("unbalanced mapping".into())),
                },
            };
            if let Some((v, anchor)) = value {
                if anchor > 0 {
                    self.anchors.insert(anchor, v.clone());
                }
                if stack.len() > 64 {
                    return Err(YamlError("YAML nesting too deep".into()));
                }
                match stack.last_mut() {
                    None => docs.push(v),
                    Some(Frame::Seq(_, items)) => items.push(v),
                    Some(Frame::Map(_, items, pending)) => match pending.take() {
                        None => {
                            if self.opts.strict && v == YVal::Str("<<".into()) {
                                return Err(YamlError("unsupported YAML tag tag:yaml.org,2002:merge".into()));
                            }
                            if self.opts.unique_keys && matches!(v, YVal::Seq(_) | YVal::Map(_)) {
                                return Err(YamlError("found an unhashable key".into()));
                            }
                            if self.opts.unique_keys && items.iter().any(|(k, _)| Self::hashable_eq(k, &v)) {
                                return Err(YamlError(format!("duplicate key {}", py_repr(&v))));
                            }
                            *pending = Some(v);
                        }
                        Some(k) => items.push((k, v)),
                    },
                }
            }
        }
        Ok(docs.into_iter().next())
    }

    fn check_depth(&self, open: usize) -> Result<(), YamlError> {
        if let Some(max) = self.opts.max_depth
            && open + 1 > max
        {
            return Err(YamlError("frontmatter nesting exceeds limit".into()));
        }
        Ok(())
    }

    fn check_tag(&self, tag: Option<&Tag>, _kind: &str) -> Result<(), YamlError> {
        if let Some(t) = tag {
            let name = tag_name(t);
            if self.opts.strict && name.starts_with('!') {
                return Err(YamlError(format!("unsupported YAML tag {name}")));
            }
            if !name.starts_with("tag:yaml.org,2002:") {
                return Err(YamlError(format!(
                    "could not determine a constructor for the tag '{name}'"
                )));
            }
        }
        Ok(())
    }
}

/// Python `repr()` of a scalar key (used in error messages).
pub fn py_repr(v: &YVal) -> String {
    match v {
        YVal::Str(s) => crate::pyjson::py_repr_str(s),
        YVal::Int(i) => i.to_string(),
        YVal::Bool(b) => {
            if *b {
                "True".into()
            } else {
                "False".into()
            }
        }
        YVal::Null => "None".into(),
        YVal::Float(f) => crate::pyjson::py_float_repr(*f),
        YVal::Timestamp(t) => t.clone(),
        _ => "<collection>".into(),
    }
}

/// `yaml.safe_load(text)`; `None` for an empty document.
pub fn load(text: &str, opts: &LoadOpts) -> Result<Option<YVal>, YamlError> {
    Builder {
        opts,
        anchors: HashMap::new(),
    }
    .load(text)
}

pub fn safe_load(text: &str) -> Result<Option<YVal>, YamlError> {
    load(text, &LoadOpts::default())
}

/// Convert to JSON. Non-string keys are stringified the way `json.dumps`
/// would (ints/floats/bools/None); timestamps become their `str()` form.
pub fn to_json(v: &YVal) -> Value {
    match v {
        YVal::Null => Value::Null,
        YVal::Bool(b) => Value::Bool(*b),
        YVal::Int(i) => Value::from(*i),
        YVal::Float(f) => serde_json::Number::from_f64(*f)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        YVal::Str(s) | YVal::Timestamp(s) => Value::String(s.clone()),
        YVal::Seq(items) => Value::Array(items.iter().map(to_json).collect()),
        YVal::Map(items) => {
            let mut m = Map::new();
            for (k, val) in items {
                let key = match k {
                    YVal::Str(s) | YVal::Timestamp(s) => s.clone(),
                    YVal::Int(i) => i.to_string(),
                    YVal::Bool(b) => {
                        if *b {
                            "true".into()
                        } else {
                            "false".into()
                        }
                    }
                    YVal::Null => "null".into(),
                    YVal::Float(f) => crate::pyjson::py_float_repr(*f),
                    other => crate::pyjson::dumps_compact(&to_json(other)),
                };
                m.insert(key, to_json(val));
            }
            Value::Object(m)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_context_is_the_first_error_line() {
        let e = safe_load("version: 1\nentries: [a, b\n").unwrap_err();
        assert_eq!(e.0.lines().next(), Some("while parsing a flow sequence"));
    }

    #[test]
    fn resolves_yaml_1_1_scalars() {
        let o = LoadOpts::default();
        assert_eq!(resolve_plain("yes", &o), YVal::Bool(true));
        assert_eq!(resolve_plain("1_000", &o), YVal::Int(1000));
        assert_eq!(resolve_plain("017", &o), YVal::Int(15));
        assert_eq!(resolve_plain("1e5", &o), YVal::Str("1e5".into()));
        assert_eq!(resolve_plain("1.5", &o), YVal::Float(1.5));
        assert_eq!(resolve_plain("2024-01-02", &o), YVal::Timestamp("2024-01-02".into()));
        assert_eq!(resolve_plain("~", &o), YVal::Null);
        let no = LoadOpts {
            bools: false,
            timestamps: false,
            ..o
        };
        assert_eq!(resolve_plain("yes", &no), YVal::Str("yes".into()));
        assert_eq!(resolve_plain("2024-01-02", &no), YVal::Str("2024-01-02".into()));
    }

    #[test]
    fn strict_mode_rejects_aliases_and_duplicates() {
        let o = LoadOpts {
            strict: true,
            unique_keys: true,
            ..LoadOpts::default()
        };
        assert!(load("a: &x 1\nb: *x\n", &o).is_err());
        assert!(load("a: 1\na: 2\n", &o).is_err());
        let v = load("a: [1, 'b']\nc: {d: null}\n", &o).unwrap().unwrap();
        assert_eq!(to_json(&v), serde_json::json!({"a": [1, "b"], "c": {"d": null}}));
    }
}
