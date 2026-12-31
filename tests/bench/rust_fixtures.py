"""Materialize shared Rust inputs for the optional benchmarks and WASI checks."""
from contextlib import contextmanager
from functools import cache
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]


@contextmanager
def exported(module):
    with tempfile.TemporaryDirectory(prefix="php-rs-fixtures-") as tmp:
        exporter = Path(tmp) / "export"
        directory = Path(tmp) / "project"
        subprocess.run(["rustc", "--edition=2024", ROOT / module, "-o", exporter], check=True)
        subprocess.run([exporter, directory], check=True)
        yield directory


@cache
def shared_inputs():
    sources = {}
    for module in ("crates/php-engine/src/compat/shared.rs", "crates/php-cli/tests/compat/shared.rs"):
        with exported(module) as directory:
            for path in directory.rglob("*.php"):
                name = str(path.relative_to(directory))
                if name in sources:
                    raise ValueError(f"Duplicate benchmark input {name}")
                sources[name] = path.read_bytes()
    return sources


def case_source(name):
    return shared_inputs()[name]
