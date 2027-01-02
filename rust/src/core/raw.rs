//! Port of `scripts/atlas_cli/core/raw.py`: SGM(R) raw primitive envelopes,
//! LFS pointers, receipts and RAW-* compile checks.

#[path = "raw_util.rs"]
pub mod pyutil;

use crate::core::capabilities::{RAW_GITATTRIBUTES, effective, finding};
use crate::core::gitcmd;
use crate::core::paths::{has_symlink_component, join_under, regular_file};
use crate::core::pyval;
use crate::pyyaml;
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

pub type Obj = Map<String, Value>;

pub static ENVELOPE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}-[a-z0-9][a-z0-9-]{0,79}-[0-9a-f]{8}\.raw\.md\n?\z").unwrap()
});
pub static HASH_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^sha256:[0-9a-f]{64}\n?\z").unwrap());
pub static ULID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9A-HJKMNP-TV-Z]{26}\n?\z").unwrap());
pub static OID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{64}\n?\z").unwrap());
pub static DATE_TIME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})\n?\z").unwrap());
pub const LFS_VERSION_LINE: &[u8] = b"version https://git-lfs.github.com/spec/v1";
pub const MAX_POINTER_BYTES: usize = 200;
pub const MAX_RECEIPT_BYTES: usize = 8192;
pub const MAX_OBJECT_BYTES: i64 = 2 * 1024 * 1024 * 1024;
pub const MAX_HEADER_BYTES: usize = 16384;
pub const MAX_INLINE_BYTES: usize = 262144;
pub const RECEIPTS_DIR: &str = ".atlas/receipts";
pub const UNSAFE_PATH: &str = "must be a non-symlink path inside the store";
pub const DEFERRED: &str = "deferred until payload verification";

pub const REQUIRED_FIELDS: [&str; 10] = [
    "type",
    "title",
    "origin",
    "sensitivity",
    "captured_at",
    "representation",
    "content_hash",
    "content_bytes",
    "redaction",
    "admission",
];
pub const ORIGINS: [&str; 4] = ["internal", "third-party", "user", "derived"];
pub const SENSITIVITIES: [&str; 3] = ["public", "internal", "restricted"];
pub const REPRESENTATIONS: [&str; 3] = ["verbatim", "extracted", "none"];
pub const REDACTIONS: [&str; 2] = ["none", "transformed"];
pub const SKIP_WALK: [&str; 6] = [".git", ".atlas", ".atlas-index", "templates", "mesh", "schema.d"];
pub const CREDENTIAL_PARAMS: [&str; 26] = [
    "token",
    "access_token",
    "id_token",
    "refresh_token",
    "auth",
    "authorization",
    "api_key",
    "apikey",
    "key",
    "secret",
    "client_secret",
    "password",
    "passwd",
    "sig",
    "signature",
    "x-amz-signature",
    "x-amz-credential",
    "x-amz-security-token",
    "x-goog-signature",
    "x-goog-credential",
    "sv",
    "se",
    "sp",
    "skoid",
    "sktid",
    "code",
];

#[derive(Clone, Debug, PartialEq)]
pub struct RawError(pub String);

impl std::fmt::Display for RawError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// `load_yaml`: SafeLoader without the timestamp resolver that rejects
/// duplicate and unhashable mapping keys; `Ok(None)` for an empty document.
pub fn load_yaml(text: &str) -> Result<Option<Value>, pyyaml::YamlError> {
    let opts = pyyaml::LoadOpts {
        timestamps: false,
        unique_keys: true,
        ..Default::default()
    };
    match pyyaml::load_json(text, &opts) {
        Err(e) if e.0.starts_with("duplicate key ") || e.0 == "found an unhashable key" => {
            Err(pyyaml::YamlError(format!("while constructing a mapping\n{}", e.0)))
        }
        result => result,
    }
}

/// First line of a YAML error's `str()`.
pub fn yaml_error_line(e: &pyyaml::YamlError) -> String {
    e.0.lines().next().unwrap_or("").to_string()
}

#[derive(Clone, Debug, Default)]
pub struct Envelope {
    pub path: String,
    pub data: Vec<u8>,
    pub frontmatter: Vec<u8>,
    pub body: Vec<u8>,
    pub meta: Obj,
    pub error: Option<String>,
}

impl Envelope {
    pub fn new(path: &str, data: Vec<u8>) -> Self {
        Envelope {
            path: path.to_string(),
            data,
            ..Default::default()
        }
    }

    pub fn stem(&self) -> String {
        let name = self.path.rsplit('/').next().unwrap_or("");
        name.strip_suffix(".raw.md").unwrap_or(name).to_string()
    }

    pub fn content_hash(&self) -> String {
        or_str(self.meta.get("content_hash"))
    }

    pub fn representation(&self) -> String {
        or_str(self.meta.get("representation"))
    }
}

/// `str(value or "")`.
pub fn or_str(v: Option<&Value>) -> String {
    match v {
        Some(x) if pyval::truthy(x) => pyval::str_(x),
        _ => String::new(),
    }
}

pub fn sha256_hex(data: &[u8]) -> String {
    crate::util::sha256_hex(data)
}

pub fn sha256_tag(data: &[u8]) -> String {
    format!("sha256:{}", sha256_hex(data))
}

fn find_bytes(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from > hay.len() {
        return None;
    }
    hay[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|i| i + from)
}

/// `(frontmatter incl. delimiters, yaml bytes, body)`.
pub type EnvelopeParts = (Vec<u8>, Vec<u8>, Vec<u8>);

/// Split an envelope into [`EnvelopeParts`].
pub fn split_envelope(data: &[u8]) -> Result<EnvelopeParts, RawError> {
    if !data.starts_with(b"---\n") {
        return Err(RawError("envelope must start with a '---' line".into()));
    }
    if data.len() >= 8 && &data[4..8] == b"---\n" {
        return Ok((data[..8].to_vec(), Vec::new(), data[8..].to_vec()));
    }
    let Some(idx) = find_bytes(data, b"\n---\n", 3) else {
        if data.ends_with(b"\n---") {
            return Err(RawError("closing '---' line must end with a newline".into()));
        }
        return Err(RawError("envelope has no closing '---' line".into()));
    };
    let end = idx + 5;
    Ok((data[..end].to_vec(), data[4..idx + 1].to_vec(), data[end..].to_vec()))
}

pub fn parse_envelope(rel_path: &str, data: Vec<u8>) -> Envelope {
    let mut env = Envelope::new(rel_path, data);
    let (fm, yml, body) = match split_envelope(&env.data) {
        Ok(x) => x,
        Err(e) => {
            env.error = Some(e.0);
            return env;
        }
    };
    env.frontmatter = fm;
    env.body = body;
    let meta = if yml.is_empty() {
        Value::Object(Obj::new())
    } else {
        let text = match std::str::from_utf8(&yml) {
            Ok(t) => t,
            Err(_) => {
                let msg = pyval::utf8_decode_error(&yml).unwrap_or_default();
                env.error = Some(format!("invalid envelope YAML: {}", msg.lines().next().unwrap_or("")));
                return env;
            }
        };
        match load_yaml(text) {
            Ok(v) => v.unwrap_or(Value::Null),
            Err(e) => {
                env.error = Some(format!("invalid envelope YAML: {}", yaml_error_line(&e)));
                return env;
            }
        }
    };
    match meta {
        Value::Object(m) => env.meta = m,
        _ => env.error = Some("envelope frontmatter must be a mapping".into()),
    }
    env
}

/// True for an absolute/`..` path or one crossing a symlink under `root`.
pub fn unsafe_path(root: &Path, rel_path: &str) -> bool {
    join_under(root, &[rel_path]).is_none() || has_symlink_component(root, &[rel_path])
}

pub fn read_envelope(root: &Path, rel_path: &str) -> std::io::Result<Envelope> {
    read_envelope_opts(root, rel_path, false)
}

/// `read_envelope(root, rel_path, header_only=)`: bounded reads only.
pub fn read_envelope_opts(root: &Path, rel_path: &str, header_only: bool) -> std::io::Result<Envelope> {
    let path = root.join(rel_path);
    if unsafe_path(root, rel_path) || !regular_file(&path) {
        let mut env = Envelope::new(rel_path, Vec::new());
        env.error = Some(format!("raw envelope {UNSAFE_PATH}"));
        return Ok(env);
    }
    let mut source = std::fs::File::open(&path)?;
    let data = if header_only {
        let mut reader = std::io::BufReader::new(source);
        let mut header: Vec<u8> = Vec::new();
        while header.len() <= MAX_HEADER_BYTES {
            let mut line = Vec::new();
            let limit = (MAX_HEADER_BYTES + 1 - header.len()) as u64;
            std::io::BufRead::read_until(&mut (&mut reader).take(limit), b'\n', &mut line)?;
            if line.is_empty() {
                break;
            }
            header.extend_from_slice(&line);
            if line == b"---\n" && header.len() > line.len() {
                break;
            }
        }
        header
    } else {
        let mut data = Vec::new();
        (&mut source)
            .take((MAX_HEADER_BYTES + MAX_INLINE_BYTES + 1) as u64)
            .read_to_end(&mut data)?;
        data
    };
    Ok(parse_envelope(rel_path, data))
}

