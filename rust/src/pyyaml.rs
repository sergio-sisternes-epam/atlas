//! PyYAML `SafeLoader`-compatible loading on top of `yaml-rust2`'s event
//! parser. Scalars are resolved with YAML 1.1 implicit resolvers (as PyYAML
//! does), not yaml-rust2's YAML 1.2 core schema, so `yes`, `0o17`, `1_000`
//! and `2024-01-01` mean the same thing to both CLIs.

use regex::Regex;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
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

const MERGE_TAG: &str = "tag:yaml.org,2002:merge";
const VALUE_TAG: &str = "tag:yaml.org,2002:value";

/// One cumulative budget for retained anchors, aliases, merge expansion and
/// JSON conversion: these floors plus `ALIAS_COPY_RATIO` times the document's
/// own nodes and bytes.
/// PyYAML shares an aliased node instead of copying it, so a few anchors that
/// each repeat the previous one twice load at once there, and only blow up
/// when something walks the result (`json.dumps`, validation). Every copy
/// here is charged before it is made, so such a document fails to load
/// instead, and the tree (and its JSON conversion) stays linear in the input.
pub const MAX_ALIAS_NODES: usize = 100_000;
pub const MAX_ALIAS_BYTES: usize = 16 * 1024 * 1024;
pub const ALIAS_COPY_RATIO: usize = 16;

/// Nodes in a value, the bytes of its string scalars, and how many
/// collections deep it nests.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Size {
    nodes: usize,
    bytes: usize,
    height: usize,
}

impl Size {
    /// One node, not its children.
    fn node(v: &YVal) -> Self {
        let bytes = match v {
            YVal::Str(s) | YVal::Timestamp(s) => s.len(),
            _ => 0,
        };
        Size {
            nodes: 1,
            bytes,
            height: 0,
        }
    }

    /// Accumulate a sibling (or a copy): totals add up, the height is the deepest.
    fn add(&mut self, other: Size) {
        self.nodes = self.nodes.saturating_add(other.nodes);
        self.bytes = self.bytes.saturating_add(other.bytes);
        self.height = self.height.max(other.height);
    }

    /// The collection holding children of this accumulated size.
    fn wrapped(self) -> Size {
        Size {
            nodes: self.nodes.saturating_add(1),
            bytes: self.bytes,
            height: self.height + 1,
        }
    }

    fn of(v: &YVal) -> Size {
        let mut children = Size::default();
        match v {
            YVal::Seq(items) => items.iter().for_each(|i| children.add(Size::of(i))),
            YVal::Map(pairs) => pairs.iter().for_each(|(k, v)| {
                children.add(Size::of(k));
                children.add(Size::of(v));
            }),
            _ => return Size::node(v),
        }
        children.wrapped()
    }
}

pub struct ExpansionBudget {
    used: Size,
    limit: Size,
}

impl ExpansionBudget {
    fn charge(&mut self, size: Size) -> Result<(), YamlError> {
        self.used.add(size);
        if self.used.nodes > self.limit.nodes || self.used.bytes > self.limit.bytes {
            return Err(YamlError(format!(
                "YAML aliases expand to more than {} nodes or {} bytes",
                self.limit.nodes, self.limit.bytes
            )));
        }
        Ok(())
    }
}

/// Python dict identity of a mapping key: `1 == 1.0 == True`, NaN keys
/// collide (PyYAML builds every `.nan` from one object), and a collection
/// key (unhashable there) equals nothing.
#[derive(Hash, PartialEq, Eq)]
enum KeyId {
    Num(i64),
    Float(u64),
    NaN,
    Str(String),
    Timestamp(String),
    Null,
    Unhashable(usize),
}

