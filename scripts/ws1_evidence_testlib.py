"""Ephemeral admission trust for tests that retrieve evidence or ingest a bundle."""

import atexit
import json
import subprocess
from pathlib import Path

import v015_testlib as fixtures
from atlas_cli.core import receipts


def configure_admission() -> Path:
    directory = Path(fixtures.ENV["XDG_CONFIG_HOME"]) / "atlas"
    if fixtures.ENV.get("ATLAS_TEST_XDG"):
        raise RuntimeError("signed fixtures need a disposable test configuration")
    key = directory / "test-admission"
    if key.exists():
        return key
    for path in (key, key.with_suffix(".pub"), directory / "test-allowed-signers"):
        atexit.register(path.unlink, missing_ok=True)
    subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "synthetic", "-f", str(key)], check=True)
    allowed = directory / "test-allowed-signers"
    allowed.write_text(f'{receipts.PRINCIPAL} namespaces="{receipts.NAMESPACE}" {key.with_suffix(".pub").read_text()}')
    config = directory / "deployment.json"
    doc = json.loads(config.read_text())
    doc.update(admission_allowed_signers=str(allowed), raw_ingest_stores={fixtures.STORE_ID: fixtures.DOMAIN})
    config.write_text(json.dumps(doc))
    return key


def sign(path: Path, key: Path) -> None:
    data = json.loads(path.read_text())
    data["signer"]["key_fingerprint"] = subprocess.check_output(["ssh-keygen", "-lf", str(key.with_suffix(".pub"))], text=True).split()[1]
    proc = subprocess.run(
        ["ssh-keygen", "-Y", "sign", "-f", str(key), "-n", receipts.NAMESPACE, "-q"],
        input=receipts.signed_bytes(data), capture_output=True, check=True,
    )
    data["signature"]["value"] = proc.stdout.decode("ascii")
    path.write_text(json.dumps(data, indent=2) + "\n")


def synthetic_capture(root: Path, *args, **kwargs):
    capture = fixtures.synthetic_capture(root, *args, **kwargs)
    sign(root / capture["receipt"], configure_admission())
    return capture