/// `(oid, size)` for a valid Git LFS v1 pointer.
pub fn parse_lfs_pointer(data: &[u8]) -> Option<(String, i64)> {
    if data.len() >= MAX_POINTER_BYTES || !data.ends_with(b"\n") {
        return None;
    }
    let lines: Vec<&[u8]> = data[..data.len() - 1].split(|b| *b == b'\n').collect();
    if lines.is_empty() || lines[0] != LFS_VERSION_LINE {
        return None;
    }
    let mut keys: BTreeMap<&[u8], &[u8]> = BTreeMap::new();
    let mut order: Vec<&[u8]> = Vec::new();
    for line in &lines[1..] {
        let sp = line.iter().position(|b| *b == b' ')?;
        let (k, v) = (&line[..sp], &line[sp + 1..]);
        if keys.contains_key(k) {
            return None;
        }
        keys.insert(k, v);
        order.push(k);
    }
    let mut sorted = order.clone();
    sorted.sort();
    let extra: Vec<&&[u8]> = keys.keys().filter(|k| **k != b"oid" && **k != b"size").collect();
    if order != sorted || (!extra.is_empty() && !extra.iter().all(|k| k.starts_with(b"ext-"))) {
        return None;
    }
    let oid = keys.get(&b"oid"[..]).copied().unwrap_or(b"");
    let size = keys.get(&b"size"[..]).copied().unwrap_or(b"");
    if !oid.starts_with(b"sha256:") {
        return None;
    }
    let hex = String::from_utf8_lossy(&oid[7..]).into_owned();
    if !OID_RE.is_match(&hex) {
        return None;
    }
    if size.is_empty() || !size.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let size: i64 = std::str::from_utf8(size).ok()?.parse().ok()?;
    Some((hex, size))
}

/// Pointer bytes recorded for `rel_path` in the Git index (what `git lfs` cleaned), if any.
fn index_pointer(root: &Path, rel_path: &str) -> Option<Vec<u8>> {
    let proc = gitcmd::git(
        root,
        &["--literal-pathspecs", "ls-files", "-s", "-z", "--", rel_path],
        false,
        None,
    )
    .ok()?;
    let entries: Vec<&[u8]> = if proc.code == 0 {
        proc.stdout.split(|b| *b == 0).filter(|e| !e.is_empty()).collect()
    } else {
        Vec::new()
    };
    if entries.len() != 1 {
        return None;
    }
    let e = entries[0];
    let (head, name) = match e.iter().position(|b| *b == b'\t') {
        Some(i) => (&e[..i], &e[i + 1..]),
        None => (e, &b""[..]),
    };
    let fields: Vec<&[u8]> = head
        .split(|b| b.is_ascii_whitespace())
        .filter(|f| !f.is_empty())
        .collect();
    if fields.len() != 3 || fields[2] != b"0" || name != rel_path.as_bytes() {
        return None;
    }
    let blob = String::from_utf8_lossy(fields[1]).into_owned();
    let size = gitcmd::git(root, &["cat-file", "-s", &blob], false, None).ok()?;
    if size.code != 0 {
        return None;
    }
    let st = String::from_utf8_lossy(&size.stdout).trim().to_string();
    let n: i64 = if st.is_empty() { 0 } else { pyval::parse_int_str(&st)? };
    if n >= MAX_POINTER_BYTES as i64 {
        return None;
    }
    let data = gitcmd::git(root, &["cat-file", "blob", &blob], false, None).ok()?;
    if data.code == 0 { Some(data.stdout) } else { None }
}

/// `((oid, size) | None, hydrated)` for a `.raw.blob` in the working tree. A
/// smudged checkout supplies only size metadata here; the selected reader must
/// verify its bytes separately.
pub fn read_payload_pointer(root: &Path, rel_path: &str) -> std::io::Result<(Option<(String, i64)>, bool)> {
    let path = root.join(rel_path);
    let size = std::fs::metadata(&path)?.len() as i64;
    let indexed = index_pointer(root, rel_path);
    let tracked = indexed.as_deref().filter(|d| !d.is_empty()).and_then(parse_lfs_pointer);
    if let Some(tracked) = tracked
        && size == tracked.1
    {
        // Even a hydrated object can have the exact length of its pointer.
        return Ok((Some(tracked), true));
    }
    if size < MAX_POINTER_BYTES as i64 {
        let mut head = Vec::new();
        std::fs::File::open(&path)?
            .take(MAX_POINTER_BYTES as u64)
            .read_to_end(&mut head)?;
        if let Some(ptr) = parse_lfs_pointer(&head) {
            return Ok((Some(ptr), false));
        }
    }
    Ok((None, false))
}

/// Where payload bytes come from: a worktree path, in-memory bytes, or the LFS object.
pub enum PayloadSource {
    Path(PathBuf),
    Bytes(Vec<u8>),
}

/// `_payload_source(root, rel, ptr, hydrated)`.
pub fn payload_source(root: &Path, rel: &str, ptr: &(String, i64), hydrated: bool) -> Option<PayloadSource> {
    if hydrated {
        let path = root.join(rel);
        if ptr.1 >= MAX_POINTER_BYTES as i64 {
            return Some(PayloadSource::Path(path));
        }
        let Some(indexed) = index_pointer(root, rel).filter(|i| ptr.1 == i.len() as i64) else {
            return Some(PayloadSource::Path(path));
        };
        // Python reads the whole file here; an unreadable file raises.
        let data = std::fs::read(&path).unwrap_or_default();
        if data != indexed {
            return Some(PayloadSource::Bytes(data));
        }
    }
    gitcmd::lfs_object_path(root, &ptr.0)
        .ok()
        .flatten()
        .map(PayloadSource::Path)
}

pub fn make_lfs_pointer(oid: &str, size: i64) -> Vec<u8> {
    let mut v = LFS_VERSION_LINE.to_vec();
    v.extend_from_slice(format!("\noid sha256:{oid}\nsize {size}\n").as_bytes());
    v
}

/// 1-based line addressing: each element keeps its line terminator.
pub fn line_spans(text: &[u8]) -> Vec<&[u8]> {
    pyutil::splitlines_keepends(text)
}

pub fn credential_in_uri(uri: &str) -> Option<String> {
    let parts = match pyutil::urlsplit(uri) {
        Ok(p) => p,
        Err(_) => return Some("source.uri is not a parseable URI".into()),
    };
    if parts.netloc.contains('@') {
        return Some("source.uri carries userinfo".into());
    }
    for (key, _) in pyutil::parse_qsl(&parts.query) {
        if CREDENTIAL_PARAMS.contains(&key.to_lowercase().as_str()) {
            return Some(format!(
                "source.uri carries a token-like or signing query parameter ({key})"
            ));
        }
    }
    static FRAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(access_token|id_token|token)=").unwrap());
    if !parts.fragment.is_empty() && FRAG.is_match(&parts.fragment) {
        return Some("source.uri fragment carries a token".into());
    }
    None
}

/// `(envelopes, payloads)` store-relative POSIX paths, sorted. With
/// `check_type`, a non-alias regular `*.md` file whose bounded header is
/// `type: raw` is also an envelope.
pub fn iter_raw_files(
    root: &Path,
    include_staging: bool,
    staging_dir: &str,
    check_type: bool,
) -> (Vec<String>, Vec<String>) {
    let mut envelopes = Vec::new();
    let mut payloads = Vec::new();
    let captures = check_type.then(|| crate::core::paths::store_raw_captures(root, false));
    let legacy = crate::core::legacy_raw::legacy_pages(root);
    let staging = Path::new(staging_dir).components().collect::<PathBuf>();
    crate::core::projection::os_walk(root, &mut |here, dirnames, filenames| {
        let rel_dir = here.strip_prefix(root).map(Path::to_path_buf).unwrap_or_default();
        if rel_dir.as_os_str().is_empty() {
            dirnames.retain(|d| !SKIP_WALK.contains(&d.as_str()));
        }
        dirnames.retain(|d| (include_staging || rel_dir.join(d) != staging) && !here.join(d).is_symlink());
        for name in filenames {
            let rel = if rel_dir.as_os_str().is_empty() {
                name.clone()
            } else {
                format!("{}/{name}", rel_dir.to_string_lossy().replace('\\', "/"))
            };
            if name.ends_with(".raw.md") {
                if !legacy.contains(&rel) {
                    envelopes.push(rel);
                }
            } else if name.ends_with(".raw.blob") {
                payloads.push(rel);
            } else if let Some(captures) = &captures
                && name.ends_with(".md")
            {
                let path = here.join(name);
                let Ok(st) = crate::fsx::lstat(&path) else {
                    continue;
                };
                if !st.file_type().is_file() {
                    continue;
                }
                if !matches!(captures.aliased_by(&st), Ok(false)) {
                    continue;
                }
                if let Ok(meta) = crate::core::frontmatter::read_header(&path, "1.0")
                    && crate::core::frontmatter::is_raw_type(&meta)
                {
                    envelopes.push(rel);
                }
            }
        }
    });
    envelopes.sort();
    payloads.sort();
    (envelopes, payloads)
}

