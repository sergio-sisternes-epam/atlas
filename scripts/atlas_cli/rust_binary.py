"""Shared naming and cache layout for the Rust installer and launcher."""

import os
from pathlib import Path
from typing import Mapping

BINARY_NAME = "atlas-rs"
WINDOWS = os.name == "nt"


def cache_dir(version: str, environ: Mapping[str, str] | None = None) -> Path:
    env = os.environ if environ is None else environ
    variable = "LOCALAPPDATA" if WINDOWS else "XDG_CACHE_HOME"
    base = env.get(variable)
    if base:
        root = Path(base).expanduser()
    else:
        root = Path.home() / ("AppData/Local" if WINDOWS else ".cache")
    return root / "atlas" / "bin" / version


def native_binary_name() -> str:
    return BINARY_NAME + (".exe" if WINDOWS else "")
