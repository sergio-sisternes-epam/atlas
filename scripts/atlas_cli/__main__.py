from __future__ import annotations

import os
import sys

if __name__ == "__main__" and (os.environ.get("ATLAS_CLI_ENGINE") or os.environ.get("ATLAS_EXPERIMENTAL_RUST")):
    # Opt-in experimental native engine (experimental_rust.py); unset = Python.
    from pathlib import Path

    from .experimental_rust import dispatch

    _scripts = str(Path(__file__).resolve().parents[1])
    _code = dispatch(
        sys.argv[1:],
        prog=f"python -m {__package__}",
        python_cmd=[sys.executable, "-m", str(__package__)],
        python_env={"PYTHONPATH": os.pathsep.join(p for p in (_scripts, os.environ.get("PYTHONPATH", "")) if p)},
    )
    if _code is not None:
        raise SystemExit(_code)

from .cli import main

if __name__ == "__main__":
    main()