pub fn is_raw_path(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or("");
    name.ends_with(".raw.md") || name.ends_with(".raw.blob")
}

/// `is_raw_path(path, root)`: a legacy `*.raw.md` page is an ordinary page.
pub fn is_raw_path_in(path: &str, root: &Path) -> bool {
    let name = path.rsplit('/').next().unwrap_or("");
    if name.ends_with(".raw.md") && crate::core::legacy_raw::legacy_pages(root).contains(path) {
        return false;
    }
    is_raw_path(path)
}

// ---------------------------------------------------------------- receipts

#[derive(Clone, Debug)]
pub struct Receipt {
    pub path: String,
    pub data: Obj,
    pub size: usize,
}

/// A findings-ready `(path, msg)` problem.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub path: String,
    pub msg: String,
}

fn prob(path: &str, msg: String) -> Problem {
    Problem {
        path: path.to_string(),
        msg,
    }
}

pub fn first_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Index `.atlas/receipts/YYYY/<receipt_id>.receipt.json` by receipt_id (insertion ordered).
pub fn load_receipts(root: &Path) -> (Vec<(String, Receipt)>, Vec<Problem>) {
    let base = root.join(RECEIPTS_DIR);
    let mut receipts: Vec<(String, Receipt)> = Vec::new();
    let mut problems = Vec::new();
    if has_symlink_component(root, &[RECEIPTS_DIR]) {
        problems.push(prob(RECEIPTS_DIR, format!("receipts directory {UNSAFE_PATH}")));
        return (receipts, problems);
    }
    if !base.is_dir() {
        return (receipts, problems);
    }
    let mut all = pyutil::rglob_all(&base);
    pyutil::sort_paths(&mut all);
    for path in all {
        let rel = path
            .strip_prefix(root)
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if crate::core::paths::is_symlink_entry(&path) {
            problems.push(prob(&rel, format!("receipt path {UNSAFE_PATH}")));
            continue;
        }
        if !regular_file(&path) {
            continue;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name.ends_with(".receipt.json.sig") {
            problems.push(prob(
                &rel,
                "detached receipt signature sidecars are invalid in receipt_version 1".into(),
            ));
            continue;
        }
        if !name.ends_with(".receipt.json") {
            continue;
        }
        let mut raw = Vec::new();
        let read = std::fs::File::open(&path).and_then(|f| f.take(MAX_RECEIPT_BYTES as u64 + 1).read_to_end(&mut raw));
        if read.is_err() {
            continue;
        }
        if raw.len() > MAX_RECEIPT_BYTES {
            problems.push(prob(&rel, format!("receipt exceeds {MAX_RECEIPT_BYTES} bytes")));
            continue;
        }
        // Duplicate JSON keys are rejected at every depth (`_unique_json_pairs`).
        let data = std::str::from_utf8(&raw)
            .ok()
            .and_then(|t| crate::core::jsonutil::loads_strict(t).ok());
        let Some(data) = data else {
            problems.push(prob(&rel, "receipt is not valid UTF-8 JSON".into()));
            continue;
        };
        let Value::Object(data) = data else {
            problems.push(prob(&rel, "receipt must be a JSON object".into()));
            continue;
        };
        let rid = or_str(data.get("receipt_id"));
        if rel != receipt_path_for(&data) {
            problems.push(prob(
                &rel,
                format!("receipt path must be {RECEIPTS_DIR}/<issued_at UTC year>/{rid}.receipt.json"),
            ));
        }
        if get_receipt(&receipts, &rid).is_some() {
            problems.push(prob(&rel, "duplicate receipt_id".into()));
        }
        if !rid.is_empty() {
            let rec = Receipt {
                path: rel,
                data,
                size: raw.len(),
            };
            match receipts.iter_mut().find(|(k, _)| *k == rid) {
                Some(slot) => slot.1 = rec,
                None => receipts.push((rid, rec)),
            }
        }
    }
    (receipts, problems)
}

/// Receipt ids whose `.receipt.json` file was rejected by [`load_receipts`].
pub fn invalid_receipt_ids(problems: &[Problem]) -> BTreeSet<String> {
    const SUFFIX: &str = ".receipt.json";
    problems
        .iter()
        .filter_map(|p| {
            let name = Path::new(&p.path).file_name()?.to_string_lossy().into_owned();
            name.strip_suffix(SUFFIX).map(str::to_string)
        })
        .collect()
}

pub fn get_receipt<'a>(receipts: &'a [(String, Receipt)], rid: &str) -> Option<&'a Receipt> {
    receipts.iter().find(|(k, _)| k == rid).map(|(_, r)| r)
}

/// Canonical receipt path, or `""` when `issued_at` is not a zoned RFC 3339 timestamp.
pub fn receipt_path_for(receipt: &Obj) -> String {
    let Ok(t) = crate::core::receipts::timestamp(receipt.get("issued_at"), false) else {
        return String::new();
    };
    format!(
        "{RECEIPTS_DIR}/{:04}/{}.receipt.json",
        chrono::Datelike::year(&t),
        pyval::str_(receipt.get("receipt_id").unwrap_or(&Value::Null))
    )
}

pub fn receipt_location_matches(root: &Path, env: &Envelope, rec: &Receipt) -> bool {
    rec.size <= MAX_RECEIPT_BYTES
        && rec.path == receipt_path_for(&rec.data)
        && match rec.data.get("artifact_path") {
            Some(Value::String(a)) => {
                *a == env.path || crate::core::redirects::resolve_path(root, a).as_deref() == Some(env.path.as_str())
            }
            _ => false,
        }
}

// ---------------------------------------------------------------- attributes

fn attr_lines(text: &str) -> Vec<(String, Vec<String>)> {
    let mut rows = Vec::new();
    for line in crate::util::splitlines(text) {
        let s = pyval::strip(line);
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        let parts: Vec<String> = s.split_whitespace().map(str::to_string).collect();
        rows.push((parts[0].clone(), parts[1..].to_vec()));
    }
    rows
}

fn show(v: Option<&str>) -> String {
    v.map(str::to_string).unwrap_or_else(|| "None".into())
}

fn attr_problem(problems: &mut Vec<(String, String)>, path: &str, get: &dyn Fn(&str) -> Option<String>, git: bool) {
    let (f, t) = (get("filter"), get("text"));
    if path.ends_with(".raw.md") {
        if f.as_deref() != Some("unset") || t.as_deref() != Some("unset") {
            let lead = if git {
                "git check-attr shows"
            } else {
                ".gitattributes resolves"
            };
            problems.push((
                path.to_string(),
                format!(
                    "{lead} filter={} text={} (expected unset/unset)",
                    show(f.as_deref()),
                    show(t.as_deref())
                ),
            ));
        }
    } else if t.as_deref() != Some("unset")
        || ["filter", "diff", "merge"]
            .iter()
            .any(|k| get(k).as_deref() != Some("lfs"))
    {
        let lead = if git { "git check-attr" } else { ".gitattributes" };
        problems.push((
            path.to_string(),
            format!("{lead} expected filter=lfs diff=lfs merge=lfs -text"),
        ));
    }
}

