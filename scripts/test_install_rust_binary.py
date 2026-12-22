#!/usr/bin/env python3
"""Offline tests for scripts/install_rust_binary.py (no network: file:// release mirror)."""

from __future__ import annotations

import contextlib
import hashlib
import io
import os
import sys
import tarfile
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

import install_rust_binary as irb  # noqa: E402
from atlas_cli import __version__, rust_binary  # noqa: E402

SUMS_OK = (
    "1111111111111111111111111111111111111111111111111111111111111111  atlas-rs-0.14.2-x86_64-unknown-linux-musl.tar.gz\n"
    "2222222222222222222222222222222222222222222222222222222222222222 *atlas-rs-0.14.2-x86_64-pc-windows-msvc.zip\n"
)


class TargetDetection(unittest.TestCase):
    def test_known_hosts(self) -> None:
        cases = {
            ("Linux", "x86_64"): "x86_64-unknown-linux-musl",
            ("Linux", "amd64"): "x86_64-unknown-linux-musl",
            ("Linux", "aarch64"): "aarch64-unknown-linux-musl",
            ("Linux", "arm64"): "aarch64-unknown-linux-musl",
            ("Darwin", "arm64"): "aarch64-apple-darwin",
            ("Windows", "AMD64"): "x86_64-pc-windows-msvc",
        }
        for (system, machine), target in cases.items():
            self.assertEqual(irb.detect_target(system, machine), target)

    def test_unpublished_hosts_point_at_source_build(self) -> None:
        for system, machine in (("Darwin", "x86_64"), ("Linux", "riscv64"), ("Windows", "ARM64"), ("FreeBSD", "amd64")):
            with self.assertRaises(irb.InstallError) as ctx:
                irb.detect_target(system, machine)
            self.assertIn("cargo build", str(ctx.exception))


class ReleaseNaming(unittest.TestCase):
    def test_tags_and_versions(self) -> None:
        self.assertEqual(irb.resolve_release("0.14.2", None), ("0.14.2", "v0.14.2"))
        self.assertEqual(irb.resolve_release("v0.14.2", None), ("0.14.2", "v0.14.2"))
        self.assertEqual(irb.resolve_release(None, "rust-v0.15.0-beta.1"), ("0.15.0-beta.1", "rust-v0.15.0-beta.1"))
        for bad in (("0.14.2", "v0.14.3"), (None, "latest"), ("1.2", None)):
            with self.assertRaises(irb.InstallError):
                irb.resolve_release(*bad)

    def test_archive_names(self) -> None:
        self.assertEqual(irb.archive_name("0.14.2", "aarch64-apple-darwin"), "atlas-rs-0.14.2-aarch64-apple-darwin.tar.gz")
        self.assertEqual(irb.archive_name("0.14.2", "x86_64-pc-windows-msvc"), "atlas-rs-0.14.2-x86_64-pc-windows-msvc.zip")
        with self.assertRaises(irb.InstallError):
            irb.release_base_url("not a repo", "v1.0.0")


class InstallDefaults(unittest.TestCase):
    def test_package_version_and_platform_cache(self) -> None:
        home = Path.cwd() / "test-home"
        for windows, var, fallback, target, binary in (
            (False, "XDG_CACHE_HOME", home / ".cache", "x86_64-unknown-linux-musl", "atlas-rs"),
            (True, "LOCALAPPDATA", home / "AppData" / "Local", "x86_64-pc-windows-msvc", "atlas-rs.exe"),
        ):
            for value in (None, "", str(home / "custom cache")):
                with self.subTest(windows=windows, value=value):
                    out = io.StringIO()
                    env = {} if value is None else {var: value}
                    with (
                        patch.object(rust_binary, "WINDOWS", windows),
                        patch.object(Path, "home", return_value=home),
                        patch.dict(os.environ, env, clear=True),
                        contextlib.redirect_stdout(out),
                    ):
                        self.assertEqual(irb.main(["--target", target, "--dry-run"]), 0)
                    self.assertIn(f"/download/v{__version__}/", out.getvalue())
                    dest = (Path(value) if value else fallback) / "atlas" / "bin" / __version__ / binary
                    self.assertIn(f"install:  {dest}\n", out.getvalue())

    def test_tag_changes_the_default_cache_version(self) -> None:
        out = io.StringIO()
        env = {key: str(Path.cwd()) for key in ("XDG_CACHE_HOME", "LOCALAPPDATA")}
        with patch.dict(os.environ, env), contextlib.redirect_stdout(out):
            self.assertEqual(irb.main(["--tag", "rust-v1.2.3-beta", "--target", "aarch64-apple-darwin", "--dry-run"]), 0)
        self.assertIn(f"install:  {Path.cwd() / 'atlas' / 'bin' / '1.2.3-beta' / 'atlas-rs'}\n", out.getvalue())


