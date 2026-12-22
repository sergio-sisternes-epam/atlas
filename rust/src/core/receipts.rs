//! Port of `scripts/atlas_cli/core/receipts.py`: admission receipt v1 — JCS
//! signed bytes, schema and OpenSSH SSHSIG verification (verify only).

use crate::core::jsonschema::{Validator, schema_doc};
use crate::pyjson::{Opts, dumps_with};
use serde_json::{Map, Value};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub const NAMESPACE: &str = "atlas-admission-receipt-v1";
pub const PRINCIPAL: &str = "kings-guard-admission";
pub const SCHEMA_FILE: &str = "admission-receipt-v1.schema.json";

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
/// as with Python's `FormatChecker` without `rfc3339-validator` installed).
pub fn schema_errors(receipt: &Value) -> Vec<String> {
    let v = Validator::new(schema().clone(), vec![]);
    let mut out: Vec<String> = v.iter_errors(receipt).iter().map(|e| e.render()).collect();
    out.sort();
    out
}

struct Proc {
    code: Option<i32>,
    out: Vec<u8>,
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
    let mut out = ro.join().unwrap_or_default();
    out.extend(re.join().unwrap_or_default());
    Ok(Proc {
        code: status.code(),
        out,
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
        return r(true, "", "Good signature");
    }
    let text = String::from_utf8_lossy(&proc.out).to_lowercase();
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
        let expected: Vec<String> = serde_json::from_str(r#"["$.byte_size: -1.5 is less than the minimum of 0", "$.byte_size: -1.5 is not of type 'integer'", "$.payloads[0].role: 'q' is not one of ['original', 'extraction']", "$.payloads[0]: 'byte_size' is a required property", "$.payloads[0]: 'lfs_oid' is a required property", "$.payloads[0]: 'path' is a required property", "$.receipt_version: 1 was expected", "$.signature.mode: 'embedded' was expected", "$.signature: 'value' is a required property", "$.verdict: 'bogus' is not one of ['approved', 'transformed']", "$: 'artifact_path' is a required property", "$: 'content_hash' is a required property", "$: 'policy_version' is a required property", "$: 'receipt_id' is a required property", "$: 'ruleset_hash' is a required property", "$: 'scanner_id' is a required property", "$: 'security_domain' is a required property", "$: 'sensitivity' is a required property", "$: 'signer' is a required property", "$: 'store_key' is a required property"]"#).unwrap();
        assert_eq!(schema_errors(&rec), expected);
    }
}