/// `(path, msg)` pairs for the storage boundary (RAW-ATTRIBUTES).
pub fn attribute_problems(root: &Path, raw_paths: &[String], require_lines: bool) -> Vec<(String, String)> {
    let mut problems: Vec<(String, String)> = Vec::new();
    let ga = root.join(".gitattributes");
    let text = if regular_file(&ga) {
        std::fs::read(&ga)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default()
    } else {
        String::new()
    };
    if require_lines {
        let present: BTreeSet<&str> = crate::util::splitlines(&text).into_iter().collect();
        for line in RAW_GITATTRIBUTES {
            if !present.contains(line) {
                problems.push((
                    ".gitattributes".into(),
                    format!(
                        "root .gitattributes must contain the exact line {}",
                        crate::pyjson::py_repr_str(line)
                    ),
                ));
            }
        }
    }
    let mut probes: Vec<String> = vec!["sample.raw.md".into(), "sample.raw.blob".into()];
    probes.extend(raw_paths.iter().filter(|p| is_raw_path(p)).cloned());
    if gitcmd::is_repo(root) {
        // Check overrides even in empty folders, before their first capture.
        let join = |folder: &str, name: &str| -> String {
            match (folder.is_empty(), name.is_empty()) {
                (true, _) => name.to_string(),
                (_, true) => folder.to_string(),
                _ => format!("{folder}/{name}"),
            }
        };
        let mut found: Vec<(String, PathBuf)> = Vec::new();
        crate::core::projection::os_walk(root, &mut |dir, dirs, files| {
            dirs.retain(|d| !SKIP_WALK.contains(&d.as_str()));
            if files.iter().any(|f| f == ".gitattributes") {
                let folder = dir
                    .strip_prefix(root)
                    .map(|r| r.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                found.push((folder, dir.join(".gitattributes")));
            }
        });
        for (folder, attrs_file) in found {
            if !regular_file(&attrs_file) {
                problems.push((join(&folder, ".gitattributes"), "unsafe attributes file".into()));
                continue;
            }
            probes.push(join(&folder, "sample.raw.md"));
            probes.push(join(&folder, "sample.raw.blob"));
            let body = std::fs::read(&attrs_file)
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default();
            for (pattern, _) in attr_lines(&body) {
                let sample = pattern
                    .trim_start_matches('/')
                    .replace("**/", "")
                    .replace('*', "sample")
                    .replace('?', "x");
                if Path::new(&sample)
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
                {
                    continue;
                }
                let sample_path: String = Path::new(&sample)
                    .components()
                    .filter(|c| !matches!(c, std::path::Component::CurDir))
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                if is_raw_path(&sample) {
                    probes.push(join(&folder, &sample_path));
                }
                let prefix = sample.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
                let prefix: String = Path::new(prefix)
                    .components()
                    .filter(|c| !matches!(c, std::path::Component::CurDir))
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                for name in ["sample.raw.md", "sample.raw.blob"] {
                    probes.push(join(&join(&folder, &prefix), name));
                }
            }
        }
        let mut unique: Vec<String> = Vec::new();
        for p in probes {
            if !unique.contains(&p) {
                unique.push(p);
            }
        }
        let probes = unique;
        let attrs = match gitcmd::check_attr(root, &probes, &["filter", "text", "diff", "merge"]) {
            Ok(a) => a,
            Err(e) => {
                problems.push((".gitattributes".into(), format!("git check-attr failed: {}", e.0)));
                return problems;
            }
        };
        for path in &probes {
            let a: BTreeMap<String, String> = attrs
                .iter()
                .find(|(p, _)| p == path)
                .map(|(_, v)| v.iter().cloned().collect())
                .unwrap_or_default();
            attr_problem(&mut problems, path, &|k| a.get(k).cloned(), true);
        }
    } else {
        let rows = attr_lines(&text);
        for path in &probes {
            let name = path.rsplit('/').next().unwrap_or("");
            let mut state: Vec<(String, String)> = Vec::new();
            fn set(state: &mut Vec<(String, String)>, k: &str, v: &str) {
                match state.iter_mut().find(|(x, _)| x == k) {
                    Some(slot) => slot.1 = v.to_string(),
                    None => state.push((k.to_string(), v.to_string())),
                }
            }
            for (pattern, attrs_) in &rows {
                let pat = pattern.trim_start_matches('/');
                let target = if pat.contains('/') { path.as_str() } else { name };
                if !(pyutil::fnmatchcase(target, pat) || pyutil::fnmatchcase(path, &pat.replace("**/", ""))) {
                    continue;
                }
                for attr in attrs_ {
                    if let Some(a) = attr.strip_prefix('-') {
                        set(&mut state, a, "unset");
                    } else if let Some((k, v)) = attr.split_once('=') {
                        set(&mut state, k, v);
                    } else if let Some(a) = attr.strip_prefix('!') {
                        state.retain(|(x, _)| x != a);
                    } else {
                        set(&mut state, attr, "set");
                    }
                }
            }
            let get = |k: &str| state.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone());
            attr_problem(&mut problems, path, &get, false);
        }
    }
    dedupe(problems)
}

fn dedupe(items: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for it in items {
        if seen.insert(it.clone()) {
            out.push(it);
        }
    }
    out
}

// ---------------------------------------------------------------- immutability

/// Published raw envelopes/payloads changed or deleted outside identical-blob relocation.
pub fn mutation_problems(root: &Path) -> Vec<(String, String)> {
    if !gitcmd::is_repo(root) || gitcmd::head_commit(root).is_none() {
        return Vec::new();
    }
    let receipts_spec = format!(":(glob){RECEIPTS_DIR}/**/*.receipt.json");
    let specs = [":(glob)**/*.raw.md", ":(glob)**/*.raw.blob", receipts_spec.as_str()];
    let mut log_args = vec![
        "--no-replace-objects",
        "-c",
        "core.quotepath=off",
        "log",
        "--first-parent",
        "--full-history",
        "-m",
        "--diff-merges=first-parent",
        "--format=@@%H",
        "--name-status",
        "-M100%",
        "--diff-filter=MDRT",
        "--",
    ];
    log_args.extend(specs);
    let diff = [
        "-c",
        "core.quotepath=off",
        "diff",
        "--name-status",
        "-M100%",
        "--diff-filter=MDRT",
    ];
    let mut staged_args: Vec<&str> = diff.to_vec();
    staged_args.extend(["--cached", "HEAD", "--"]);
    staged_args.extend(specs);
    let mut wt_args: Vec<&str> = diff.to_vec();
    wt_args.extend(["--", specs[0], specs[2]]);
    let mut problems = Vec::new();
    let res = (|| -> Result<(String, String, String), gitcmd::GitError> {
        let log = gitcmd::git_env(root, &log_args, true, None, &gitcmd::NO_GRAFTS)
            .map(|p| String::from_utf8_lossy(&p.stdout).trim().to_string())?;
        // A worktree diff of smudged payloads runs the LFS clean filter. Compare
        // those pointers via the index and stat instead, never via git diff.
        let staged = gitcmd::out(root, &staged_args, true)?;
        let wt = gitcmd::out(root, &wt_args, true)?;
        let blobs = gitcmd::git(root, &["ls-files", "-z", "--", specs[1]], true, None)?.stdout;
        for entry in blobs.split(|b| *b == 0) {
            if entry.is_empty() {
                continue;
            }
            let rel = String::from_utf8_lossy(entry).into_owned();
            if unsafe_path(root, &rel) || !regular_file(&root.join(&rel)) {
                problems.push((
                    rel,
                    "published raw payload deleted or replaced in working tree".to_string(),
                ));
                continue;
            }
            let modified = match read_payload_pointer(root, &rel) {
                Ok((Some(_), true)) => false,
                Ok((Some(_), false)) => std::fs::read(root.join(&rel)).ok() != index_pointer(root, &rel),
                _ => true,
            };
            if modified {
                problems.push((rel, "published raw pointer modified in working tree".to_string()));
            }
        }
        Ok((log, staged, wt))
    })();
    let (log, staged, wt) = match res {
        Ok(x) => x,
        Err(e) => {
            return vec![(
                ".".into(),
                format!("cannot read Git history for raw immutability: {}", e.0),
            )];
        }
    };
    let analysis = crate::core::legacy_raw::analyse_active(root);
    let legacy = &analysis.exempt_paths;
    let mut commit = String::new();
    for line in crate::util::splitlines(&log) {
        if let Some(rest) = line.strip_prefix("@@") {
            commit = rest.to_string();
            continue;
        }
        let path = if line.contains('\t') {
            line.split('\t').nth(1).unwrap_or("")
        } else {
            ""
        };
        if analysis.scan.events.contains(&(commit.clone(), path.to_string())) && legacy.contains(path) {
            continue;
        }
        problems.extend(status_problem(line, &format!("commit {}", first_chars(&commit, 10))));
    }
    for (where_, text) in [("index", &staged), ("working tree", &wt)] {
        for line in crate::util::splitlines(text) {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() > 1 && legacy.contains(parts[1]) && analysis.scan.live.contains(parts[1]) {
                continue;
            }
            problems.extend(status_problem(line, where_));
        }
    }
    problems
}

