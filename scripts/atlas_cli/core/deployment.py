"""Host-owned Atlas client trust inputs, never read from the store."""

from __future__ import annotations

import hashlib
import json
import os
import stat
from pathlib import Path
from typing import Any


def trusted_file(path: Path, root: Path) -> Path:
    path = Path(path)
    if not path.is_absolute() or path.resolve() != path or path.is_relative_to(root.resolve()):
        raise ValueError("trust inputs must be absolute, non-symlink paths outside the store")
    try:
        for part in (path, *path.parents):
            info = part.lstat()
            if info.st_uid not in (0, os.geteuid()) or (
                info.st_mode & 0o022 and not (part != path and info.st_mode & stat.S_ISVTX and info.st_uid == 0)
            ):
                raise ValueError("unsafe owner or permissions on deployment input")
            if part == path:
                if not stat.S_ISREG(info.st_mode):
                    raise ValueError("deployment input is not a regular file")
                if info.st_nlink != 1:
                    raise ValueError("deployment input must not have hard links")
            elif (part / "CONTRACT.json").exists() or (part / "SCHEMA.json").exists():
                raise ValueError("deployment input inside a store")
    except OSError as e:
        raise ValueError("deployment input is unavailable") from e
    return path


def deployment(root: Path) -> dict[str, Any]:
    config = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config")
    for path in (Path("/etc/atlas-client/deployment.json"), config / "atlas/deployment.json"):
        try:
            path.lstat()
        except FileNotFoundError:
            continue
        except OSError as e:
            raise ValueError("cannot access deployment configuration") from e
        try:
            doc = json.loads(trusted_file(path, root).read_bytes())
        except (OSError, ValueError) as e:
            raise ValueError("invalid deployment configuration") from e
        if not isinstance(doc, dict):
            raise ValueError("deployment configuration must be an object")
        return doc
    return {}


def trusted_command(root: Path, key: str, env: str) -> Path:
    spec = deployment(root).get(key)
    if not isinstance(spec, dict) or not isinstance(spec.get("path"), str):
        raise ValueError(f"no pinned {key} in deployment configuration")
    if key == "jdex_checker" and spec.get("version") != "0.1.1":
        raise ValueError("JDex checker must be pinned at version 0.1.1")
    path = trusted_file(Path(spec["path"]), root)
    if os.environ.get(env) and os.environ[env] != str(path):
        raise ValueError(f"{env} differs from the deployment pin")
    try:
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
    except OSError as e:
        raise ValueError(f"cannot read {key}") from e
    if spec.get("sha256") not in (digest, f"sha256:{digest}"):
        raise ValueError(f"{key} digest differs from the deployment pin")
    return path
