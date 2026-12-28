//! Port of `scripts/atlas_cli/core/receipts.py`: admission receipt v1 — JCS
//! signed bytes, schema and OpenSSH SSHSIG verification (verify only).

use crate::core::deployment::{deployment, trusted_file};
use crate::core::fleet_policy::pydt::{PyDateTime, fromisoformat};
use crate::core::jsonschema::{Validator, schema_doc};
use crate::core::paths;
use crate::pyjson::{Opts, dumps_with};
use chrono::{DateTime, Datelike, Utc};
use regex::Regex;
use serde_json::{Map, Value};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{LazyLock, OnceLock};
use std::time::{Duration, Instant};

pub const NAMESPACE: &str = "atlas-admission-receipt-v1";
pub const PRINCIPAL: &str = "kings-guard-admission";
pub const SCHEMA_FILE: &str = "admission-receipt-v1.schema.json";
pub const SIGNERS_ENV: &str = "ATLAS_ADMISSION_ALLOWED_SIGNERS";
/// SHA-256 of the single literal host in ws1-r2 Storage section 4.1.
pub const FLEET_HOST_SHA256: &str = "7e5dda8d2f7b208636dc61d9be29d5751c9e5de9c54b6e63ddeda6fb7c406414";

#[cfg(test)]
thread_local! {
    /// Test-only stand-in for [`FLEET_HOST_SHA256`]; never settable at runtime.
    static FLEET_HOST_OVERRIDE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

fn fleet_host_sha256() -> String {
    #[cfg(test)]
    if let Some(sha) = FLEET_HOST_OVERRIDE.with(|o| o.borrow().clone()) {
        return sha;
    }
    FLEET_HOST_SHA256.to_string()
}

/// `trusted_signers(root, requested)`: a caller may select the configured
/// trust anchor, never replace it. `Err` is the `ValueError` text.
pub fn trusted_signers(root: &Path, requested: Option<&str>) -> Result<PathBuf, String> {
    let configured = match deployment(root)?.get("admission_allowed_signers") {
        Some(Value::String(c)) if !c.is_empty() => c.clone(),
        _ => return Err("trusted admission allowed-signers file is not configured".into()),
    };
    let signers = trusted_file(Path::new(&configured), root)?;
    let env = std::env::var(SIGNERS_ENV).ok();
    for o in [requested, env.as_deref()].into_iter().flatten() {
        if !o.is_empty() && paths::expanduser(o) != signers {
            return Err("allowed-signers override differs from trusted deployment".into());
        }
    }
    Ok(signers)
}

static TIMESTAMP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:[0-9]{4}-[0-9]{2}-[0-9]{2}[Tt][0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]+)?(?:[Zz]|[+-](?:[01][0-9]|2[0-3]):[0-5][0-9]))\z",
    )
    .unwrap()
});

/// `timestamp(value, utc_only=)`: parse a zoned RFC 3339 timestamp. `Err`
/// is the `ValueError` text.
pub fn timestamp(value: Option<&Value>, utc_only: bool) -> Result<DateTime<Utc>, String> {
    let text = match value {
        Some(Value::String(t)) if TIMESTAMP.is_match(t) => t,
        _ => return Err("expected a zoned RFC 3339 timestamp".into()),
    };
    let instant = match fromisoformat(&text.to_uppercase().replace('Z', "+00:00"))? {
        PyDateTime::Aware(t) => t,
        PyDateTime::Naive(_) => return Err("expected a zoned RFC 3339 timestamp".into()),
    };
    if utc_only && instant.offset().local_minus_utc() != 0 {
        return Err("expected a UTC timestamp".into());
    }
    let utc = instant.with_timezone(&Utc);
    if !(1..=9999).contains(&utc.year()) {
        return Err("timestamp outside supported UTC range".into());
    }
    Ok(utc)
}