fn status_problem(line: &str, where_: &str) -> Vec<(String, String)> {
    if pyval::strip(line).is_empty() {
        return Vec::new();
    }
    let parts: Vec<&str> = line.split('\t').collect();
    let status = parts[0];
    let last = parts[parts.len() - 1];
    let second = parts.get(1).copied().unwrap_or("").to_string();
    if let Some(score) = status.strip_prefix('R') {
        let score = if score.is_empty() { "0" } else { score };
        if score == "100" && parts.len() == 3 {
            return Vec::new();
        }
        return vec![(
            last.to_string(),
            format!("raw file relocated with changed bytes ({second} -> {last}) in {where_}"),
        )];
    }
    match status {
        "M" | "T" => vec![(second, format!("published raw file modified in {where_}"))],
        "D" => vec![(
            second,
            format!("published raw file deleted in {where_} (no identical-blob relocation)"),
        )],
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------- envelope checks

#[derive(Clone, Debug, Default)]
pub struct RawReport {
    pub critical: Vec<Obj>,
    pub warnings: Vec<Obj>,
    pub info: Vec<Obj>,
    /// Parsed envelopes in check order (Python dict insertion order).
    pub envelopes: Vec<(String, Envelope)>,
    pub payload_pointers: i64,
    pub verified_payloads: i64,
    pub payload_paths: Vec<String>,
}

impl RawReport {
    pub fn add(&mut self, f: Obj) {
        match f.get("severity").and_then(Value::as_str) {
            Some("critical") => self.critical.push(f),
            Some("warning") => self.warnings.push(f),
            _ => self.info.push(f),
        }
    }

    pub fn summary(&self) -> Value {
        json!({
            "envelopes": self.envelopes.len(),
            "payload_pointers": self.payload_pointers,
            "verified_payloads": self.verified_payloads,
        })
    }

    pub fn envelope(&self, rel: &str) -> Option<&Envelope> {
        self.envelopes.iter().find(|(k, _)| k == rel).map(|(_, e)| e)
    }
}

pub fn payload_rel(envelope_rel: &str, value: Option<&Value>) -> Option<String> {
    let Some(Value::String(value)) = value else {
        return None;
    };
    let v = pyval::strip(value);
    if v.is_empty() {
        return None;
    }
    let v = v.replace('\\', "/");
    if v.starts_with('/') || v.split('/').any(|s| s == "..") {
        return None;
    }
    let folder = match envelope_rel.rfind('/') {
        Some(i) => &envelope_rel[..i],
        None => "",
    };
    let cand = if folder.is_empty() {
        v.clone()
    } else {
        format!("{folder}/{v}")
    };
    if v.contains('/') {
        return Some(pyutil::normpath_str(&cand));
    }
    Some(cand)
}

pub fn as_obj(v: Option<&Value>) -> Option<&Obj> {
    v.and_then(Value::as_object)
}

/// `representation_source(root, env, verify_lfs)`: locate a representation,
/// checking extraction metadata but not reading payload bytes.
pub fn representation_source(root: &Path, env: &Envelope, verify_lfs: bool) -> Result<PayloadSource, String> {
    let rep = env.representation();
    if rep == "verbatim" || rep == "extracted" {
        return Ok(PayloadSource::Bytes(env.body.clone()));
    }
    let extraction = as_obj(env.meta.get("extraction"));
    let Some(extraction) = extraction.filter(|e| !e.is_empty() && pyval::truthy_opt(e.get("payload"))) else {
        return Err("representation none has no addressable text".into());
    };
    let Some(rel) = payload_rel(&env.path, extraction.get("payload")) else {
        return Err("extraction.payload path is invalid".into());
    };
    if unsafe_path(root, &rel) {
        return Err(format!("extraction payload {rel} {UNSAFE_PATH}"));
    }
    let (ptr, hydrated) = match read_payload_pointer(root, &rel) {
        Ok(x) => x,
        Err(_) => return Err(format!("extraction payload {rel} missing")),
    };
    let Some(ptr) = ptr else {
        return Err(format!("extraction payload {rel} is not an LFS pointer"));
    };
    if extraction.get("content_hash") != Some(&json!(format!("sha256:{}", ptr.0))) || ptr.1 > MAX_OBJECT_BYTES {
        return Err(format!("extraction payload {rel} pointer is corrupt"));
    }
    if !verify_lfs {
        return Err(format!("extraction payload {rel} object check {DEFERRED}"));
    }
    match payload_source(root, &rel, &ptr, hydrated) {
        Some(PayloadSource::Bytes(data)) => {
            if sha256_hex(&data) != ptr.0 {
                return Err(format!("extraction payload {rel} object is corrupt"));
            }
            Ok(PayloadSource::Bytes(data))
        }
        Some(PayloadSource::Path(obj)) if regular_file(&obj) => {
            if std::fs::metadata(&obj).map(|m| m.len() as i64).unwrap_or(-1) != ptr.1 {
                return Err(format!("extraction payload {rel} object is corrupt"));
            }
            Ok(PayloadSource::Path(obj))
        }
        _ => Err(format!("extraction payload {rel} is not hydrated")),
    }
}

/// Small representations only; larger ones must use streaming selector validation.
pub fn representation_text(root: &Path, env: &Envelope, verify_lfs: bool) -> Result<Vec<u8>, String> {
    match representation_source(root, env, verify_lfs)? {
        PayloadSource::Bytes(data) => Ok(data),
        PayloadSource::Path(path) => {
            let mut data = Vec::new();
            std::fs::File::open(&path)
                .and_then(|f| f.take((MAX_INLINE_BYTES + 1) as u64).read_to_end(&mut data))
                .map_err(|e| crate::core::jsonutil::oserror(&e, &path))?;
            if data.len() > MAX_INLINE_BYTES {
                return Err("large extraction requires streaming".into());
            }
            let want = as_obj(env.meta.get("extraction")).and_then(|e| e.get("content_hash"));
            if want != Some(&json!(sha256_tag(&data))) {
                return Err("extraction payload is corrupt".into());
            }
            Ok(data)
        }
    }
}

pub fn utf8_ok(data: &[u8]) -> bool {
    std::str::from_utf8(data).is_ok()
}

pub fn stream_sha256(path: &Path) -> std::io::Result<(String, i64)> {
    let mut h = Sha256::new();
    let mut f = std::fs::File::open(path)?;
    let mut buf = vec![0u8; 1 << 20];
    let mut size = 0i64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        size += n as i64;
    }
    Ok((crate::util::hex(&h.finalize()), size))
}

/// `isinstance(v, int) and not isinstance(v, bool)`.
pub fn is_int(v: Option<&Value>) -> Option<i64> {
    match v {
        Some(Value::Number(n)) if n.is_i64() || n.is_u64() => n.as_i64(),
        _ => None,
    }
}

fn hash_ok(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::String(s)) if HASH_RE.is_match(s))
}

pub type Check = (String, String, String);

fn c(code: &str, sev: &str, msg: String) -> Check {
    (code.to_string(), sev.to_string(), msg)
}

fn fm(msg: &str) -> Check {
    c("frontmatter", "critical", msg.to_string())
}

fn in_list(v: Option<&Value>, allowed: &[&str]) -> bool {
    matches!(v, Some(Value::String(s)) if allowed.contains(&s.as_str()))
}

/// `(code, severity, msg)` for one parsed envelope's own shape, sizes and inline hashes.
pub fn check_envelope_fields(env: &Envelope, limits: &Obj) -> Vec<Check> {
    let mut out = Vec::new();
    let lim = |k: &str| limits.get(k).and_then(pyval::int_).unwrap_or(0);
    let lim_s = |k: &str| limits.get(k).map(pyval::str_).unwrap_or_default();
    if env.frontmatter.len() as i64 > lim("frontmatter_max_bytes") {
        out.push(c(
            "RAW-FRONTMATTER-OVERSIZE",
            "critical",
            format!(
                "frontmatter is {} bytes > {}",
                env.frontmatter.len(),
                lim_s("frontmatter_max_bytes")
            ),
        ));
    }
    if env.body.len() as i64 > lim("inline_max_bytes") {
        out.push(c(
            "RAW-OVERSIZE",
            "critical",
            format!(
                "inline body is {} bytes > {}",
                env.body.len(),
                lim_s("inline_max_bytes")
            ),
        ));
    }
    let meta = &env.meta;
    let missing: Vec<&str> = REQUIRED_FIELDS
        .iter()
        .copied()
        .filter(|k| !meta.contains_key(*k))
        .collect();
    if !missing.is_empty() {
        out.push(fm(&format!(
            "raw envelope missing required fields: {}",
            missing.join(", ")
        )));
    }
    if meta.contains_key("type") && meta.get("type") != Some(&json!("raw")) {
        out.push(fm(&format!(
            "raw envelope type must be 'raw' (found {})",
            pyval::repr_opt(meta.get("type"))
        )));
    }
    for (key, allowed) in [
        ("origin", &ORIGINS[..]),
        ("sensitivity", &SENSITIVITIES[..]),
        ("representation", &REPRESENTATIONS[..]),
        ("redaction", &REDACTIONS[..]),
    ] {
        if meta.contains_key(key) && !in_list(meta.get(key), allowed) {
            out.push(fm(&format!("{key} must be one of {}", allowed.join(", "))));
        }
    }
    if meta.contains_key("captured_at") && crate::core::receipts::timestamp(meta.get("captured_at"), true).is_err() {
        out.push(fm("captured_at must be an RFC 3339 UTC timestamp"));
    }
    let ch = meta.get("content_hash");
    if meta.contains_key("content_hash") && !hash_ok(ch) {
        out.push(fm("content_hash must be sha256:<64 lowercase hex>"));
    }
    let cb = is_int(meta.get("content_bytes"));
    if meta.contains_key("content_bytes") && cb.is_none_or(|n| n < 0) {
        out.push(fm("content_bytes must be a non-negative integer"));
    }
    if meta.get("redaction") == Some(&json!("transformed")) && !pyval::truthy_opt(meta.get("redaction_policy")) {
        out.push(fm("redaction transformed requires redaction_policy"));
    }
    if meta.contains_key("admission") {
        match meta.get("admission") {
            Some(Value::Object(adm)) => {
                for k in ["receipt_id", "security_domain", "policy_version"] {
                    if !pyval::truthy_opt(adm.get(k)) {
                        out.push(fm(&format!("admission.{k} is required")));
                    }
                }
                if let Some(r) = adm.get("receipt_id").filter(|r| pyval::truthy(r))
                    && !ULID_RE.is_match(&pyval::str_(r))
                {
                    out.push(fm("admission.receipt_id must be a 26-char Crockford ULID"));
                }
            }
            _ => out.push(fm("admission must be a mapping")),
        }
    }
    let rep = meta.get("representation").and_then(Value::as_str);
    let extraction = meta.get("extraction");
    if matches!(rep, Some("extracted") | Some("none")) && !pyval::truthy_opt(meta.get("payload")) {
        out.push(fm(&format!("representation {} requires payload", rep.unwrap())));
    }
    if rep == Some("verbatim") && (meta.contains_key("payload") || meta.contains_key("extraction")) {
        out.push(fm("verbatim cannot declare a payload or extraction"));
    }
    if let Some(Value::Object(e)) = extraction
        && pyval::truthy_opt(e.get("payload")) != (rep == Some("none"))
    {
        out.push(fm("extraction.payload must be present only for an external extraction"));
    }
    if rep == Some("extracted") && !matches!(extraction, Some(Value::Object(_))) {
        out.push(fm("representation extracted requires extraction"));
    }
    match extraction {
        Some(Value::Object(e)) => {
            if e.contains_key("extracted_at") && crate::core::receipts::timestamp(e.get("extracted_at"), true).is_err()
            {
                out.push(fm("extraction.extracted_at must be an RFC 3339 UTC timestamp"));
            }
            if !hash_ok(e.get("content_hash")) {
                out.push(fm("extraction.content_hash must be sha256:<64 lowercase hex>"));
            }
        }
        Some(Value::Null) | None => {}
        Some(_) => out.push(fm("extraction must be a mapping")),
    }
    match meta.get("source") {
        Some(Value::Object(src)) => {
            if let Some(Value::String(uri)) = src.get("uri")
                && !uri.is_empty()
                && let Some(why) = credential_in_uri(uri)
            {
                out.push(c("RAW-SOURCE-CREDENTIAL", "critical", why));
            }
        }
        _ if meta.contains_key("source") => out.push(fm("source must be a mapping")),
        _ => {}
    }
    let name = env.path.rsplit('/').next().unwrap_or("");
    let ch_s = ch.and_then(Value::as_str);
    if !ENVELOPE_RE.is_match(name) || name.ends_with('\n') {
        out.push(c(
            "page_contract",
            "critical",
            "envelope filename must be YYYY-MM-DD-<slug>-<hash8>.raw.md".into(),
        ));
    } else if let Some(h) = ch_s.filter(|h| HASH_RE.is_match(h)) {
        let n = name.len();
        let h8 = &name[n - 15..n - 7];
        if h8 != &h[7..15] {
            out.push(c(
                "RAW-HASH-MISMATCH",
                "critical",
                format!("filename hash8 {h8} != content_hash prefix {}", &h[7..15]),
            ));
        }
    }
    match (rep, extraction) {
        (Some("verbatim"), _) if ch_s.is_some() => {
            if sha256_tag(&env.body) != ch_s.unwrap() {
                out.push(c(
                    "RAW-HASH-MISMATCH",
                    "critical",
                    "sha256(inline body) != content_hash".into(),
                ));
            }
            if let Some(n) = cb
                && env.body.len() as i64 != n
            {
                out.push(c(
                    "RAW-HASH-MISMATCH",
                    "critical",
                    format!("inline body is {} bytes != content_bytes {n}", env.body.len()),
                ));
            }
        }
        (Some("extracted"), Some(Value::Object(e))) => {
            if e.get("content_hash") != Some(&json!(sha256_tag(&env.body))) {
                out.push(c(
                    "RAW-HASH-MISMATCH",
                    "critical",
                    "sha256(inline body) != extraction.content_hash".into(),
                ));
            }
        }
        (Some("none"), _) if !env.body.is_empty() => {
            out.push(c(
                "RAW-HASH-MISMATCH",
                "critical",
                "representation none requires an empty body".into(),
            ));
        }
        _ => {}
    }
    if !utf8_ok(&env.body) {
        out.push(fm(
            "raw envelope body must be valid UTF-8 (bytes are stored exactly as admitted)",
        ));
    }
    out
}

