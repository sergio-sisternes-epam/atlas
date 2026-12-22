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
use std::path::Path;
use std::sync::LazyLock;

pub const MAX_FRONTMATTER_BYTES: usize = 1_000_000;
pub const MAX_YAML_EVENTS: usize = 20_000;
pub const MAX_YAML_DEPTH: usize = 32;

pub type Meta = Map<String, Value>;

static LINK_MD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[([^\]]*)\]\([^)]+\)").unwrap());
static WIKILINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[\[([^\]|#]+)(?:[|#][^\]]*)?\]\]").unwrap());
static HTML_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<a[\s\x1c-\x1f][^>]*href=").unwrap());
static NESTED_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\s\x1c-\x1f]{2,}\w").unwrap());
static LIST_ITEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([\s\x1c-\x1f]*)-[\s\x1c-\x1f]+(.*)$").unwrap());
static COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<!--.*?-->").unwrap());
static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`[^`]+`").unwrap());
static HEADING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^#+[\s\x1c-\x1f]+.*$").unwrap());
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
    if !text.starts_with("---") {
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
        || msg.starts_with("unsupported YAML tag ")
        || msg.starts_with("duplicate key ")
    {
        return FrontmatterError(msg.to_string());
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
    if block.len() > MAX_FRONTMATTER_BYTES {
        return Err(FrontmatterError("frontmatter exceeds size limit".into()));
    }
    let mut opts = LoadOpts {
        bools: false,
        timestamps: false,
        strict: true,
        unique_keys: false,
        max_events: Some(MAX_YAML_EVENTS),
    };
    // Pass 1 mirrors the Python event scan (aliases, tags, event limit, syntax);
    // pass 2 is the unique-key load.
    pyyaml::load(block, &opts).map_err(|e| map_yaml_error(&e.0))?;
    opts.unique_keys = true;
    let data = pyyaml::load(block, &opts).map_err(|e| map_yaml_error(&e.0))?;
    match data {
        None | Some(YVal::Null) => Ok((Meta::new(), body.to_string())),
        Some(YVal::Map(items)) => Ok((jsonish_map(&items, 0)?, body.to_string())),
        Some(_) => Err(FrontmatterError("frontmatter must be a mapping".into())),
    }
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
    fn prose_detection() {
        assert_eq!(leftover_prose("# T\n[[x|y]] [a](b) `c` <!-- d -->  e"), "a e");
        assert!(is_just_links("# Title\n- [[a]]\n- [b](c)\n", 40));
    }
}