impl KeyId {
    fn of(k: &YVal, position: usize) -> KeyId {
        match k {
            YVal::Bool(b) => KeyId::Num(i64::from(*b)),
            YVal::Int(i) => KeyId::Num(*i),
            YVal::Float(f) if f.is_nan() => KeyId::NaN,
            YVal::Float(f) if f.fract() == 0.0 && f.abs() < 9.2e18 => KeyId::Num(*f as i64),
            YVal::Float(f) => KeyId::Float(f.to_bits()),
            YVal::Str(s) => KeyId::Str(s.clone()),
            YVal::Timestamp(s) => KeyId::Timestamp(s.clone()),
            YVal::Null => KeyId::Null,
            YVal::Seq(_) | YVal::Map(_) => KeyId::Unhashable(position),
        }
    }
}

/// A scalar resolved to a tag SafeLoader has no constructor for: plain `<<`
/// or `!!merge` (a merge key), plain `=` or `!!value` (a plain key).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Special {
    Merge,
    Value,
}

impl Special {
    fn constructor_error(self) -> YamlError {
        let tag = match self {
            Special::Merge => MERGE_TAG,
            Special::Value => VALUE_TAG,
        };
        YamlError(format!("could not determine a constructor for the tag '{tag}'"))
    }
}

struct Builder<'o> {
    opts: &'o LoadOpts,
    /// Anchored values some alias refers to, with their size.
    anchors: HashMap<usize, (YVal, Size, Option<Special>)>,
    referenced: HashSet<usize>,
    budget: ExpansionBudget,
}

struct MapFrame {
    anchor: usize,
    items: Vec<(YVal, YVal)>,
    pending: Option<YVal>,
    pending_merge: bool,
    /// Unexpanded merge operands, in source order.
    merge: Vec<YVal>,
    size: Size,
}

enum Frame {
    Seq(usize, Vec<YVal>, Size),
    Map(MapFrame),
}

fn merge_error(problem: &str) -> YamlError {
    YamlError(format!("while constructing a mapping\n{problem}"))
}

/// `flatten_mapping`: the pairs a merge key's value contributes. A list of
/// mappings merges in reverse, so the first one listed wins.
fn merge_pairs(v: YVal) -> Result<Vec<(YVal, YVal)>, YamlError> {
    match v {
        YVal::Map(pairs) => Ok(pairs),
        YVal::Seq(items) => {
            let mut groups = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    YVal::Map(pairs) => groups.push(pairs),
                    YVal::Seq(_) => {
                        return Err(merge_error("expected a mapping for merging, but found sequence"));
                    }
                    _ => return Err(merge_error("expected a mapping for merging, but found scalar")),
                }
            }
            Ok(groups.into_iter().rev().flatten().collect())
        }
        _ => Err(merge_error(
            "expected a mapping or list of mappings for merging, but found scalar",
        )),
    }
}