pub fn receipt_payloads(data: &Obj) -> Vec<&Obj> {
    match data.get("payloads") {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_object).collect(),
        _ => Vec::new(),
    }
}

/// `str(Path(artifact).parent / name)`.
fn parent_join(artifact: &str, name: &str) -> String {
    let mut parts: Vec<&str> = artifact.split('/').filter(|s| !s.is_empty() && *s != ".").collect();
    parts.pop();
    let lead = if artifact.starts_with('/') { "/" } else { "" };
    if parts.is_empty() {
        format!("{lead}{name}")
    } else {
        format!("{lead}{}/{name}", parts.join("/"))
    }
}

fn py_eq_opt(a: Option<&Value>, b: &Value) -> bool {
    pyval::eq(a.unwrap_or(&Value::Null), b)
}

pub fn check_payloads(
    root: &Path,
    env: &Envelope,
    verify: bool,
    report: &mut RawReport,
    receipt: Option<&Receipt>,
    limits: Option<&Obj>,
) -> Vec<Check> {
    let mut out = Vec::new();
    let meta = &env.meta;
    let mut wanted: Vec<(&str, Option<&Value>, String, Option<i64>)> = Vec::new();
    let ch = or_str(meta.get("content_hash"));
    if pyval::truthy_opt(meta.get("payload")) {
        wanted.push(("payload", meta.get("payload"), ch, is_int(meta.get("content_bytes"))));
    }
    if let Some(e) = as_obj(meta.get("extraction"))
        && !e.is_empty()
        && pyval::truthy_opt(e.get("payload"))
    {
        wanted.push((
            "extraction.payload",
            e.get("payload"),
            or_str(e.get("content_hash")),
            None,
        ));
    }
    let env_folder = env.path.rfind('/').map(|i| &env.path[..i]).unwrap_or("");
    for (label, value, want_hash, want_size) in wanted {
        let rel = payload_rel(&env.path, value);
        let rel_folder = rel
            .as_deref()
            .and_then(|r| r.rfind('/').map(|i| r[..i].to_string()))
            .unwrap_or_default();
        let Some(rel) = rel.filter(|_| rel_folder == env_folder) else {
            out.push(c(
                "RAW-PAYLOAD-MISSING",
                "critical",
                format!("{label} must name a .raw.blob in the envelope folder"),
            ));
            continue;
        };
        let expected = env.stem()
            + if label == "payload" {
                ".raw.blob"
            } else {
                ".extracted.raw.blob"
            };
        if value != Some(&json!(expected)) {
            out.push(c(
                "RAW-PAYLOAD-MISSING",
                "critical",
                format!("{label} must name {expected}"),
            ));
            continue;
        }
        report.payload_paths.push(rel.clone());
        let p = root.join(&rel);
        if unsafe_path(root, &rel) {
            out.push(c(
                "RAW-PAYLOAD-MISSING",
                "critical",
                format!("{label} {rel} {UNSAFE_PATH}"),
            ));
            continue;
        }
        if !regular_file(&p) {
            out.push(c("RAW-PAYLOAD-MISSING", "critical", format!("{label} {rel} is absent")));
            continue;
        }
        let (ptr, hydrated) = read_payload_pointer(root, &rel).unwrap_or((None, false));
        let Some((oid, size)) = ptr else {
            out.push(c(
                "RAW-PAYLOAD-MISSING",
                "critical",
                format!("{label} {rel} is not a Git LFS pointer"),
            ));
            continue;
        };
        report.payload_pointers += 1;
        if let Some(receipt) = receipt {
            let role = if label == "payload" { "original" } else { "extraction" };
            let name = rel.rsplit('/').next().unwrap_or("").to_string();
            let original_path = parent_join(&or_str(receipt.data.get("artifact_path")), &name);
            let items: Vec<&Obj> = receipt_payloads(&receipt.data)
                .into_iter()
                .filter(|item| {
                    item.get("role") == Some(&json!(role))
                        && matches!(item.get("path"), Some(Value::String(p)) if *p == name || *p == original_path)
                })
                .collect();
            if items.len() != 1 || !py_eq_opt(items[0].get("byte_size"), &json!(size)) {
                out.push(c(
                    "RAW-HASH-MISMATCH",
                    "critical",
                    format!("{label} pointer size or path does not match receipt payload"),
                ));
            }
            let ext = receipt.data.get("extraction");
            if role == "extraction"
                && !matches!(ext, Some(Value::Object(e)) if py_eq_opt(e.get("byte_size"), &json!(size)))
            {
                out.push(c(
                    "RAW-HASH-MISMATCH",
                    "critical",
                    "extraction pointer size does not match receipt extraction".into(),
                ));
            }
            let empty = Obj::new();
            let approval = as_obj(receipt.data.get("large_object_approval")).unwrap_or(&empty);
            let threshold = limits
                .and_then(|l| l.get("approval_threshold_bytes"))
                .filter(|v| pyval::truthy(v))
                .and_then(pyval::int_)
                .unwrap_or(104857600);
            if size > MAX_OBJECT_BYTES {
                out.push(c(
                    "ADM-RECEIPT-INVALID",
                    "critical",
                    format!("{label} pointer exceeds the {MAX_OBJECT_BYTES}-byte absolute cap"),
                ));
            } else if size > threshold && !pyval::truthy_opt(approval.get("ref_id")) {
                out.push(c(
                    "ADM-RECEIPT-INVALID",
                    "critical",
                    format!("{label} pointer needs large_object_approval.ref_id"),
                ));
            }
        }
        let wh: String = want_hash.chars().skip(7).collect();
        if wh != oid {
            let what = if label == "payload" {
                "content_hash"
            } else {
                "extraction.content_hash"
            };
            out.push(c(
                "RAW-HASH-MISMATCH",
                "critical",
                format!("{label} pointer oid != {what}"),
            ));
        }
        if let Some(ws) = want_size
            && size != ws
        {
            out.push(c(
                "RAW-HASH-MISMATCH",
                "critical",
                format!("{label} pointer size {size} != content_bytes {ws}"),
            ));
        }
        if verify {
            let (got, got_size) = match payload_source(root, &rel, &(oid.clone(), size), hydrated) {
                Some(PayloadSource::Bytes(b)) => (sha256_hex(&b), b.len() as i64),
                Some(PayloadSource::Path(obj)) if regular_file(&obj) => stream_sha256(&obj).unwrap_or_default(),
                _ => {
                    out.push(c(
                        "RAW-PAYLOAD-MISSING",
                        "critical",
                        format!("{label} {rel}: LFS object {} is missing", first_chars(&oid, 12)),
                    ));
                    continue;
                }
            };
            if got != oid || got_size != size {
                out.push(c(
                    "RAW-HASH-MISMATCH",
                    "critical",
                    format!(
                        "{label} {rel}: LFS object {} is corrupt (sha256 or size mismatch)",
                        &oid[..12]
                    ),
                ));
                continue;
            }
            report.verified_payloads += 1;
        }
    }
    out
}