/// RFC 8785 JCS for receipts (strings, integers, booleans, arrays, objects
/// only). `Err` carries the Python `ValueError` text.
pub fn jcs(value: &Value) -> Result<Vec<u8>, String> {
    fn check(v: &Value) -> Result<(), String> {
        match v {
            Value::Number(n) if n.is_f64() => Err("receipts carry no floating-point numbers".into()),
            Value::Object(m) => m.values().try_for_each(check),
            Value::Array(a) => a.iter().try_for_each(check),
            _ => Ok(()),
        }
    }
    check(value)?;
    fn ordered(v: &Value) -> Value {
        match v {
            Value::Object(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort_by_key(|k| k.encode_utf16().collect::<Vec<u16>>());
                let mut out = Map::new();
                for k in keys {
                    out.insert(k.clone(), ordered(&m[k]));
                }
                Value::Object(out)
            }
            Value::Array(a) => Value::Array(a.iter().map(ordered).collect()),
            other => other.clone(),
        }
    }
    Ok(dumps_with(&ordered(value), &Opts::default().unicode().compact()).into_bytes())
}

pub fn signed_bytes(receipt: &Map<String, Value>) -> Result<Vec<u8>, String> {
    let mut unsigned = receipt.clone();
    match unsigned.get_mut("signature") {
        Some(Value::Object(sig)) if sig.contains_key("value") => {
            sig.shift_remove("value");
        }
        _ => return Err("embedded signature.value is required".into()),
    }
    jcs(&Value::Object(unsigned))
}

/// The bundled admission-receipt-v1 schema.
pub fn schema() -> &'static Value {
    static S: OnceLock<Value> = OnceLock::new();
    S.get_or_init(|| schema_doc(SCHEMA_FILE).unwrap_or(Value::Bool(true)))
}

/// Sorted `"{json_path}: {message}"` schema errors (formats are not checked,
/// as with Python's `FormatChecker` without `rfc3339-validator` installed),
/// plus the deployment receipt host and `issued_at` checks. `root` defaults
/// to the working directory.
pub fn schema_errors(receipt: &Value, root: Option<&Path>) -> Vec<String> {
    let v = Validator::new(schema().clone(), vec![]);
    let mut out: Vec<String> = v.iter_errors(receipt).iter().map(|e| e.render()).collect();
    if let Some(Value::String(store_key)) = receipt.get("store_key") {
        let root = root.map_or_else(paths::cwd, Path::to_path_buf);
        match deployment(&root) {
            Err(e) => out.push(format!("$.store_key: {e}")),
            Ok(doc) => {
                if !host_matches(doc.get("receipt_host"), store_key) {
                    out.push("$.store_key: missing or mismatched deployment receipt host".into());
                }
            }
        }
    }
    if let Some(issued_at) = receipt.as_object().and_then(|r| r.get("issued_at"))
        && timestamp(Some(issued_at), false).is_err()
    {
        out.push("$.issued_at: expected a zoned RFC 3339 timestamp".into());
    }
    out.sort();
    out
}

/// The deployment's `receipt_host` is the pinned fleet host and `store_key`'s host.
fn host_matches(host: Option<&Value>, store_key: &str) -> bool {
    let Some(Value::String(host)) = host else {
        return false;
    };
    host.is_ascii()
        && crate::util::sha256_hex(host.as_bytes()) == fleet_host_sha256()
        && store_key.split('/').next() == Some(host.as_str())
}