class Checksums(unittest.TestCase):
    def test_parse_text_and_binary_mode_entries(self) -> None:
        sums = irb.parse_sha256sums("# comment\n\n" + SUMS_OK)
        self.assertEqual(sums["atlas-rs-0.14.2-x86_64-unknown-linux-musl.tar.gz"], "1" * 64)
        self.assertEqual(sums["atlas-rs-0.14.2-x86_64-pc-windows-msvc.zip"], "2" * 64)

    def test_rejects_malformed_entries(self) -> None:
        for text in ("abc  file\n", "1" * 64 + "\n", "1" * 64 + "  ../escape\n", "1" * 64 + "  a\n" + "2" * 64 + "  a\n"):
            with self.assertRaises(irb.InstallError):
                irb.parse_sha256sums(text)

    def test_verify(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "a.tar.gz"
            path.write_bytes(b"payload")
            good = hashlib.sha256(b"payload").hexdigest()
            self.assertEqual(irb.verify_sha256(path, {"a.tar.gz": good}), good)
            with self.assertRaises(irb.InstallError):
                irb.verify_sha256(path, {"a.tar.gz": "0" * 64})
            with self.assertRaises(irb.InstallError):
                irb.verify_sha256(path, {})


def _tar(path: Path, members: dict[str, bytes]) -> None:
    with tarfile.open(path, "w:gz") as tf:
        for name, data in members.items():
            info = tarfile.TarInfo(name)
            info.size = len(data)
            tf.addfile(info, io.BytesIO(data))


class EndToEnd(unittest.TestCase):
    """Install from a local file:// mirror laid out like a GitHub release."""

    def setUp(self) -> None:
        self._td = tempfile.TemporaryDirectory(prefix="atlas-install-test-")
        self.tmp = Path(self._td.name)
        self.mirror = self.tmp / "mirror"
        self.mirror.mkdir()
        self.target = "x86_64-unknown-linux-musl"
        self.name = irb.archive_name("0.14.2", self.target)
        prefix = f"atlas-rs-0.14.2-{self.target}/"
        _tar(self.mirror / self.name, {prefix + "atlas-rs": b"#!fake binary\n", prefix + "LICENSE": b"license\n", prefix + "NOTICE": b"notice\n"})
        digest = irb.sha256_file(self.mirror / self.name)
        (self.mirror / "SHA256SUMS").write_text(f"{digest}  {self.name}\n", encoding="utf-8")

    def tearDown(self) -> None:
        self._td.cleanup()

    def run_main(self, *extra: str) -> tuple[int, str, str]:
        out, err = io.StringIO(), io.StringIO()
        args = ["--version", "0.14.2", "--target", self.target, "--dest", str(self.tmp / "bin"), "--base-url", self.mirror.as_uri(), *extra]
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = irb.main(args)
        return code, out.getvalue(), err.getvalue()

    def test_installs_verified_binary(self) -> None:
        code, out, err = self.run_main()
        self.assertEqual(code, 0, err)
        installed = self.tmp / "bin" / "atlas-rs"
        self.assertEqual(installed.read_bytes(), b"#!fake binary\n")
        self.assertTrue(installed.stat().st_mode & 0o100)
        self.assertEqual(sorted(p.name for p in (self.tmp / "bin").iterdir()), ["atlas-rs"])
        self.assertIn("ATLAS_RUST_BIN=", out)
        self.assertIn("ATLAS_CLI_ENGINE=rust", out)

    def test_checksum_mismatch_installs_nothing(self) -> None:
        (self.mirror / "SHA256SUMS").write_text(f"{'0' * 64}  {self.name}\n", encoding="utf-8")
        code, _out, err = self.run_main()
        self.assertEqual(code, 1)
        self.assertIn("checksum mismatch", err)
        self.assertFalse((self.tmp / "bin").exists())

    def test_dry_run_touches_nothing(self) -> None:
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = irb.main(["--tag", "rust-v0.14.2", "--target", "aarch64-apple-darwin", "--dest", str(self.tmp / "bin"), "--dry-run"])
        self.assertEqual(code, 0, err.getvalue())
        self.assertIn("https://github.com/sergio-sisternes-epam/atlas/releases/download/rust-v0.14.2/atlas-rs-0.14.2-aarch64-apple-darwin.tar.gz", out.getvalue())
        self.assertFalse((self.tmp / "bin").exists())

    def test_zip_archive_and_ambiguous_members(self) -> None:
        archive = self.tmp / "a.zip"
        with zipfile.ZipFile(archive, "w") as zf:
            zf.writestr("d/atlas-rs.exe", b"exe")
            zf.writestr("d/LICENSE", b"l")
        self.assertEqual(irb.extract_binary(archive, "x86_64-pc-windows-msvc"), b"exe")
        bad = self.tmp / "bad.tar.gz"
        _tar(bad, {"a/atlas-rs": b"1", "b/atlas-rs": b"2"})
        with self.assertRaises(irb.InstallError):
            irb.extract_binary(bad, self.target)

    def test_refuses_plain_http(self) -> None:
        with self.assertRaises(irb.InstallError):
            irb.download("http://example.invalid/x", self.tmp / "x")


if __name__ == "__main__":
    unittest.main()
