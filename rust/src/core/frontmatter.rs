//! Port of `scripts/atlas_cli/core/frontmatter.py`.
//!
//! `split_fm` is the legacy YAML-ish parser for SCHEMA 1.0 stores;
//! `split_fm_v2` is the strict safe-YAML parser for SCHEMA 2.0 stores.
//! Frontmatter is a `serde_json::Map` (insertion ordered, like a dict).

use crate::core::paths::{is_symlink_entry, note_skipped_symlink, s, skipping_symlinks};
use crate::core::pyval::strip;
use crate::pyyaml::{self, LoadOpts, YVal};
use regex::Regex;
use serde_json::{Map, Value};
use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;

pub const MAX_FRONTMATTER_BYTES: usize = 1_000_000;
pub const MAX_YAML_EVENTS: usize = 20_000;
pub const MAX_YAML_DEPTH: usize = 32;
/// Fields that decide what a reader may see. SCHEMA 1.x pages keep the legacy
/// parser for every field, but a YAML reading of these must not be weaker.
pub const CLASSIFYING_KEYS: [&str; 2] = ["type", "sensitivity"];
pub const LIFECYCLE_KEYS: [&str; 2] = ["kva", "status"];

pub type Meta = Map<String, Value>;

static LINK_MD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[([^\]]*)\]\([^)]+\)").unwrap());
static WIKILINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[\[([^\]|#]+)(?:[|#][^\]]*)?\]\]").unwrap());
static HTML_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<a[\s\x1c-\x1f][^>]*href=").unwrap());
static NESTED_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\s\x1c-\x1f]{2,}\w").unwrap());
static LIST_ITEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([\s\x1c-\x1f]*)-[\s\x1c-\x1f]+(.*)$").unwrap());
static COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<!--.*?-->").unwrap());
static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`[^`]+`").unwrap());
static HEADING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^#+[\s\x1c-\x1f]+.*$").unwrap());
/// A legacy key with no YAML quoting, escapes or indicators: its YAML key is
/// the same text, so it cannot spell a classifying key.
static LEGACY_PLAIN_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^\w[^"'\\#{}\[\]&*!|>%@`,?]*$"#).unwrap());
static WS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\s\x1c-\x1f]+").unwrap());

/// `FrontmatterError` (a `ValueError`); the payload is `str(e)`.
#[derive(Clone, Debug, PartialEq)]
pub struct FrontmatterError(pub String);

impl std::fmt::Display for FrontmatterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Error from [`read_page`]: a frontmatter error or an `OSError` (its `str()`).
#[derive(Clone, Debug, PartialEq)]
pub enum PageError {
    Frontmatter(FrontmatterError),
    Os(String),
}

impl std::fmt::Display for PageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PageError::Frontmatter(e) => f.write_str(&e.0),
            PageError::Os(e) => f.write_str(e),
        }
    }
}

fn strip_q(v: &str) -> String {
    let v = strip(v);
    if (v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\'')) {
        let mut chars = v.chars();
        chars.next();
        chars.next_back();
        return chars.as_str().to_string();
    }
    v.to_string()
}

/// Locate the frontmatter block: `(block, body)` or `None` when there is none.
fn fm_block(text: &str) -> Option<(&str, &str)> {
    if !(text.starts_with("---\n") || text.starts_with("---\r")) {
        return None;
    }
    let end = text[3..].find("\n---")? + 3;
    let block = text[3..end].trim_matches('\n');
    Some((block, &text[end + 4..]))
}

fn ensure_list<'a>(meta: &'a mut Meta, key: &str) -> &'a mut Vec<Value> {
    let entry = meta.entry(key.to_string()).or_insert_with(|| Value::Array(Vec::new()));
    if !entry.is_array() {
        *entry = Value::Array(Vec::new());
    }
    entry.as_array_mut().unwrap()
}

