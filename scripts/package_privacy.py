"""Normalize checkout paths and reject known local paths in package payloads."""
import os
from pathlib import Path
import re


def path_mappings(root, environment):
    home = Path.home()
    roots = (
        (home, "/build/home"),
        (root / environment.get("CARGO_HOME", home / ".cargo"), "/build/cargo"),
        (root / environment.get("RUSTUP_HOME", home / ".rustup"), "/build/rustup"),
        (root, "/build/sparkline"),
    )
    mappings = {}
    for directory, alias in roots:
        for path in (directory.absolute(), directory.resolve()):
            if path != Path(path.anchor):
                mappings[str(path)] = alias
    # Rust applies the last matching remapping, so more specific paths go last.
    return sorted(mappings.items(), key=lambda mapping: len(mapping[0]))


def compiler_environment(mappings, environment=None):
    env = dict(os.environ if environment is None else environment)
    if "CARGO_ENCODED_RUSTFLAGS" in env:
        flags = env["CARGO_ENCODED_RUSTFLAGS"].split("\x1f") if env["CARGO_ENCODED_RUSTFLAGS"] else []
    else:
        flags = env.get("RUSTFLAGS", "").split()
    flags.extend(f"--remap-path-prefix={source}={alias}" for source, alias in mappings)
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(flags)
    return env


def require_no_local_paths(stage, mappings):
    forms = set()
    for source, _ in mappings:
        windows = source.replace("/", "\\")
        forms.update((source, windows, windows.replace("\\", "\\\\"), source.replace("\\", "/")))
    patterns = []
    if forms:
        for encoding, continuation in (("utf-8", rb"[\w.-]"), ("utf-16-le", rb"[\w.-]\x00")):
            alternatives = b"|".join(re.escape(form.encode(encoding)) for form in sorted(forms))
            # Ignore other components such as /roots and /org/a11y/accessible/root.
            patterns.append(re.compile(rb"(?<!" + continuation + rb")(?:" + alternatives
                                       + rb")(?!" + continuation + rb")"))

    for file in sorted(stage.rglob("*")):
        if file.is_file():
            data = file.read_bytes()
            if any(pattern.search(data) for pattern in patterns):
                raise ValueError(f"Local build path in package file: {file.relative_to(stage)}")
