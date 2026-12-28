#!/usr/bin/env python3
"""Download, verify and install the experimental native ``atlas-rs`` binary.

The release workflow (``.github/workflows/rust-release.yml``) publishes, per
GitHub Release:

* ``atlas-rs-<version>-<target>.tar.gz`` (``.zip`` for Windows) holding
  ``atlas-rs[.exe]``, ``LICENSE`` and ``NOTICE`` under
  ``atlas-rs-<version>-<target>/``;
* ``SHA256SUMS`` covering every archive;
* ``binary-manifest.json`` (``{version, tag, targets: {<target>: {file, sha256}}}``);
* a GitHub build-provenance attestation for every archive.

This script picks the archive for the host (or ``--target``), checks its
SHA-256 against ``SHA256SUMS``, optionally verifies the provenance attestation
with ``gh attestation verify``, and installs the binary in the versioned
user cache unless ``--dest`` is given.
Downloads use ``https://`` only (``file://`` for ``--base-url`` mirrors), and a
redirect is followed only to another ``https://`` URL.
It only uses the standard library. Nothing is executed from the download.

Examples::

    python3 scripts/install_rust_binary.py
    python3 scripts/install_rust_binary.py --tag v0.14.2 --dest ./bin --verify-attestation
"""

from __future__ import annotations

import argparse
import hashlib
import os
import platform
import re
import shlex
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import urllib.parse
import urllib.request
import zipfile
from pathlib import Path

from atlas_cli import __version__
from atlas_cli.rust_binary import BINARY_NAME as BINARY, cache_dir

DEFAULT_REPO = "sergio-sisternes-epam/atlas"
SUMS = "SHA256SUMS"
TARGETS = (
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-msvc",
)
_HEX64 = re.compile(r"^[0-9a-f]{64}$")
_TAG = re.compile(r"^(?:rust-)?v(?P<version>[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?)$")
MAX_DOWNLOAD_BYTES = 256 * 1024 * 1024


class InstallError(RuntimeError):
    pass


def detect_target(system: str | None = None, machine: str | None = None) -> str:
    """Map ``platform.system()`` / ``platform.machine()`` to a published Rust target triple."""
    system = (system if system is not None else platform.system()).lower()
    machine = (machine if machine is not None else platform.machine()).lower()
    arch = {"amd64": "x86_64", "x64": "x86_64", "x86_64": "x86_64", "arm64": "aarch64", "aarch64": "aarch64"}.get(machine)
    if system == "linux" and arch:
        return f"{arch}-unknown-linux-musl"
    if system == "darwin" and arch == "aarch64":
        return "aarch64-apple-darwin"
    if system == "windows" and arch == "x86_64":
        return "x86_64-pc-windows-msvc"
    raise InstallError(
        f"no published atlas-rs build for {system or '?'}/{machine or '?'}; "
        f"pass --target (one of: {', '.join(TARGETS)}) or build from source: "
        "cargo build --manifest-path rust/Cargo.toml --release"
    )


def version_from_tag(tag: str) -> str:
    m = _TAG.match(tag)
    if not m:
        raise InstallError(f"unrecognised release tag {tag!r} (expected vX.Y.Z or rust-vX.Y.Z)")
    return m.group("version")


def resolve_release(version: str | None, tag: str | None) -> tuple[str, str]:
    """Return ``(version, tag)``; default to the package's own release."""
    if tag:
        found = version_from_tag(tag)
        if version and version.lstrip("v") != found:
            raise InstallError(f"--version {version} does not match --tag {tag}")
        return found, tag
    tag = "v" + (version.lstrip("v") if version is not None else __version__)
    return version_from_tag(tag), tag


def archive_name(version: str, target: str) -> str:
    ext = "zip" if "windows" in target else "tar.gz"
    return f"{BINARY}-{version}-{target}.{ext}"


def binary_name(target: str) -> str:
    return BINARY + (".exe" if "windows" in target else "")