/// Minimal YAML-ish frontmatter parser (`key: value`, lists of scalars and
/// lists of flat maps).
pub fn split_fm(text: &str) -> (Meta, String) {
    let Some((block, body)) = fm_block(text) else {
        return (Meta::new(), text.to_string());
    };
    let mut meta = Meta::new();
    let mut current: Option<String> = None;
    let mut has_obj = false;

    for raw in crate::util::splitlines(block) {
        let stripped = strip(raw);
        if stripped.is_empty() || stripped.starts_with('#') {
            continue;
        }

        if let Some(cur) = current.as_ref()
            && has_obj
            && NESTED_KEY.is_match(raw)
        {
            if let Some((k, v)) = raw.split_once(':')
                && let Some(Value::Object(obj)) = meta
                    .get_mut(cur)
                    .and_then(|l| l.as_array_mut())
                    .and_then(|l| l.last_mut())
            {
                obj.insert(strip(k).to_string(), Value::String(strip_q(v)));
            }
            continue;
        }

        if let Some(cur) = current.clone()
            && let Some(m) = LIST_ITEM.captures(raw)
        {
            let rest = strip(m.get(2).map_or("", |g| g.as_str()));
            if rest.contains(':') && !rest.starts_with('[') {
                let (k, v) = rest.split_once(':').unwrap();
                let mut obj = Map::new();
                obj.insert(strip(k).to_string(), Value::String(strip_q(v)));
                ensure_list(&mut meta, &cur).push(Value::Object(obj));
                has_obj = true;
            } else {
                has_obj = false;
                ensure_list(&mut meta, &cur).push(Value::String(strip_q(rest)));
            }
            continue;
        }

        if !raw.contains(':') {
            continue;
        }
        if raw.starts_with(' ') || raw.starts_with('\t') {
            continue;
        }
        let (k, v) = raw.split_once(':').unwrap();
        let (k, v) = (strip(k), strip(v));
        has_obj = false;
        if v.is_empty() || v == "[]" {
            meta.insert(k.to_string(), Value::Array(Vec::new()));
            current = Some(k.to_string());
        } else {
            current = None;
            meta.insert(k.to_string(), Value::String(strip_q(v)));
        }
    }
    (meta, body.to_string())
}