struct Proc {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn run_with_input(args: &[String], input: &[u8], timeout: Duration) -> Result<Proc, String> {
    let mut child = Command::new(&args[0])
        .args(&args[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| crate::core::jsonutil::oserror(&e, Path::new(&args[0])))?;
    let mut stdin = child.stdin.take();
    let data = input.to_vec();
    let writer = std::thread::spawn(move || {
        if let Some(s) = stdin.as_mut() {
            let _ = s.write_all(&data);
        }
    });
    let mut so = child.stdout.take();
    let mut se = child.stderr.take();
    let ro = std::thread::spawn(move || {
        let mut b = Vec::new();
        if let Some(s) = so.as_mut() {
            let _ = s.read_to_end(&mut b);
        }
        b
    });
    let re = std::thread::spawn(move || {
        let mut b = Vec::new();
        if let Some(s) = se.as_mut() {
            let _ = s.read_to_end(&mut b);
        }
        b
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if start.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                let quoted: Vec<String> = args.iter().map(|a| crate::pyjson::py_repr_str(a)).collect();
                return Err(format!(
                    "Command '[{}]' timed out after {} seconds",
                    quoted.join(", "),
                    timeout.as_secs()
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(e.to_string()),
        }
    };
    let _ = writer.join();
    Ok(Proc {
        code: status.code(),
        stdout: ro.join().unwrap_or_default(),
        stderr: re.join().unwrap_or_default(),
    })
}

/// `(ok, code, message)` using `ssh-keygen -Y verify` (ADM-* vocabulary).
pub fn verify_signature(receipt: &Map<String, Value>, allowed_signers: &Path) -> (bool, String, String) {
    let r = |ok: bool, code: &str, msg: &str| (ok, code.to_string(), msg.to_string());
    let sig = receipt.get("signature").and_then(Value::as_object);
    let Some(sig) = sig.filter(|s| crate::core::pyval::truthy_opt(s.get("value"))) else {
        return r(false, "ADM-UNSIGNED", "receipt has no embedded signature");
    };
    if sig.get("mode").and_then(Value::as_str) != Some("embedded") {
        return r(
            false,
            "ADM-RECEIPT-INVALID",
            "receipt v1 permits embedded signatures only",
        );
    }
    let empty = Map::new();
    let signer = receipt.get("signer").and_then(Value::as_object).unwrap_or(&empty);
    if signer.get("namespace").and_then(Value::as_str) != Some(NAMESPACE)
        || signer.get("algorithm").and_then(Value::as_str) != Some("ssh-ed25519")
    {
        return r(false, "ADM-RECEIPT-INVALID", "signer namespace or algorithm mismatch");
    }
    let data = match signed_bytes(receipt) {
        Ok(d) => d,
        Err(e) => return r(false, "ADM-RECEIPT-INVALID", &e),
    };
    if !allowed_signers.is_file() {
        return r(false, "ADM-INTERNAL", "allowed-signers file unavailable");
    }
    let armor = crate::core::pyval::str_(&sig["value"]);
    if !armor.is_ascii() {
        return r(false, "ADM-RECEIPT-INVALID", "signature armor must be ASCII");
    }
    let tmp = match crate::util::mkdtemp("atlas-receipt-verify-") {
        Ok(t) => t,
        Err(e) => return r(false, "ADM-INTERNAL", &format!("ssh-keygen unavailable: {e}")),
    };
    let sig_path = tmp.join("receipt.sig");
    let result = std::fs::write(&sig_path, armor.as_bytes())
        .map_err(|e| crate::core::jsonutil::oserror(&e, &sig_path))
        .and_then(|()| {
            let args: Vec<String> = [
                "ssh-keygen",
                "-Y",
                "verify",
                "-f",
                &allowed_signers.to_string_lossy(),
                "-I",
                PRINCIPAL,
                "-n",
                NAMESPACE,
                "-s",
                &sig_path.to_string_lossy(),
            ]
            .iter()
            .map(|s| s.to_string())
            .collect();
            run_with_input(&args, &data, Duration::from_secs(30))
        });
    let _ = std::fs::remove_dir_all(&tmp);
    let proc = match result {
        Ok(p) => p,
        Err(e) => return r(false, "ADM-INTERNAL", &format!("ssh-keygen unavailable: {e}")),
    };
    if proc.code == Some(0) {
        let key = match signer.get("key_fingerprint") {
            Some(v) if crate::core::pyval::truthy(v) => crate::core::pyval::str_(v),
            _ => String::new(),
        };
        let verified = crate::core::pyval::strip(&String::from_utf8_lossy(&proc.stdout)).to_string();
        if key.is_empty() || !verified.ends_with(&format!(" ED25519 key {key}")) {
            return r(
                false,
                "ADM-SIGNER-UNTRUSTED",
                "verified signing key differs from receipt signer",
            );
        }
        return r(true, "", "Good signature");
    }
    let mut out = proc.stdout;
    out.extend(proc.stderr);
    let text = String::from_utf8_lossy(&out).to_lowercase();
    if text.contains("no principal") || text.contains("not found") || text.contains("no matching") {
        return r(
            false,
            "ADM-SIGNER-UNTRUSTED",
            "receipt signer is not in allowed-signers",
        );
    }
    r(false, "ADM-SIGNATURE-INVALID", "OpenSSH signature verification failed")
}

/// SHA256 fingerprint of one public key line (diagnostics only).
pub fn fingerprint(public_key_line: &str) -> Option<String> {
    let tmp = crate::util::mkdtemp("atlas-fp-").ok()?;
    let p = tmp.join("k.pub");
    let out = std::fs::write(&p, format!("{}\n", crate::core::pyval::strip(public_key_line)))
        .ok()
        .and_then(|()| Command::new("ssh-keygen").arg("-lf").arg(&p).output().ok());
    let _ = std::fs::remove_dir_all(&tmp);
    let out = out?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    stdout.split_whitespace().nth(1).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn jcs_orders_by_utf16_and_rejects_floats() {
        let v = json!({"b": 1, "a": [true, null, "é"], "\u{e000}": 0, "\u{1f600}": 0});
        assert_eq!(
            String::from_utf8(jcs(&v).unwrap()).unwrap(),
            "{\"a\":[true,null,\"é\"],\"b\":1,\"\u{1f600}\":0,\"\u{e000}\":0}"
        );
        assert_eq!(
            jcs(&json!({"x": 1.5})).unwrap_err(),
            "receipts carry no floating-point numbers"
        );
        let rec = json!({"signature": {"mode": "embedded", "value": "x"}, "k": 1});
        assert_eq!(
            signed_bytes(rec.as_object().unwrap()).unwrap(),
            b"{\"k\":1,\"signature\":{\"mode\":\"embedded\"}}".to_vec()
        );
        assert_eq!(
            verify_signature(json!({}).as_object().unwrap(), Path::new("x")).1,
            "ADM-UNSIGNED"
        );
    }

    #[test]
    fn schema_errors_match_python() {
        let rec = json!({"receipt_version": "x", "signature": {"mode": 3}, "verdict": "bogus",
            "payloads": [{"role": "q"}], "byte_size": -1.5, "issued_at": "notadate"});
        let expected: Vec<String> = serde_json::from_str(r#"["$.byte_size: -1.5 is less than the minimum of 0", "$.byte_size: -1.5 is not of type 'integer'", "$.issued_at: expected a zoned RFC 3339 timestamp", "$.payloads[0].role: 'q' is not one of ['original', 'extraction']", "$.payloads[0]: 'byte_size' is a required property", "$.payloads[0]: 'lfs_oid' is a required property", "$.payloads[0]: 'path' is a required property", "$.receipt_version: 1 was expected", "$.signature.mode: 'embedded' was expected", "$.signature: 'value' is a required property", "$.verdict: 'bogus' is not one of ['approved', 'transformed']", "$: 'artifact_path' is a required property", "$: 'content_hash' is a required property", "$: 'policy_version' is a required property", "$: 'receipt_id' is a required property", "$: 'ruleset_hash' is a required property", "$: 'scanner_id' is a required property", "$: 'security_domain' is a required property", "$: 'sensitivity' is a required property", "$: 'signer' is a required property", "$: 'store_key' is a required property"]"#).unwrap();
        assert_eq!(schema_errors(&rec, None), expected);
    }

    #[test]
    fn timestamps_match_python() {
        // (value, utc_only, Python result: isoformat() or the ValueError text)
        let cases = [
            ("2024-01-01t00:00:00z", false, "2024-01-01T00:00:00+00:00"),
            ("2024-01-01T00:00:00-00:00", true, "2024-01-01T00:00:00+00:00"),
            (
                "2024-01-01T00:00:00.1234567+01:00",
                false,
                "2023-12-31T23:00:00.123456+00:00",
            ),
            ("2024-01-01T00:00:00.1234567+01:00", true, "expected a UTC timestamp"),
            ("2024-01-01T00:00:00+05:30", false, "2023-12-31T18:30:00+00:00"),
            ("2024-01-01T24:00:00Z", false, "hour must be in 0..23"),
            ("2024-02-30T00:00:00Z", false, "day is out of range for month"),
            ("2024-01-01T00:00:60Z", true, "second must be in 0..59"),
            ("2024-13-01T00:00:00Z", false, "month must be in 1..12"),
            ("0000-01-01T00:00:00Z", false, "year 0 is out of range"),
            (
                "0001-01-01T00:00:00+01:00",
                false,
                "timestamp outside supported UTC range",
            ),
            ("0001-01-01T00:00:00+01:00", true, "expected a UTC timestamp"),
            (
                "9999-12-31T23:59:59-01:00",
                false,
                "timestamp outside supported UTC range",
            ),
            ("2024-01-01 00:00:00Z", false, "expected a zoned RFC 3339 timestamp"),
            ("2024-01-01T00:00:00.Z", false, "expected a zoned RFC 3339 timestamp"),
            ("2024-01-01T00:00:00Z\n", false, "expected a zoned RFC 3339 timestamp"),
        ];
        for (value, utc_only, want) in cases {
            let got = match timestamp(Some(&json!(value)), utc_only) {
                Ok(t) => crate::core::fleet_policy::pydt::isoformat(&t.fixed_offset()),
                Err(e) => e,
            };
            assert_eq!(got, want, "{value:?} utc_only={utc_only}");
        }
        assert!(timestamp(Some(&json!(5)), false).is_err());
        assert!(timestamp(None, false).is_err());
    }

    #[test]
    fn receipt_host_is_pinned_and_names_the_store() {
        FLEET_HOST_OVERRIDE.with(|o| *o.borrow_mut() = Some(crate::util::sha256_hex(b"git.example")));
        assert!(host_matches(Some(&json!("git.example")), "git.example/org/store"));
        assert!(host_matches(Some(&json!("git.example")), "git.example"));
        assert!(!host_matches(Some(&json!("git.example")), "other.example/org/store"));
        assert!(!host_matches(Some(&json!("other.example")), "other.example/org/store"));
        assert!(!host_matches(Some(&json!(1)), "git.example/org/store"));
        assert!(!host_matches(None, "git.example/org/store"));
        FLEET_HOST_OVERRIDE.with(|o| *o.borrow_mut() = None);
        assert!(!host_matches(Some(&json!("git.example")), "git.example/org/store"));
    }

    #[test]
    fn verified_key_must_match_receipt_fingerprint() {
        let d = crate::core::pyval::test_dir("receipt-fingerprint");
        let key = d.join("k");
        let ok = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "synthetic", "-f"])
            .arg(&key)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            return;
        }
        let public = std::fs::read_to_string(key.with_extension("pub")).unwrap();
        let allowed = d.join("allowed");
        std::fs::write(&allowed, format!("{PRINCIPAL} namespaces=\"{NAMESPACE}\" {public}")).unwrap();
        let listing = Command::new("ssh-keygen")
            .arg("-lf")
            .arg(key.with_extension("pub"))
            .output()
            .unwrap();
        let fp = String::from_utf8(listing.stdout)
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .to_string();
        let signed = |fingerprint: &str| {
            let mut rec = json!({"signer": {"namespace": NAMESPACE, "algorithm": "ssh-ed25519",
                "key_fingerprint": fingerprint}, "signature": {"mode": "embedded", "value": ""}, "k": 1});
            let mut child = Command::new("ssh-keygen")
                .args(["-Y", "sign", "-n", NAMESPACE, "-q", "-f"])
                .arg(&key)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let data = signed_bytes(rec.as_object().unwrap()).unwrap();
            child.stdin.take().unwrap().write_all(&data).unwrap();
            let out = child.wait_with_output().unwrap();
            rec["signature"]["value"] = json!(String::from_utf8(out.stdout).unwrap());
            verify_signature(rec.as_object().unwrap(), &allowed)
        };
        let good = (true, String::new(), "Good signature".to_string());
        let bad = (
            false,
            "ADM-SIGNER-UNTRUSTED".to_string(),
            "verified signing key differs from receipt signer".to_string(),
        );
        assert_eq!(signed(&fp), good);
        assert_eq!(signed("SHA256:other"), bad);
        assert_eq!(signed(""), bad);
    }
}