def parse_sha256sums(text: str) -> dict[str, str]:
    """Parse ``sha256sum`` output (``<hex>  <name>`` or ``<hex> *<name>``) into ``{name: hex}``."""
    out: dict[str, str] = {}
    for n, raw in enumerate(text.splitlines(), 1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split(None, 1)
        if len(parts) != 2:
            raise InstallError(f"{SUMS} line {n}: expected '<sha256>  <file>'")
        digest, name = parts[0].lower(), parts[1].strip()
        name = name[1:] if name.startswith("*") else name
        if not _HEX64.match(digest) or not name or "/" in name or "\\" in name:
            raise InstallError(f"{SUMS} line {n}: malformed entry")
        if name in out and out[name] != digest:
            raise InstallError(f"{SUMS}: conflicting digests for {name}")
        out[name] = digest
    return out


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def verify_sha256(path: Path, sums: dict[str, str], name: str | None = None) -> str:
    """Check ``path`` against its ``SHA256SUMS`` entry; returns the digest."""
    name = name or path.name
    expected = sums.get(name)
    if expected is None:
        raise InstallError(f"{SUMS} has no entry for {name}")
    actual = sha256_file(path)
    if actual != expected:
        raise InstallError(f"checksum mismatch for {name}: expected {expected}, got {actual}")
    return actual


def release_base_url(repo: str, tag: str) -> str:
    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repo):
        raise InstallError(f"--repo must be OWNER/NAME, got {repo!r}")
    return f"https://github.com/{repo}/releases/download/{urllib.parse.quote(tag)}"