/// Count the original nodes even without aliases: inline merges and JSON
/// conversion also draw on this allowance. Strict frontmatter has separate
/// event and size caps below the floors and cannot contain aliases or merges.
fn expansion_inputs(text: &str, opts: &LoadOpts) -> (HashSet<usize>, ExpansionBudget) {
    let mut ids = HashSet::new();
    let mut own = Size {
        bytes: text.len(),
        ..Size::default()
    };
    if !opts.strict {
        let mut parser = Parser::new_from_str(text);
        while let Ok((ev, _)) = parser.next_token() {
            match ev {
                Event::Alias(id) => {
                    ids.insert(id);
                }
                Event::Scalar(..) | Event::SequenceStart(..) | Event::MappingStart(..) => own.nodes += 1,
                Event::StreamEnd => break,
                _ => {}
            }
        }
    }
    let limit = Size {
        nodes: MAX_ALIAS_NODES.saturating_add(own.nodes.saturating_mul(ALIAS_COPY_RATIO)),
        bytes: MAX_ALIAS_BYTES.saturating_add(own.bytes.saturating_mul(ALIAS_COPY_RATIO)),
        height: 0,
    };
    (
        ids,
        ExpansionBudget {
            used: Size::default(),
            limit,
        },
    )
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
            let value: Option<(YVal, usize, Size, Option<Special>)> = match ev {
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
                    let (size, special) = match self.anchors.get(&id) {
                        Some((_, size, special)) => (*size, *special),
                        None => return Err(YamlError("found undefined alias".into())),
                    };
                    // A copy nests its own collections here: the tree stays within the parser's limit.
                    if stack.len() + size.height > 64 {
                        return Err(YamlError("YAML nesting too deep".into()));
                    }
                    self.budget.charge(size)?;
                    Some((self.anchors[&id].0.clone(), 0, size, special))
                }
                Event::Scalar(s, style, anchor, tag) => {
                    let mut special = None;
                    let v = match tag {
                        Some(t) => {
                            let name = tag_name(&t);
                            if self.opts.strict && (name.starts_with('!') || name.ends_with(":merge")) {
                                return Err(YamlError(format!("unsupported YAML tag {name}")));
                            }
                            special = match name.as_str() {
                                MERGE_TAG if !self.opts.strict => Some(Special::Merge),
                                VALUE_TAG if !self.opts.strict => Some(Special::Value),
                                _ => None,
                            };
                            match special {
                                Some(_) => YVal::Str(s),
                                None => explicit(&name, &s, self.opts)?,
                            }
                        }
                        None if style == TScalarStyle::Plain => {
                            special = match s.as_str() {
                                "<<" if !self.opts.strict => Some(Special::Merge),
                                "=" if !self.opts.strict => Some(Special::Value),
                                _ => None,
                            };
                            match special {
                                Some(_) => YVal::Str(s),
                                None => resolve_plain(&s, self.opts),
                            }
                        }
                        None => YVal::Str(s),
                    };
                    let size = Size::node(&v);
                    Some((v, anchor, size, special))
                }
                Event::SequenceStart(anchor, tag) => {
                    self.check_depth(stack.len())?;
                    self.check_tag(tag.as_ref(), "seq")?;
                    stack.push(Frame::Seq(anchor, Vec::new(), Size::default()));
                    None
                }
                Event::MappingStart(anchor, tag) => {
                    self.check_depth(stack.len())?;
                    self.check_tag(tag.as_ref(), "map")?;
                    stack.push(Frame::Map(MapFrame {
                        anchor,
                        items: Vec::new(),
                        pending: None,
                        pending_merge: false,
                        merge: Vec::new(),
                        size: Size::default(),
                    }));
                    None
                }
                Event::SequenceEnd => match stack.pop() {
                    Some(Frame::Seq(a, items, size)) => Some((YVal::Seq(items), a, size.wrapped(), None)),
                    _ => return Err(YamlError("unbalanced sequence".into())),
                },
                Event::MappingEnd => match stack.pop() {
                    Some(Frame::Map(m)) => {
                        let anchor = m.anchor;
                        let (pairs, size) = self.flatten(m)?;
                        Some((YVal::Map(pairs), anchor, size, None))
                    }
                    _ => return Err(YamlError("unbalanced mapping".into())),
                },
            };
            if let Some((v, anchor, size, special)) = value {
                if anchor > 0 && self.referenced.contains(&anchor) {
                    self.budget.charge(size)?;
                    self.anchors.insert(anchor, (v.clone(), size, special));
                }
                if stack.len() > 64 {
                    return Err(YamlError("YAML nesting too deep".into()));
                }
                match stack.last_mut() {
                    None => {
                        if let Some(sp) = special {
                            return Err(sp.constructor_error());
                        }
                        docs.push(v)
                    }
                    Some(Frame::Seq(_, items, total)) => {
                        if let Some(sp) = special {
                            return Err(sp.constructor_error());
                        }
                        total.add(size);
                        items.push(v)
                    }
                    Some(Frame::Map(m)) => {
                        m.size.add(size);
                        match m.pending.take() {
                            None if special == Some(Special::Merge) => {
                                m.pending = Some(v);
                                m.pending_merge = true;
                            }
                            None => {
                                if self.opts.strict && v == YVal::Str("<<".into()) {
                                    return Err(YamlError("unsupported YAML tag tag:yaml.org,2002:merge".into()));
                                }
                                if self.opts.unique_keys && matches!(v, YVal::Seq(_) | YVal::Map(_)) {
                                    return Err(YamlError("found an unhashable key".into()));
                                }
                                if self.opts.unique_keys && m.items.iter().any(|(k, _)| Self::hashable_eq(k, &v)) {
                                    return Err(YamlError(format!("duplicate key {}", py_repr(&v))));
                                }
                                m.pending = Some(v);
                            }
                            Some(k) => {
                                if std::mem::take(&mut m.pending_merge) {
                                    m.merge.push(v);
                                } else {
                                    if let Some(sp) = special {
                                        return Err(sp.constructor_error());
                                    }
                                    m.items.push((k, v))
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(docs.into_iter().next())
    }

    /// A finished mapping's pairs and size. With merge keys, merged pairs come
    /// first (`flatten_mapping`), then its own, collapsed as a Python dict
    /// would (first position, last value); with unique keys, no key may
    /// repeat across them.
    fn flatten(&mut self, m: MapFrame) -> Result<(Vec<(YVal, YVal)>, Size), YamlError> {
        if m.merge.is_empty() {
            return Ok((m.items, m.size.wrapped()));
        }
        // Charge all inputs before expanding or indexing any pairs, including
        // repeated keys whose values will disappear during dict collapse.
        self.budget.charge(m.size)?;
        let mut merged = Vec::new();
        for operand in m.merge {
            merged.extend(merge_pairs(operand)?);
        }
        let mut pairs: Vec<(YVal, YVal)> = Vec::with_capacity(merged.len() + m.items.len());
        let mut index: HashMap<KeyId, usize> = HashMap::new();
        for (position, (k, v)) in merged.into_iter().chain(m.items).enumerate() {
            match index.entry(KeyId::of(&k, position)) {
                std::collections::hash_map::Entry::Occupied(e) => {
                    if self.opts.unique_keys {
                        return Err(YamlError(format!("duplicate key {}", py_repr(&k))));
                    }
                    pairs[*e.get()].1 = v;
                }
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(pairs.len());
                    pairs.push((k, v));
                }
            }
        }
        let mut children = Size::default();
        for (k, v) in &pairs {
            children.add(Size::of(k));
            children.add(Size::of(v));
        }
        Ok((pairs, children.wrapped()))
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

/// Keep the remaining allowance when converting selected parts of a document.
pub fn load_with_budget(text: &str, opts: &LoadOpts) -> Result<(Option<YVal>, ExpansionBudget), YamlError> {
    let (referenced, budget) = expansion_inputs(text, opts);
    let mut builder = Builder {
        opts,
        anchors: HashMap::new(),
        referenced,
        budget,
    };
    let value = builder.load(text)?;
    Ok((value, builder.budget))
}

/// `yaml.safe_load(text)`; `None` for an empty document.
pub fn load(text: &str, opts: &LoadOpts) -> Result<Option<YVal>, YamlError> {
    load_with_budget(text, opts).map(|(value, _)| value)
}

pub fn safe_load(text: &str) -> Result<Option<YVal>, YamlError> {
    load(text, &LoadOpts::default())
}

pub fn load_json(text: &str, opts: &LoadOpts) -> Result<Option<Value>, YamlError> {
    let (value, mut budget) = load_with_budget(text, opts)?;
    value.map(|v| budget.convert(&v)).transpose()
}

impl ExpansionBudget {
    /// Charge each JSON node before copying it, including mapping keys.
    pub fn convert(&mut self, v: &YVal) -> Result<Value, YamlError> {
        self.charge(Size::node(v))?;
        Ok(match v {
            YVal::Null => Value::Null,
            YVal::Bool(b) => Value::Bool(*b),
            YVal::Int(i) => Value::from(*i),
            YVal::Float(f) => serde_json::Number::from_f64(*f)
                .map(Value::Number)
                .unwrap_or(Value::Null),
            YVal::Str(s) | YVal::Timestamp(s) => Value::String(s.clone()),
            YVal::Seq(items) => {
                let mut array = Vec::new();
                for item in items {
                    array.push(self.convert(item)?);
                }
                Value::Array(array)
            }
            YVal::Map(items) => {
                let mut m = Map::new();
                for (k, val) in items {
                    self.charge(Size::node(k))?;
                    let key = match k {
                        YVal::Str(s) | YVal::Timestamp(s) => s.clone(),
                        YVal::Int(i) => i.to_string(),
                        YVal::Bool(b) => b.to_string(),
                        YVal::Null => "null".into(),
                        YVal::Float(f) => crate::pyjson::py_float_repr(*f),
                        // SafeLoader rejects collection keys. Recursively stringifying
                        // them would repeatedly escape the previous key's JSON.
                        YVal::Map(_) | YVal::Seq(_) => return Err(merge_error("found unhashable key")),
                    };
                    m.insert(key, self.convert(val)?);
                }
                Value::Object(m)
            }
        })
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
        let v = load_json("a: [1, 'b']\nc: {d: null}\n", &o).unwrap().unwrap();
        assert_eq!(v, serde_json::json!({"a": [1, "b"], "c": {"d": null}}));
    }

    /// `levels` anchors, each holding the previous one twice: in a list, or
    /// merged into a mapping that also holds it under a new key.
    fn doubling(levels: usize, merge: bool) -> String {
        let mut doc = String::from(if merge {
            "a0: &a0 {k0: [x, x]}\n"
        } else {
            "a0: &a0 [x, x]\n"
        });
        for i in 1..levels {
            let p = i - 1;
            if merge {
                doc.push_str(&format!("a{i}: &a{i} {{<<: *a{p}, k{i}: *a{p}}}\n"));
            } else {
                doc.push_str(&format!("a{i}: &a{i} [*a{p}, *a{p}]\n"));
            }
        }
        doc
    }

    #[test]
    fn alias_amplification_stops_at_the_copy_budget() {
        let started = std::time::Instant::now();
        for merge in [false, true] {
            // 2^40 leaves if every alias were copied.
            let doc = doubling(40, merge);
            let e = safe_load(&doc).unwrap_err();
            // Its own nodes: the root, then per anchor a key and a collection (plus `<<` and a key
            // when merging), and the first anchor's scalars.
            let own = if merge { 1 + 6 + 39 * 4 } else { 1 + 4 + 39 * 2 };
            let nodes = MAX_ALIAS_NODES + ALIAS_COPY_RATIO * own;
            let bytes = MAX_ALIAS_BYTES + ALIAS_COPY_RATIO * doc.len();
            assert_eq!(
                e.0,
                format!("YAML aliases expand to more than {nodes} nodes or {bytes} bytes")
            );
        }
        // Scalar bytes count too: 40 copies of a 1 MiB string exceed 16 MiB + 16 x 1 MiB.
        let wide = format!("s: &s '{}'\nl: [{}]\n", "x".repeat(1 << 20), vec!["*s"; 40].join(", "));
        assert!(
            safe_load(&wide)
                .unwrap_err()
                .0
                .starts_with("YAML aliases expand to more than ")
        );
        let raw_like = LoadOpts {
            timestamps: false,
            unique_keys: true,
            ..LoadOpts::default()
        };
        assert!(load(&doubling(40, false), &raw_like).is_err());
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }

    #[test]
    fn merges_and_json_share_the_alias_budget() {
        // About 62k copied nodes. Expanding the merge must count all inputs
        // even though its 240 identical keys collapse into just one.
        let base = format!("base: &b {{items: [{}]}}\n", vec!["x"; 256].join(", "));
        let copies = vec!["*b"; 240].join(", ");
        let merged = format!("{base}merged: {{<<: [{copies}]}}\n");
        assert!(safe_load(&merged).unwrap_err().0.starts_with("YAML aliases expand"));

        // The aliases fit on their own, but copying them into JSON doesn't.
        let doc = format!("{base}copies: [{copies}]\n");
        assert!(safe_load(&doc).is_ok());
        assert!(
            load_json(&doc, &LoadOpts::default())
                .unwrap_err()
                .0
                .starts_with("YAML aliases expand")
        );

        // The same applies to scalar bytes, even when the string is a mapping key.
        let wide = format!("base: &b {{'{}': 1}}\ncopies: [{copies}]\n", "x".repeat(48 * 1024));
        assert!(safe_load(&wide).is_ok());
        assert!(
            load_json(&wide, &LoadOpts::default())
                .unwrap_err()
                .0
                .starts_with("YAML aliases expand")
        );
        assert!(
            load_json("? [a, b]\n: 1\n", &LoadOpts::default())
                .unwrap_err()
                .0
                .contains("unhashable key")
        );
    }

    #[test]
    fn aliases_within_the_budget_and_unreferenced_anchors_load() {
        let json = |text: &str| load_json(text, &LoadOpts::default()).unwrap().unwrap();
        // 2^12 leaves: well inside the budget.
        let v = json(&doubling(12, false));
        assert_eq!(v["a11"].to_string().matches('x').count(), 1 << 12);
        // An anchor no alias refers to is never copied, whatever its size.
        let big = format!("root: &r [{}]\n", vec!["1"; MAX_ALIAS_NODES + 10].join(", "));
        assert_eq!(json(&big)["root"].as_array().unwrap().len(), MAX_ALIAS_NODES + 10);
        let shared = "base: &b {k: [1, 2]}\nuses: [*b, *b, *b]\n";
        assert_eq!(
            json(shared)["uses"],
            serde_json::json!([{"k": [1, 2]}, {"k": [1, 2]}, {"k": [1, 2]}])
        );
        // Merging the same mapping twice collapses as a dict does, so a chain of them stays small.
        let mut chain = String::from("m0: &m0 {k0: 0}\n");
        for i in 1..60 {
            chain.push_str(&format!("m{i}: &m{i} {{<<: [*m{p}, *m{p}], k{i}: {i}}}\n", p = i - 1));
        }
        let v = json(&chain);
        assert_eq!(v["m59"].as_object().unwrap().len(), 60);
        // The budget grows with the document: a large policy merging shared
        // defaults into every entry copies more than the floor and still loads.
        let mut fleet = String::from("defaults: &d {");
        fleet.push_str(&(0..10).map(|i| format!("f{i}: v{i}")).collect::<Vec<_>>().join(", "));
        fleet.push_str("}\nstores:\n");
        for i in 0..6000 {
            fleet.push_str(&format!("  - {{<<: *d, store_key: s{i}}}\n"));
        }
        let v = json(&fleet);
        assert_eq!(v["stores"].as_array().unwrap().len(), 6000);
        assert_eq!(v["stores"][5999].as_object().unwrap().len(), 11);
    }

    #[test]
    fn aliases_cannot_nest_past_the_parser_limit() {
        let deep = |n: usize| format!("{}x{}", "[".repeat(n), "]".repeat(n));
        let mut doc = format!("a0: &a0 {}\n", deep(40));
        doc.push_str(&format!("a1: &a1 {}*a0{}\n", "[".repeat(20), "]".repeat(20)));
        assert!(safe_load(&doc).is_ok());
        doc.push_str(&format!("a2: {}*a1{}\n", "[".repeat(10), "]".repeat(10)));
        assert_eq!(safe_load(&doc).unwrap_err().0, "YAML nesting too deep");
    }

    #[test]
    fn merge_keys_flatten_like_safe_loader() {
        let policy = LoadOpts {
            timestamps: false,
            ..LoadOpts::default()
        };
        let raw = LoadOpts {
            unique_keys: true,
            ..policy
        };
        let ok = |text: &str, o: &LoadOpts| load_json(text, o).unwrap().unwrap();
        let err = |text: &str, o: &LoadOpts| load(text, o).unwrap_err().0;
        use serde_json::json;
        for o in [&policy, &raw] {
            assert_eq!(ok("m: {<<: {a: 1}, b: 2}", o), json!({"m": {"a": 1, "b": 2}}));
            assert_eq!(ok("{<<: {a: 1}}", o), json!({"a": 1}));
            assert_eq!(ok("m: {<<: {<<: {z: 9}, a: 1}}", o), json!({"m": {"z": 9, "a": 1}}));
            assert_eq!(ok("m: {<<: [], <<: {}}", o), json!({"m": {}}));
            assert_eq!(ok("m: {!!merge x: {a: 1}}", o), json!({"m": {"a": 1}}));
            assert_eq!(
                ok("m: {\"<<\": {a: 1}, =: 3, !!value k: 1}", o),
                json!({"m": {"<<": {"a": 1}, "=": 3, "k": 1}})
            );
            assert_eq!(
                ok("x: &a {k: 1}\nm: {<<: *a, j: 2}", o),
                json!({"x": {"k": 1}, "m": {"k": 1, "j": 2}})
            );
            assert_eq!(ok("{&k <<: {a: 1}, *k : {b: 2}}", o), json!({"a": 1, "b": 2}));
            for (text, problem) in [
                (
                    "m:\n  <<: 1\n",
                    "expected a mapping or list of mappings for merging, but found scalar",
                ),
                (
                    "m: {<<: ~}",
                    "expected a mapping or list of mappings for merging, but found scalar",
                ),
                (
                    "m: {<<: [{a: 1}, 2]}",
                    "expected a mapping for merging, but found scalar",
                ),
                ("m: {<<: [[]]}", "expected a mapping for merging, but found sequence"),
            ] {
                assert_eq!(
                    err(text, o),
                    format!("while constructing a mapping\n{problem}"),
                    "{text}"
                );
            }
            for text in ["<<", "a: <<", "[<<]", "a: !!merge x"] {
                assert_eq!(
                    err(text, o),
                    "could not determine a constructor for the tag 'tag:yaml.org,2002:merge'"
                );
            }
            for text in ["=", "a: =", "[=]", "a: !!value x"] {
                assert_eq!(
                    err(text, o),
                    "could not determine a constructor for the tag 'tag:yaml.org,2002:value'"
                );
            }
        }
        // Later pairs win, in the first one's place; the first mapping listed wins.
        assert_eq!(
            ok("m: {b: 2, <<: {a: 1, b: 3}}", &policy),
            json!({"m": {"a": 1, "b": 2}})
        );
        assert_eq!(
            ok("m: {<<: [{a: 1}, {a: 2, c: 3}]}", &policy),
            json!({"m": {"a": 1, "c": 3}})
        );
        assert_eq!(ok("m: {<<: {a: 1}, <<: {a: 2}}", &policy), json!({"m": {"a": 2}}));
        // `load_yaml` refuses any key the merge repeats.
        for text in [
            "m: {b: 2, <<: {a: 1, b: 3}}",
            "m: {<<: [{a: 1}, {a: 2}]}",
            "m: {<<: {a: 1}, <<: {a: 2}}",
        ] {
            assert_eq!(
                err(text, &raw),
                if text.contains('b') {
                    "duplicate key 'b'"
                } else {
                    "duplicate key 'a'"
                }
            );
        }
    }
}