fn jsonish(value: &YVal, depth: usize) -> Result<Value, FrontmatterError> {
    if depth > MAX_YAML_DEPTH {
        return Err(FrontmatterError("frontmatter nesting exceeds limit".into()));
    }
    Ok(match value {
        YVal::Null => Value::Null,
        YVal::Str(s) => Value::String(s.clone()),
        YVal::Bool(b) => Value::Bool(*b),
        YVal::Int(i) => Value::from(*i),
        YVal::Float(f) => {
            if !f.is_finite() {
                return Err(FrontmatterError("non-finite number in frontmatter".into()));
            }
            serde_json::Number::from_f64(*f)
                .map(Value::Number)
                .unwrap_or(Value::Null)
        }
        YVal::Seq(items) => Value::Array(
            items
                .iter()
                .map(|v| jsonish(v, depth + 1))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        YVal::Map(items) => Value::Object(jsonish_map(items, depth)?),
        YVal::Timestamp(t) => {
            let kind = if t.len() > 10 { "datetime" } else { "date" };
            return Err(FrontmatterError(format!("unsupported frontmatter value type {kind}")));
        }
    })
}

fn jsonish_map(items: &[(YVal, YVal)], depth: usize) -> Result<Meta, FrontmatterError> {
    let mut out = Meta::new();
    for (k, v) in items {
        let YVal::Str(key) = k else {
            return Err(FrontmatterError("frontmatter keys must be strings".into()));
        };
        out.insert(key.clone(), jsonish(v, depth + 1)?);
    }
    Ok(out)
}

fn map_yaml_error(msg: &str) -> FrontmatterError {
    if msg.starts_with("unsupported YAML tag ") && msg.ends_with(":merge") {
        return FrontmatterError(
            "invalid YAML frontmatter: could not determine a constructor for the tag 'tag:yaml.org,2002:merge'".into(),
        );
    }
    if msg == "YAML aliases are not supported"
        || msg == "frontmatter exceeds event limit"
        || msg == "frontmatter nesting exceeds limit"
        || msg.starts_with("unsupported YAML tag ")
        || msg.starts_with("duplicate key ")
    {
        return FrontmatterError(msg.to_string());
    }
    if msg == "found an unhashable key" {
        return FrontmatterError("mapping keys must be hashable strings".into());
    }
    if msg == "YAML nesting too deep" {
        return FrontmatterError("frontmatter nesting exceeds limit".into());
    }
    FrontmatterError(format!("invalid YAML frontmatter: {msg}"))
}

/// Safe YAML frontmatter for SCHEMA 2.0 stores.
pub fn split_fm_v2(text: &str) -> Result<(Meta, String), FrontmatterError> {
    let Some((block, body)) = fm_block(text) else {
        return Ok((Meta::new(), text.to_string()));
    };
    match safe_yaml(block)? {
        None | Some(YVal::Null) => Ok((Meta::new(), body.to_string())),
        Some(YVal::Map(items)) => Ok((jsonish_map(&items, 0)?, body.to_string())),
        Some(_) => Err(FrontmatterError("frontmatter must be a mapping".into())),
    }
}

/// `_safe_yaml`: one YAML document under the SCHEMA 2.0 limits (no aliases, merges or custom tags).
fn safe_yaml(block: &str) -> Result<Option<YVal>, FrontmatterError> {
    if block.len() > MAX_FRONTMATTER_BYTES {
        return Err(FrontmatterError("frontmatter exceeds size limit".into()));
    }
    let mut opts = LoadOpts {
        bools: false,
        timestamps: false,
        strict: true,
        unique_keys: false,
        max_events: Some(MAX_YAML_EVENTS),
        // Bound nesting before the recursive composer runs; jsonish keeps the exact limit.
        max_depth: Some(MAX_YAML_DEPTH + 1),
    };
    // Pass 1 mirrors the Python event scan (aliases, depth, tags, event limit, syntax);
    // pass 2 is the unique-key load.
    pyyaml::load(block, &opts).map_err(|e| map_yaml_error(&e.0))?;
    opts.unique_keys = true;
    opts.max_depth = None;
    pyyaml::load(block, &opts).map_err(|e| map_yaml_error(&e.0))
}

/// `_header_line`: bytes up to and including the first LF or CR, at most `limit`.
fn header_line(stream: &mut impl Read, limit: usize, first: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut line = first.to_vec();
    while line.len() < limit && !matches!(line.last(), Some(b'\n' | b'\r')) {
        match read_byte(stream)? {
            Some(b) => line.push(b),
            None => break,
        }
    }
    Ok(line)
}

fn read_byte(stream: &mut impl Read) -> std::io::Result<Option<u8>> {
    let mut buf = [0u8; 1];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => return Ok(None),
            Ok(_) => return Ok(Some(buf[0])),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

/// `read_header(path, schema_version)`: classify a candidate from its header
/// bytes only (bounded, CR/CRLF/LF line endings).
pub fn read_header(path: &Path, schema_version: &str) -> Result<Meta, PageError> {
    if skipping_symlinks() && is_symlink_entry(path) {
        note_skipped_symlink(path, "page");
        return Err(PageError::Os(format!("mesh scope skipped symlink page: {}", s(path))));
    }
    let file = std::fs::File::open(path).map_err(|e| PageError::Os(crate::core::jsonutil::oserror(&e, path)))?;
    read_header_from(std::io::BufReader::new(file), path, schema_version)
}

/// `read_header` over an already open stream (for example a committed blob); `path` only labels errors.
pub fn read_header_from(mut stream: impl Read, path: &Path, schema_version: &str) -> Result<Meta, PageError> {
    let os = |e: std::io::Error| PageError::Os(crate::core::jsonutil::oserror(&e, path));
    let fm = |m: &str| PageError::Frontmatter(FrontmatterError(m.to_string()));
    let mut marker = Vec::new();
    while marker.len() < 3 {
        match read_byte(&mut stream).map_err(os)? {
            Some(b) => marker.push(b),
            None => break,
        }
    }
    if marker != b"---" {
        return Ok(Meta::new());
    }
    let ending = read_byte(&mut stream).map_err(os)?;
    let Some(ending @ (b'\n' | b'\r')) = ending else {
        return Ok(Meta::new());
    };
    let mut data = marker;
    data.push(ending);
    let mut start = data.len();
    loop {
        if data.len() > MAX_FRONTMATTER_BYTES + start {
            return Err(fm("frontmatter exceeds size limit"));
        }
        // Consume the optional LF of the previous CR, charging it to
        // that line rather than treating it as another newline.
        let mut first: Vec<u8> = Vec::new();
        if data.last() == Some(&b'\r') {
            if let Some(b) = read_byte(&mut stream).map_err(os)? {
                first.push(b);
            }
            if first == b"\n" {
                if data.len() == start {
                    start += 1;
                }
                data.append(&mut first);
            }
        }
        let budget = MAX_FRONTMATTER_BYTES + start;
        if data.len() > budget {
            return Err(fm("frontmatter exceeds size limit"));
        }
        let remaining = budget - data.len();
        let line = header_line(&mut stream, remaining + 5, &first).map_err(os)?;
        if line.is_empty() {
            return Err(fm("unterminated frontmatter"));
        }
        data.extend_from_slice(&line);
        let mut end = line.len();
        while end > 0 && matches!(line[end - 1], b'\r' | b'\n') {
            end -= 1;
        }
        if &line[..end] == b"---" {
            if line.last() == Some(&b'\r')
                && let Some(b'\n') = read_byte(&mut stream).map_err(os)?
            {
                data.push(b'\n');
            }
            break;
        }
    }
    let Ok(text) = String::from_utf8(data) else {
        return Err(fm("invalid UTF-8 in frontmatter"));
    };
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    if strip(schema_version) == "2.0" {
        let (meta, _) = split_fm_v2(&text).map_err(PageError::Frontmatter)?;
        if meta.get("type").is_some_and(|t| !t.is_string()) {
            return Err(fm("frontmatter type must be a string"));
        }
        return Ok(meta);
    }
    legacy_header(&text).map_err(PageError::Frontmatter)
}

/// A classifying field as read by one view: absent/null, a string, or another type.
enum Field {
    None,
    Str(String),
    Other,
}

impl Field {
    fn of_json(v: Option<&Value>) -> Field {
        match v {
            None | Some(Value::Null) => Field::None,
            Some(Value::String(s)) => Field::Str(s.clone()),
            Some(_) => Field::Other,
        }
    }

    fn of_yaml(v: Option<&YVal>) -> Field {
        match v {
            None | Some(YVal::Null) => Field::None,
            Some(YVal::Str(s)) => Field::Str(s.clone()),
            Some(_) => Field::Other,
        }
    }
}

/// The CLASSIFYING_KEYS of one YAML reading.
struct View {
    kind: Field,
    sensitivity: Field,
}

/// `_legacy_header(text)`: SCHEMA 1.x header: legacy field values, never a
/// weaker classification than YAML.
///
/// Fields keep [`split_fm`] semantics, so a value such as `title: Retry: policy`
/// stays a string. YAML quoting, comments or block scalars must still not
/// disguise a raw type or a restricted sensitivity from the legacy parser:
/// when the block is not YAML as a whole, each top-level entry that could
/// spell a classifying key is read on its own, and one that YAML cannot read
/// safely fails closed. When the block is YAML, lifecycle values are read as
/// SCHEMA 2.0 would read them.
pub fn legacy_header(text: &str) -> Result<Meta, FrontmatterError> {
    let (meta, _) = split_fm(text);
    if is_raw_type(&meta) {
        return Ok(meta);
    }
    let mut out = meta;
    let views = match split_fm_v2(text) {
        Err(_) => classifying_entries(text)?,
        Ok((strict, _)) => {
            for k in LIFECYCLE_KEYS {
                if let Some(v @ Value::String(_)) = strict.get(k) {
                    out.insert(k.to_string(), v.clone());
                }
            }
            vec![View {
                kind: Field::of_json(strict.get("type")),
                sensitivity: Field::of_json(strict.get("sensitivity")),
            }]
        }
    };
    for view in views {
        match &view.kind {
            Field::Other => return Err(FrontmatterError("frontmatter type must be a string".into())),
            Field::Str(kind) if strip(kind).to_lowercase() == "raw" => {
                out.insert("type".into(), Value::String(kind.clone()));
                return Ok(out);
            }
            _ => {}
        }
        if let Field::Str(sensitivity) = &view.sensitivity
            && strip(sensitivity).to_lowercase() == "restricted"
        {
            out.insert("sensitivity".into(), Value::String(sensitivity.clone()));
        }
    }
    Ok(out)
}

static DOCUMENT_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\.\.\.(?:[ \t]+#.*)?[ \t]*$").unwrap());

/// `legacy_entries(block)`: top-level legacy entries, with their nested lines
/// and without document end markers.
pub fn legacy_entries(block: &str) -> Vec<Vec<&str>> {
    let mut entries: Vec<Vec<&str>> = Vec::new();
    let mut base: Option<usize> = None;
    for line in crate::util::splitlines(block) {
        if DOCUMENT_END.is_match(line) {
            // A document end isn't a field. Only the closing --- ends v1
            // frontmatter, so read any following entries independently.
            base = None;
            continue;
        }
        let body = line.trim_start_matches(' ');
        let indent = line.len() - body.len();
        if base.is_none() && !body.is_empty() && !body.starts_with('#') {
            base = Some(indent);
        }
        // Entries start at the mapping's indentation; deeper, blank, tab-led,
        // comment, sequence and explicit-value lines continue the current one.
        let continues = body.is_empty() || body.starts_with(['\t', '#', '-', ':']) || base.is_none_or(|b| indent > b);
        match entries.last_mut() {
            Some(last) if continues => last.push(line),
            _ => entries.push(vec![line]),
        }
    }
    entries
}

/// `_classifying_entries(text)`: YAML readings of the top-level entries that
/// could set a classifying key.
fn classifying_entries(text: &str) -> Result<Vec<View>, FrontmatterError> {
    let block = text
        .get(3..)
        .and_then(|rest| rest.find("\n---").map(|i| rest[..i].trim_matches('\n')))
        .unwrap_or("");
    let mut views = Vec::new();
    for lines in legacy_entries(block) {
        let entry = lines.join("\n");
        if entry.contains(':') {
            let key = strip(lines[0].split(':').next().unwrap_or(""));
            if !CLASSIFYING_KEYS.contains(&key) && LEGACY_PLAIN_KEY.is_match(key) {
                continue;
            }
        } else if LEGACY_PLAIN_KEY.is_match(strip(lines[0])) {
            // Stray legacy text: YAML reads it as a scalar, never as a key.
            continue;
        }
        // Anything else (flow collections, explicit or quoted keys) must read alone or fail closed.
        // A scalar (`type:memory`) sets no key, so the legacy reading stands.
        if let Some(YVal::Map(items)) = safe_yaml(&entry)? {
            let get = |k: &str| {
                items
                    .iter()
                    .find(|(key, _)| matches!(key, YVal::Str(s) if s == k))
                    .map(|(_, v)| v)
            };
            views.push(View {
                kind: Field::of_yaml(get("type")),
                sensitivity: Field::of_yaml(get("sensitivity")),
            });
        }
    }
    Ok(views)
}

/// `is_raw_type(meta)`: `str(meta.get("type") or "").strip().lower() == "raw"`.
pub fn is_raw_type(meta: &Meta) -> bool {
    let kind = meta
        .get("type")
        .filter(|v| crate::core::pyval::truthy(v))
        .map(crate::core::pyval::str_)
        .unwrap_or_default();
    strip(&kind).to_lowercase() == "raw"
}

/// `read_page(path, schema_version)`.
pub fn read_page(path: &Path, schema_version: &str) -> Result<(Meta, String), PageError> {
    if skipping_symlinks() && is_symlink_entry(path) {
        note_skipped_symlink(path, "page");
        return Err(PageError::Os(format!("mesh scope skipped symlink page: {}", s(path))));
    }
    let text =
        crate::util::read_text_lossy(path).map_err(|e| PageError::Os(crate::core::jsonutil::oserror(&e, path)))?;
    if strip(schema_version) == "2.0" {
        return split_fm_v2(&text).map_err(PageError::Frontmatter);
    }
    Ok(split_fm(&text))
}

pub fn leftover_prose(body: &str) -> String {
    let text = WIKILINK.replace_all(body, "");
    let text = LINK_MD.replace_all(&text, "${1}");
    let text = HTML_LINK.replace_all(&text, "");
    let text = COMMENT.replace_all(&text, "");
    let text = CODE.replace_all(&text, "");
    let text = HEADING.replace_all(&text, "");
    strip(&WS.replace_all(&text, " ")).to_string()
}

/// True when body is effectively only links / headings (thin page).
pub fn is_just_links(body: &str, min_prose: usize) -> bool {
    leftover_prose(body).chars().count() < min_prose
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn legacy_parser_handles_lists_and_maps() {
        let text = "---\ntitle: \"Hello\"\ntags:\n  - a\n  - 'b'\nrelates_to:\n  - path: x.md\n    role: parent\nempty: []\n---\nbody";
        let (meta, body) = split_fm(text);
        assert_eq!(
            Value::Object(meta),
            json!({"title": "Hello", "tags": ["a", "b"], "relates_to": [{"path": "x.md", "role": "parent"}], "empty": []})
        );
        assert_eq!(body, "\nbody");
        assert_eq!(split_fm("no fm").0.len(), 0);
        assert_eq!(split_fm("---\na: \"\n---\n").0.get("a"), Some(&json!("")));
    }

    #[test]
    fn v2_is_strict() {
        let (meta, _) = split_fm_v2("---\na: yes\nd: 2020-01-01\nn: 3\n---\n").unwrap();
        assert_eq!(Value::Object(meta), json!({"a": "yes", "d": "2020-01-01", "n": 3}));
        let err = |t: &str| split_fm_v2(t).unwrap_err().0;
        assert_eq!(err("---\na: 1\na: 2\n---\n"), "duplicate key 'a'");
        assert_eq!(err("---\n- a\n---\n"), "frontmatter must be a mapping");
        assert_eq!(err("---\n1: x\n---\n"), "frontmatter keys must be strings");
        assert_eq!(err("---\na: &x 1\nb: *x\n---\n"), "YAML aliases are not supported");
        assert_eq!(err("---\na: !foo x\n---\n"), "unsupported YAML tag !foo");
        assert_eq!(err("---\ng: .inf\n---\n"), "non-finite number in frontmatter");
        assert_eq!(
            err("---\na: !!timestamp 2020-01-01\n---\n"),
            "unsupported frontmatter value type date"
        );
        assert!(err("---\na: [\n---\n").starts_with("invalid YAML frontmatter: "));
        let deep = format!("---\na: {}1{}\n---\n", "[".repeat(40), "]".repeat(40));
        assert_eq!(err(&deep), "frontmatter nesting exceeds limit");
    }

    #[test]
    fn opener_needs_a_line_break() {
        assert!(split_fm("--- \ntype: raw\n---\n").0.is_empty());
        assert!(split_fm_v2("---type: raw\n---\n").unwrap().0.is_empty());
        assert_eq!(split_fm("---\rtype: raw\n---\n").0.get("type"), Some(&json!("raw")));
    }

    #[test]
    fn read_header_matches_python() {
        let dir = crate::core::pyval::test_dir("fm-read-header");
        let ok = |name: &str, bytes: &[u8], v1: Value, v2: Value| {
            let p = dir.join(format!("{name}.md"));
            std::fs::write(&p, bytes).unwrap();
            assert_eq!(Value::Object(read_header(&p, "1.0").unwrap()), v1, "{name} 1.0");
            assert_eq!(Value::Object(read_header(&p, "2.0").unwrap()), v2, "{name} 2.0");
        };
        ok(
            "crlf",
            b"---\r\ntype: raw\r\ntitle: x\r\n---\r\nbody",
            json!({"type": "raw", "title": "x"}),
            json!({"type": "raw", "title": "x"}),
        );
        ok(
            "cr",
            b"---\rtype: note\rsensitivity: restricted\r---\rbody",
            json!({"type": "note", "sensitivity": "restricted"}),
            json!({"type": "note", "sensitivity": "restricted"}),
        );
        ok(
            "quoted",
            b"---\n\"type\": raw\ntitle: a\n---\nbody",
            json!({"\"type\"": "raw", "title": "a", "type": "raw"}),
            json!({"type": "raw", "title": "a"}),
        );
        ok(
            "flow",
            b"---\n{type: raw}\n---\n",
            json!({"{type": "raw}", "type": "raw"}),
            json!({"type": "raw"}),
        );
        ok(
            "lifecycle",
            b"---\nkva: '1'\nstatus: \"active\"\ntitle: t\n---\n",
            json!({"kva": "1", "status": "active", "title": "t"}),
            json!({"kva": "1", "status": "active", "title": "t"}),
        );
        ok("no_fm", b"--- \ntype: raw\n---\n", json!({}), json!({}));
        ok("empty", b"", json!({}), json!({}));
        ok(
            "crlf_close_cr",
            b"---\r\ntitle: x\r\n---\rmore",
            json!({"title": "x"}),
            json!({"title": "x"}),
        );
        ok(
            "dash4",
            b"---\ntitle: x\n----\ntype: raw\n---\n",
            json!({"title": "x"}),
            json!({"title": "x"}),
        );
        ok(
            "cr_only_open",
            b"---\r\r\ntype: raw\r\n---",
            json!({"type": "raw"}),
            json!({"type": "raw"}),
        );
        ok(
            "eof_delim",
            b"---\ntype: Raw\n---",
            json!({"type": "Raw"}),
            json!({"type": "Raw"}),
        );
        let legacy = |name: &str, bytes: &[u8], v1: Value| {
            let p = dir.join(format!("{name}.md"));
            std::fs::write(&p, bytes).unwrap();
            assert_eq!(Value::Object(read_header(&p, "1.0").unwrap()), v1, "{name} 1.0");
            let e = read_header(&p, "2.0").unwrap_err().to_string();
            assert!(e.starts_with("invalid YAML frontmatter: "), "{name} 2.0: {e}");
        };
        legacy(
            "comment",
            b"---\ntitle: Retry: policy\ntype: 'raw' # c\n---\n",
            json!({"title": "Retry: policy", "type": "raw"}),
        );
        legacy(
            "block",
            b"---\ntitle: Retry: policy\ntype: >-\n  raw\n---\n",
            json!({"title": "Retry: policy", "type": "raw"}),
        );
        legacy(
            "restricted",
            b"---\ntitle: a: b\n'sensitivity': Restricted\n---\n",
            json!({"title": "a: b", "'sensitivity'": "Restricted", "sensitivity": "Restricted"}),
        );
        legacy(
            "docend",
            b"---\ntitle: a: b\n...\ntype: raw\n---\n",
            json!({"title": "a: b", "type": "raw"}),
        );
        legacy(
            "explicit",
            b"---\ntitle: a: b\n? type\n: raw\n---\n",
            json!({"title": "a: b", "": "raw", "type": "raw"}),
        );
        legacy(
            "plain",
            b"---\ntitle: a: b\ntype:raw\n---\n",
            json!({"title": "a: b", "type": "raw"}),
        );
        let err = |name: &str, bytes: &[u8], version: &str| {
            let p = dir.join(format!("{name}.md"));
            std::fs::write(&p, bytes).unwrap();
            read_header(&p, version).unwrap_err().to_string()
        };
        let nonstr = b"---\ntitle: a: b\ntype: [raw]\n---\n";
        assert_eq!(err("nonstr", nonstr, "1.0"), "frontmatter type must be a string");
        assert_eq!(
            err("nonstr_v", b"---\ntype: 3\n---\n", "1.0"),
            "frontmatter type must be a string"
        );
        assert_eq!(
            err("nonstr_v", b"---\ntype: 3\n---\n", "2.0"),
            "frontmatter type must be a string"
        );
        assert_eq!(
            err("null_v2", b"---\ntype:\n---\n", "2.0"),
            "frontmatter type must be a string"
        );
        assert_eq!(
            err("unterminated", b"---\ntype: raw\n", "1.0"),
            "unterminated frontmatter"
        );
        assert_eq!(
            err("utf8", b"---\ntitle: \xff\n---\n", "2.0"),
            "invalid UTF-8 in frontmatter"
        );
        let closed = err("closed", b"---\ntitle: a: b\n\"type\": [\n---\n", "1.0");
        assert!(closed.starts_with("invalid YAML frontmatter: "), "{closed}");
        let mut big = b"---\n".to_vec();
        big.extend(std::iter::repeat_n(b'a', MAX_FRONTMATTER_BYTES + 10));
        assert_eq!(err("big", &big, "1.0"), "frontmatter exceeds size limit");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn legacy_entries_match_python() {
        assert_eq!(
            legacy_entries("title: a\ntags:\n  - x\n  - y\n# c\n\ntype: raw"),
            vec![
                vec!["title: a"],
                vec!["tags:", "  - x", "  - y", "# c", ""],
                vec!["type: raw"]
            ]
        );
        assert_eq!(
            legacy_entries("  a: 1\n  b:\n    - c\n...\nd: 2\n... # end\n\te: 3"),
            vec![vec!["  a: 1"], vec!["  b:", "    - c"], vec!["d: 2", "\te: 3"]]
        );
        assert_eq!(
            legacy_entries("? type\n: raw\n\"x\": [1,\n  2]"),
            vec![vec!["? type", ": raw"], vec!["\"x\": [1,", "  2]"]]
        );
        assert_eq!(
            legacy_entries("# lead\n  a: 1\nb: 2\n"),
            vec![vec!["# lead"], vec!["  a: 1"], vec!["b: 2"]]
        );
        let meta = |v: Value| v.as_object().unwrap().clone();
        assert!(is_raw_type(&meta(json!({"type": " Raw"}))));
        assert!(!is_raw_type(&meta(json!({"type": null}))));
        assert!(!is_raw_type(&meta(json!({"type": 1}))));
    }

    #[test]
    fn safe_yaml_bounds_depth_during_the_scan() {
        let at_limit = format!("---\na: {}1{}\n---\n", "[".repeat(31), "]".repeat(31));
        assert!(split_fm_v2(&at_limit).is_ok());
        let over = format!("---\na: {}1{}\n---\n", "[".repeat(33), "]".repeat(33));
        assert_eq!(split_fm_v2(&over).unwrap_err().0, "frontmatter nesting exceeds limit");
        // The scan fails on depth before it reaches a later alias.
        let first = format!("---\na: {}1{}\nb: &x 1\nc: *x\n---\n", "[".repeat(34), "]".repeat(34));
        assert_eq!(split_fm_v2(&first).unwrap_err().0, "frontmatter nesting exceeds limit");
        let scan_ok = format!("---\na: {}1{}\nb: &x 1\nc: *x\n---\n", "[".repeat(32), "]".repeat(32));
        assert_eq!(split_fm_v2(&scan_ok).unwrap_err().0, "YAML aliases are not supported");
    }

    #[test]
    fn prose_detection() {
        assert_eq!(leftover_prose("# T\n[[x|y]] [a](b) `c` <!-- d -->  e"), "a e");
        assert!(is_just_links("# Title\n- [[a]]\n- [b](c)\n", 40));
    }
}
