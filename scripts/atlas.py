#!/usr/bin/env python3
"""Shim — all logic lives in atlas_cli/ (Click wiring)."""

from __future__ import annotations

import os
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

if __name__ == "__main__" and (os.environ.get("ATLAS_CLI_ENGINE") or os.environ.get("ATLAS_EXPERIMENTAL_RUST")):
    # Opt-in experimental native engine (atlas_cli/experimental_rust.py); unset = Python.
    from atlas_cli.experimental_rust import dispatch

    _code = dispatch(
        sys.argv[1:],
        prog=os.path.basename(sys.argv[0]),
        python_cmd=[sys.executable, str(Path(__file__).resolve())],
    )
    if _code is not None:
        raise SystemExit(_code)

from atlas_cli.cli import main

if __name__ == "__main__":
    main()