class _HttpsOnlyRedirects(urllib.request.HTTPRedirectHandler):
    """Follow a redirect only to another ``https://`` URL (``urlopen`` alone also follows one to plain HTTP)."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):  # type: ignore[no-untyped-def]
        target = urllib.parse.urlparse(newurl)
        if target.scheme != "https":
            fp.close()
            source = urllib.parse.urlparse(req.full_url)
            raise InstallError(
                f"refusing a redirect from {source.scheme}://{source.hostname or '?'} to "
                f"{target.scheme or 'an unknown scheme'}://{target.hostname or '?'}: only https:// redirects are followed"
            )
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def download(url: str, dest: Path) -> None:
    scheme = urllib.parse.urlparse(url).scheme
    if scheme not in {"https", "file"}:
        raise InstallError(f"refusing to download over {scheme or 'an unknown scheme'}: {url}")
    req = urllib.request.Request(url, headers={"User-Agent": "atlas-install-rust-binary"})
    opener = urllib.request.build_opener(_HttpsOnlyRedirects)
    try:
        with opener.open(req, timeout=60) as resp, dest.open("wb") as fh:  # noqa: S310 (scheme and redirects checked)
            total = 0
            for chunk in iter(lambda: resp.read(1 << 20), b""):
                total += len(chunk)
                if total > MAX_DOWNLOAD_BYTES:
                    raise InstallError(f"download exceeds {MAX_DOWNLOAD_BYTES} bytes: {url}")
                fh.write(chunk)
    except OSError as e:
        raise InstallError(f"download failed: {url}: {e}") from e


def extract_binary(archive: Path, target: str) -> bytes:
    """Return the bytes of the single ``atlas-rs[.exe]`` member; nothing else is written to disk."""
    want = binary_name(target)

    def pick(names: list[str]) -> str:
        hits = [n for n in names if n.replace("\\", "/").rstrip("/").split("/")[-1] == want]
        if len(hits) != 1:
            raise InstallError(f"{archive.name}: expected exactly one {want}, found {len(hits)}")
        return hits[0]

    if archive.name.endswith(".zip"):
        with zipfile.ZipFile(archive) as zf:
            return zf.read(pick([i.filename for i in zf.infolist() if not i.is_dir()]))
    with tarfile.open(archive, "r:gz") as tf:
        member = tf.getmember(pick([m.name for m in tf.getmembers() if m.isfile()]))
        fh = tf.extractfile(member)
        if fh is None:
            raise InstallError(f"{archive.name}: cannot read {want}")
        return fh.read()


def verify_attestation(archive: Path, repo: str) -> None:
    gh = shutil.which("gh")
    if gh is None:
        raise InstallError("--verify-attestation needs the GitHub CLI (gh) on PATH")
    proc = subprocess.run([gh, "attestation", "verify", str(archive), "--repo", repo], capture_output=True, text=True)
    if proc.returncode != 0:
        raise InstallError(f"attestation verification failed for {archive.name}:\n{proc.stderr.strip() or proc.stdout.strip()}")


def install(binary: bytes, dest_dir: Path, target: str) -> Path:
    dest_dir.mkdir(parents=True, exist_ok=True)
    dest = dest_dir / binary_name(target)
    fd, tmp_name = tempfile.mkstemp(prefix=".atlas-rs-", dir=dest_dir)
    try:
        with os.fdopen(fd, "wb") as fh:
            fh.write(binary)
        mode = os.stat(tmp_name).st_mode
        os.chmod(tmp_name, mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
        os.replace(tmp_name, dest)
    except BaseException:
        Path(tmp_name).unlink(missing_ok=True)
        raise
    return dest


def usage_hint(dest: Path, *, windows: bool | None = None) -> str:
    """Commands that point the launcher at ``dest``, quoted for the shell they are printed for."""
    if os.name == "nt" if windows is None else windows:
        # cmd: quoting the whole assignment keeps spaces and & ^ | < > in the value; PowerShell: '' is a quote.
        literal = str(dest).replace("'", "''")
        return (
            f'  set "ATLAS_RUST_BIN={dest}"\n  set ATLAS_CLI_ENGINE=rust      (or parallel to compare with the Python CLI)\n'
            f"  PowerShell: $env:ATLAS_RUST_BIN = '{literal}'; $env:ATLAS_CLI_ENGINE = 'rust'"
        )
    return f"  export ATLAS_RUST_BIN={shlex.quote(str(dest))}\n  export ATLAS_CLI_ENGINE=rust   # or: parallel, to compare with the Python CLI"


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0], formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--version", help=f"release version X.Y.Z (tag vX.Y.Z; default: {__version__})")
    ap.add_argument("--tag", help="release tag (vX.Y.Z or rust-vX.Y.Z); overrides --version")
    ap.add_argument("--target", choices=TARGETS, help="Rust target triple (default: detect the host)")
    ap.add_argument("--dest", type=Path, help="install directory (default: user cache under atlas/bin/<version>)")
    ap.add_argument("--repo", default=DEFAULT_REPO, help=f"GitHub repository OWNER/NAME (default: {DEFAULT_REPO})")
    ap.add_argument("--base-url", help="download from this https:// or file:// directory instead of the GitHub release (mirrors, tests)")
    ap.add_argument("--verify-attestation", action="store_true", help="also verify the build-provenance attestation with `gh attestation verify`")
    ap.add_argument("--dry-run", action="store_true", help="print what would be downloaded and installed; no network access")
    args = ap.parse_args(argv)

    try:
        version, tag = resolve_release(args.version, args.tag)
        target = args.target or detect_target()
        dest_dir = args.dest.expanduser() if args.dest is not None else cache_dir(version)
        base = (args.base_url.rstrip("/") if args.base_url else release_base_url(args.repo, tag))
        name = archive_name(version, target)
        archive_url, sums_url = f"{base}/{name}", f"{base}/{SUMS}"
        if args.dry_run:
            print(f"tag:      {tag}\ntarget:   {target}\narchive:  {archive_url}\nchecksum: {sums_url}")
            print(f"install:  {dest_dir / binary_name(target)}")
            print(f"attest:   {'gh attestation verify --repo ' + args.repo if args.verify_attestation else 'skipped'}")
            return 0
        with tempfile.TemporaryDirectory(prefix="atlas-rs-download-") as td:
            work = Path(td)
            archive, sums_path = work / name, work / SUMS
            download(sums_url, sums_path)
            download(archive_url, archive)
            digest = verify_sha256(archive, parse_sha256sums(sums_path.read_text(encoding="utf-8")), name)
            print(f"sha256 ok: {name} {digest}")
            if args.verify_attestation:
                verify_attestation(archive, args.repo)
                print(f"attestation ok: {name}")
            dest = install(extract_binary(archive, target), dest_dir, target)
    except InstallError as e:
        print(f"install_rust_binary: {e}", file=sys.stderr)
        return 1
    print(f"installed {dest}\n\nUse it from the Python launcher:\n{usage_hint(dest)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