pub fn check_receipt(
    env: &Envelope,
    receipts: &[(String, Receipt)],
    schema: &Obj,
    invalid_ids: Option<&BTreeSet<String>>,
) -> Vec<Check> {
    let mut out = Vec::new();
    let Some(adm) = as_obj(env.meta.get("admission")).filter(|a| !a.is_empty()) else {
        return out;
    };
    if !pyval::truthy_opt(adm.get("receipt_id")) {
        return out;
    }
    let rid = pyval::str_(&adm["receipt_id"]);
    let Some(rec) = get_receipt(receipts, &rid) else {
        if invalid_ids.is_some_and(|ids| ids.contains(&rid)) {
            return Vec::new();
        }
        return vec![c(
            "RAW-RECEIPT-MISSING",
            "critical",
            format!("no receipt {rid} under {RECEIPTS_DIR}/"),
        )];
    };
    let r = &rec.data;
    let g = |m: &Obj, k: &str| -> Value { m.get(k).cloned().unwrap_or(Value::Null) };
    let mut mismatches: Vec<String> = Vec::new();
    let expect = [
        ("content_hash", g(&env.meta, "content_hash")),
        ("byte_size", g(&env.meta, "content_bytes")),
        ("security_domain", g(adm, "security_domain")),
        ("policy_version", g(adm, "policy_version")),
        ("sensitivity", g(&env.meta, "sensitivity")),
    ];
    for (key, value) in &expect {
        if !py_eq_opt(r.get(*key), value) {
            mismatches.push(key.to_string());
        }
    }
    if r.get("representation").is_some_and(|v| !v.is_null())
        && !pyval::eq(&g(r, "representation"), &g(&env.meta, "representation"))
    {
        mismatches.push("representation".into());
    }
    let raw_cap = effective(Some(schema)).raw;
    if pyval::truthy_opt(raw_cap.get("security_domain"))
        && !pyval::eq(&g(r, "security_domain"), &g(&raw_cap, "security_domain"))
    {
        mismatches.push("security_domain (capabilities.raw)".into());
    }
    if !pyval::truthy_opt(schema.get("atlas_id")) || !pyval::eq(&g(r, "store_key"), &g(schema, "atlas_id")) {
        mismatches.push("store_key (atlas_id)".into());
    }
    let extraction = as_obj(env.meta.get("extraction"));
    let rext = as_obj(r.get("extraction")).filter(|e| !e.is_empty());
    if let Some(e) = extraction {
        let ok = pyval::truthy_opt(e.get("content_hash"))
            && rext.is_some_and(|x| pyval::eq(&g(x, "content_hash"), &g(e, "content_hash")));
        if !ok {
            mismatches.push("extraction.content_hash".into());
        }
    }
    if env.meta.get("representation") == Some(&json!("extracted"))
        && !rext.is_some_and(|x| pyval::eq(&g(x, "byte_size"), &json!(env.body.len())))
    {
        mismatches.push("extraction.byte_size".into());
    }
    match r.get("payloads") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) if items.iter().all(Value::is_object) => {}
        Some(_) => mismatches.push("payloads".into()),
    }
    let mut roles: Vec<String> = Vec::new();
    if pyval::truthy_opt(env.meta.get("payload")) {
        roles.push("original".into());
    }
    if extraction.is_some_and(|e| !e.is_empty() && pyval::truthy_opt(e.get("payload"))) {
        roles.push("extraction".into());
    }
    roles.sort();
    let mut have: Vec<String> = receipt_payloads(r)
        .iter()
        .map(|item| pyval::str_(item.get("role").unwrap_or(&Value::Null)))
        .collect();
    have.sort();
    if have != roles {
        mismatches.push("payloads (roles)".into());
    }
    if rext.is_some() && extraction.is_none_or(|e| e.is_empty()) {
        mismatches.push("extraction".into());
    }
    for item in receipt_payloads(r) {
        let role = item.get("role");
        let oid = g(item, "lfs_oid");
        if role == Some(&json!("original")) {
            let want: String = or_str(env.meta.get("content_hash")).chars().skip(7).collect();
            if !pyval::eq(&oid, &json!(want)) {
                mismatches.push("payloads[original].lfs_oid".into());
            }
        }
        if role == Some(&json!("extraction")) {
            let ok = extraction.filter(|e| !e.is_empty()).is_some_and(|e| {
                let want: String = or_str(e.get("content_hash")).chars().skip(7).collect();
                pyval::eq(&oid, &json!(want))
            });
            if !ok {
                mismatches.push("payloads[extraction].lfs_oid".into());
            }
        }
    }
    if !pyval::eq(&g(r, "receipt_version"), &json!(1)) {
        mismatches.push("receipt_version".into());
    }
    let empty = Obj::new();
    let sig = as_obj(r.get("signature")).unwrap_or(&empty);
    if sig.get("mode") != Some(&json!("embedded")) || !pyval::truthy_opt(sig.get("value")) {
        mismatches.push("signature (embedded only)".into());
    }
    if !mismatches.is_empty() {
        let set: BTreeSet<String> = mismatches.into_iter().collect();
        out.push(c(
            "ADM-RECEIPT-INVALID",
            "critical",
            format!(
                "receipt {rid} does not match the envelope: {}",
                set.into_iter().collect::<Vec<_>>().join(", ")
            ),
        ));
    }
    if r.get("verdict") == Some(&json!("transformed")) && env.meta.get("redaction") != Some(&json!("transformed")) {
        out.push(c(
            "RAW-REDACTION-UNDISCLOSED",
            "critical",
            format!(
                "receipt {rid} verdict transformed but envelope redaction is {}",
                pyval::repr_opt(env.meta.get("redaction"))
            ),
        ));
    }
    let threshold = raw_cap
        .get("approval_threshold_bytes")
        .filter(|v| pyval::truthy(v))
        .and_then(pyval::int_)
        .unwrap_or(104857600);
    let mut sizes: Vec<Option<&Value>> = vec![env.meta.get("content_bytes"), r.get("byte_size")];
    sizes.extend(receipt_payloads(r).iter().map(|p| p.get("byte_size")));
    let biggest = sizes.into_iter().filter_map(is_int).max().unwrap_or(0);
    let approval = as_obj(r.get("large_object_approval")).unwrap_or(&empty);
    if biggest > MAX_OBJECT_BYTES {
        out.push(c(
            "ADM-RECEIPT-INVALID",
            "critical",
            format!("admitted object of {biggest} bytes exceeds the {MAX_OBJECT_BYTES}-byte absolute cap"),
        ));
    } else if biggest > threshold && !pyval::truthy_opt(approval.get("ref_id")) {
        out.push(c(
            "ADM-RECEIPT-INVALID",
            "critical",
            format!(
                "admitted object of {biggest} bytes > {threshold} needs large_object_approval.ref_id in receipt {rid}"
            ),
        ));
    }
    if !matches!(r.get("verdict"), Some(Value::String(v)) if v == "approved" || v == "transformed") {
        out.push(c(
            "ADM-RECEIPT-INVALID",
            "critical",
            format!(
                "receipt {rid} verdict {} is not committable",
                pyval::repr_opt(r.get("verdict"))
            ),
        ));
    }
    out
}

