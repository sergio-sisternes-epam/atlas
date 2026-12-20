"""Admission receipt v1: JCS signed bytes, schema and OpenSSH SSHSIG verification.

Contract 0.14.0 ``admission``: embedded signatures only, namespace
``atlas-admission-receipt-v1``, principal ``kings-guard-admission``, verified
with ``ssh-keygen -Y verify`` against an allowed-signers file. Atlas never
holds signing keys; it only verifies.
"""

from __future__ import annotations

import copy
import json
import subprocess
import tempfile
from functools import lru_cache
from pathlib import Path
from typing import Any

NAMESPACE = "atlas-admission-receipt-v1"
PRINCIPAL = "kings-guard-admission"
SCHEMA_FILE = "admission-receipt-v1.schema.json"


def jcs(value: Any) -> bytes:
    """RFC 8785 JCS for receipts (strings, integers, booleans, arrays, objects only)."""

    def check(v: Any) -> None:
        if isinstance(v, float):
            raise ValueError("receipts carry no floating-point numbers")
        if isinstance(v, dict):
            for k, x in v.items():
                if not isinstance(k, str):
                    raise ValueError("object keys must be strings")
                check(x)
        elif isinstance(v, list):
            for x in v:
                check(x)

    check(value)

    def ordered(v: Any) -> Any:
        if isinstance(v, dict):
            return {k: ordered(v[k]) for k in sorted(v, key=lambda s: s.encode("utf-16-be"))}
        if isinstance(v, list):
            return [ordered(x) for x in v]
        return v

    return json.dumps(ordered(value), ensure_ascii=False, separators=(",", ":"), allow_nan=False).encode("utf-8")


def signed_bytes(receipt: dict[str, Any]) -> bytes:
    unsigned = copy.deepcopy(receipt)
    sig = unsigned.get("signature")
    if not isinstance(sig, dict) or "value" not in sig:
        raise ValueError("embedded signature.value is required")
    del sig["value"]
    return jcs(unsigned)


@lru_cache(maxsize=1)
def schema() -> dict[str, Any]:
    path = Path(__file__).resolve().parents[1] / "schemas" / SCHEMA_FILE
    return json.loads(path.read_text(encoding="utf-8"))


def schema_errors(receipt: Any) -> list[str]:
    from jsonschema import Draft202012Validator, FormatChecker

    validator = Draft202012Validator(schema(), format_checker=FormatChecker())
    return sorted(f"{e.json_path}: {e.message}" for e in validator.iter_errors(receipt))


def verify_signature(receipt: dict[str, Any], allowed_signers: Path) -> tuple[bool, str, str]:
    """(ok, code, message) using ``ssh-keygen -Y verify`` (ADM-* code vocabulary)."""
    sig = receipt.get("signature") if isinstance(receipt.get("signature"), dict) else None
    if sig is None or not sig.get("value"):
        return False, "ADM-UNSIGNED", "receipt has no embedded signature"
    if sig.get("mode") != "embedded":
        return False, "ADM-RECEIPT-INVALID", "receipt v1 permits embedded signatures only"
    signer = receipt.get("signer") if isinstance(receipt.get("signer"), dict) else {}
    if signer.get("namespace") != NAMESPACE or signer.get("algorithm") != "ssh-ed25519":
        return False, "ADM-RECEIPT-INVALID", "signer namespace or algorithm mismatch"
    try:
        data = signed_bytes(receipt)
    except ValueError as e:
        return False, "ADM-RECEIPT-INVALID", str(e)
    if not Path(allowed_signers).is_file():
        return False, "ADM-INTERNAL", "allowed-signers file unavailable"
    with tempfile.TemporaryDirectory(prefix="atlas-receipt-verify-") as tmp:
        sig_path = Path(tmp) / "receipt.sig"
        try:
            sig_path.write_text(str(sig["value"]), encoding="ascii", errors="strict")
        except UnicodeEncodeError:
            return False, "ADM-RECEIPT-INVALID", "signature armor must be ASCII"
        try:
            proc = subprocess.run(
                ["ssh-keygen", "-Y", "verify", "-f", str(allowed_signers), "-I", PRINCIPAL, "-n", NAMESPACE, "-s", str(sig_path)],
                input=data,
                capture_output=True,
                timeout=30,
            )
        except (OSError, subprocess.TimeoutExpired) as e:
            return False, "ADM-INTERNAL", f"ssh-keygen unavailable: {e}"
    if proc.returncode == 0:
        return True, "", "Good signature"
    text = (proc.stdout + proc.stderr).decode("utf-8", "replace").lower()
    if "no principal" in text or "not found" in text or "no matching" in text:
        return False, "ADM-SIGNER-UNTRUSTED", "receipt signer is not in allowed-signers"
    return False, "ADM-SIGNATURE-INVALID", "OpenSSH signature verification failed"


def fingerprint(public_key_line: str) -> str | None:
    """SHA256 fingerprint of one public key line (for diagnostics only)."""
    with tempfile.TemporaryDirectory(prefix="atlas-fp-") as tmp:
        p = Path(tmp) / "k.pub"
        p.write_text(public_key_line.strip() + "\n", encoding="ascii")
        proc = subprocess.run(["ssh-keygen", "-lf", str(p)], capture_output=True, text=True)
    if proc.returncode != 0:
        return None
    parts = proc.stdout.split()
    return parts[1] if len(parts) > 1 else None