/// `validate_store(root, schema, verify_payloads=, store_key=, staging_dir=, include_staging=)`.
pub fn validate_store(
    root: &Path,
    schema: &Obj,
    verify_payloads: bool,
    store_key: Option<&str>,
    staging_dir: &str,
    include_staging: bool,
) -> RawReport {
    let mut report = RawReport::default();
    let caps = effective(Some(schema)).raw;
    let enabled = caps.get("enabled") == Some(&Value::Bool(true));
    let mutations = || -> Vec<(String, String)> {
        let found = mutation_problems(root);
        if include_staging {
            return found;
        }
        let staging: Vec<String> = Path::new(staging_dir)
            .components()
            .filter(|c| !matches!(c, std::path::Component::CurDir))
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        found
            .into_iter()
            .filter(|(path, _)| {
                let parts: Vec<String> = Path::new(path)
                    .components()
                    .filter(|c| !matches!(c, std::path::Component::CurDir))
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect();
                !parts.starts_with(&staging)
            })
            .collect()
    };
    let (envelopes, payloads) = iter_raw_files(root, include_staging, staging_dir, true);
    let staging_rel = Path::new(staging_dir).components().collect::<PathBuf>();
    let legacy: Vec<String> = crate::core::legacy_raw::legacy_pages(root)
        .into_iter()
        .filter(|p| include_staging || !Path::new(p).starts_with(&staging_rel))
        .collect();
    if !legacy.is_empty() {
        let message = crate::core::legacy_raw::finding_message(root);
        for path in &legacy {
            report.add(finding(
                crate::core::legacy_raw::LEGACY_CODE,
                "warning",
                path,
                &message,
                store_key,
                Some(false),
                Obj::new(),
            ));
        }
    }
    if envelopes.is_empty() && payloads.is_empty() && !enabled {
        for (path, msg) in mutations() {
            report.add(finding(
                "RAW-MUTATED",
                "critical",
                &path,
                &msg,
                store_key,
                None,
                Obj::new(),
            ));
        }
        return report;
    }
    let add = |report: &mut RawReport, code: &str, severity: &str, path: &str, msg: &str| {
        if code == "frontmatter" {
            let mut f = Obj::new();
            f.insert("id".into(), json!("frontmatter"));
            f.insert("severity".into(), json!("critical"));
            f.insert("path".into(), json!(path));
            f.insert("msg".into(), json!(msg));
            report.add(f);
        } else {
            report.add(finding(code, severity, path, msg, store_key, None, Obj::new()));
        }
    };
    if (!envelopes.is_empty() || !payloads.is_empty()) && !enabled {
        for p in envelopes.iter().chain(payloads.iter()) {
            add(
                &mut report,
                "RAW-CAPABILITY-DISABLED",
                "critical",
                p,
                "raw content present while capabilities.raw.enabled is false",
            );
        }
    }
    let all: Vec<String> = envelopes.iter().chain(payloads.iter()).cloned().collect();
    for (path, msg) in attribute_problems(root, &all, enabled) {
        add(&mut report, "RAW-ATTRIBUTES", "critical", &path, &msg);
    }
    let (receipts, receipt_problems) = load_receipts(root);
    let invalid_ids = invalid_receipt_ids(&receipt_problems);
    for p in &receipt_problems {
        add(&mut report, "ADM-RECEIPT-INVALID", "critical", &p.path, &p.msg);
    }
    for (_, rec) in receipts.iter() {
        let errs = crate::core::receipts::schema_errors(&Value::Object(rec.data.clone()), Some(root));
        if !errs.is_empty() {
            let first: Vec<String> = errs.iter().take(3).cloned().collect();
            add(
                &mut report,
                "ADM-RECEIPT-INVALID",
                "critical",
                &rec.path,
                &format!("receipt fails admission-receipt v1 schema: {}", first.join("; ")),
            );
        }
    }
    for rel in &envelopes {
        let env = match read_envelope(root, rel) {
            Ok(e) => e,
            Err(e) => {
                let msg = crate::core::jsonutil::oserror(&e, &root.join(rel));
                add(
                    &mut report,
                    "frontmatter",
                    "critical",
                    rel,
                    &format!("unreadable raw envelope: {msg}"),
                );
                continue;
            }
        };
        if let Some(err) = &env.error {
            add(&mut report, "frontmatter", "critical", rel, err);
            continue;
        }
        for (code, sev, msg) in check_envelope_fields(&env, &caps) {
            add(&mut report, &code, &sev, rel, &msg);
        }
        let empty = Obj::new();
        let adm = as_obj(env.meta.get("admission")).unwrap_or(&empty);
        let rec = get_receipt(&receipts, &or_str(adm.get("receipt_id")));
        if let Some(rec) = rec
            && !receipt_location_matches(root, &env, rec)
        {
            add(
                &mut report,
                "ADM-RECEIPT-INVALID",
                "critical",
                rel,
                "receipt artifact_path does not name this envelope directly or through a redirect",
            );
        }
        for (code, sev, msg) in check_payloads(root, &env, verify_payloads, &mut report, rec, Some(&caps)) {
            add(&mut report, &code, &sev, rel, &msg);
        }
        for (code, sev, msg) in check_receipt(&env, &receipts, schema, Some(&invalid_ids)) {
            add(&mut report, &code, &sev, rel, &msg);
        }
        report.envelopes.push((rel.clone(), env));
    }
    let referenced: BTreeSet<String> = report.payload_paths.iter().cloned().collect();
    for p in &payloads {
        if referenced.contains(p) {
            continue;
        }
        if unsafe_path(root, p) {
            add(
                &mut report,
                "RAW-PAYLOAD-MISSING",
                "critical",
                p,
                &format!("payload blob {UNSAFE_PATH}"),
            );
        } else {
            match read_payload_pointer(root, p).unwrap_or((None, false)).0 {
                None => add(
                    &mut report,
                    "RAW-PAYLOAD-MISSING",
                    "critical",
                    p,
                    "payload blob is not a Git LFS pointer",
                ),
                Some((_, size)) if size > MAX_OBJECT_BYTES => add(
                    &mut report,
                    "page_contract",
                    "critical",
                    p,
                    &format!("payload pointer exceeds the {MAX_OBJECT_BYTES}-byte absolute cap"),
                ),
                _ => {}
            }
        }
        add(
            &mut report,
            "RAW-ORPHAN",
            "warning",
            p,
            "payload blob is not referenced by any envelope in its folder",
        );
    }
    for (path, msg) in mutations() {
        add(&mut report, "RAW-MUTATED", "critical", &path, &msg);
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lfs_pointer_roundtrip_and_rejects() {
        let oid = "a".repeat(64);
        let p = make_lfs_pointer(&oid, 12);
        assert_eq!(parse_lfs_pointer(&p), Some((oid.clone(), 12)));
        let mut bad = p.clone();
        bad.pop();
        assert_eq!(parse_lfs_pointer(&bad), None);
        let unordered = format!("version https://git-lfs.github.com/spec/v1\nsize 12\noid sha256:{oid}\n");
        assert_eq!(parse_lfs_pointer(unordered.as_bytes()), None);
        let ext = format!("version https://git-lfs.github.com/spec/v1\next-0-x y\noid sha256:{oid}\nsize 3\n");
        assert_eq!(parse_lfs_pointer(ext.as_bytes()), Some((oid.clone(), 3)));
        let junk = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize 3\nzzz 1\n");
        assert_eq!(parse_lfs_pointer(junk.as_bytes()), None);
    }

    #[test]
    fn split_envelope_cases() {
        assert_eq!(
            split_envelope(b"---\n---\nbody").unwrap(),
            (b"---\n---\n".to_vec(), vec![], b"body".to_vec())
        );
        let (f, y, b) = split_envelope(b"---\na: 1\n---\nx\n").unwrap();
        assert_eq!(
            (f.as_slice(), y.as_slice(), b.as_slice()),
            (&b"---\na: 1\n---\n"[..], &b"a: 1\n"[..], &b"x\n"[..])
        );
        assert_eq!(
            split_envelope(b"---\na: 1\n---").unwrap_err().0,
            "closing '---' line must end with a newline"
        );
        assert_eq!(
            split_envelope(b"a").unwrap_err().0,
            "envelope must start with a '---' line"
        );
    }

    #[test]
    fn credential_detection() {
        assert_eq!(
            credential_in_uri("https://u:p@x.org/a").as_deref(),
            Some("source.uri carries userinfo")
        );
        assert_eq!(
            credential_in_uri("https://x.org/a?X-Amz-Signature=1").as_deref(),
            Some("source.uri carries a token-like or signing query parameter (X-Amz-Signature)")
        );
        assert_eq!(
            credential_in_uri("https://x.org/a#Access_Token=1").as_deref(),
            Some("source.uri fragment carries a token")
        );
        assert_eq!(credential_in_uri("https://x.org/a?q=1"), None);
        assert_eq!(
            credential_in_uri("http://[::1/").as_deref(),
            Some("source.uri is not a parseable URI")
        );
    }

    #[test]
    fn payload_rel_and_status() {
        assert_eq!(
            payload_rel("a/b/x.raw.md", Some(&json!("y.raw.blob"))).as_deref(),
            Some("a/b/y.raw.blob")
        );
        assert_eq!(payload_rel("a/x.raw.md", Some(&json!("./c/../y"))), None);
        assert_eq!(
            payload_rel("a/x.raw.md", Some(&json!("./c/y"))).as_deref(),
            Some("a/c/y")
        );
        assert_eq!(status_problem("R100\ta\tb", "w"), vec![]);
        assert_eq!(
            status_problem("D\ta.raw.md", "working tree"),
            vec![(
                "a.raw.md".to_string(),
                "published raw file deleted in working tree (no identical-blob relocation)".to_string()
            )]
        );
        assert_eq!(parent_join("x/y/a.raw.md", "b.raw.blob"), "x/y/b.raw.blob");
        assert_eq!(parent_join("a.raw.md", "b"), "b");
    }
}
