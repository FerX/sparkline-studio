#!/usr/bin/env python3
"""Audit embedded catalog parity and likely visible Rust UI literals.

The literal scan is intentionally conservative evidence, not a Rust parser. It
targets widget APIs that render their string argument directly and reports each
candidate for review. Dynamic user data, protocol text and diagnostics are not
automatically classified as translatable.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from bisect import bisect_left
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
CATALOGS = {
    "en": ROOT / "assets/i18n/en.json",
    "it": ROOT / "assets/i18n/it.json",
}
COOKED_STRING = r'"((?:[^"\\]|\\[\s\S])*)"'
VISIBLE_CALLS = re.compile(
    r"(?:\.label|\.heading|\.strong|\.button|\.on_hover_text|"
    r"\.on_disabled_hover_text|Button::new|ComboBox::from_label|"
    r"\.hint_text|\.selected_text)\s*\(\s*" + COOKED_STRING
)
ICON_BUTTON = re.compile(
    r"icons::button\s*\(\s*[^,\r\n]+,\s*[^,\r\n]+,\s*" + COOKED_STRING
)
PLACEHOLDER = re.compile(r"\{([A-Za-z0-9_]+)\}")


def load_catalog(path: Path) -> dict[str, str]:
    def checked_entries(pairs):
        entries = {}
        for key, value in pairs:
            if key in entries:
                raise ValueError(f"duplicate catalog key {key!r}")
            if not isinstance(value, str) or not value.strip():
                raise ValueError(f"empty or non-text translation for {key!r}")
            try:
                key.encode("utf-8")
                value.encode("utf-8")
            except UnicodeEncodeError as error:
                raise ValueError(f"invalid Unicode in translation {key!r}") from error
            entries[key] = value
        return entries

    try:
        catalog = json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=checked_entries)
        if not isinstance(catalog, dict):
            raise ValueError("expected a JSON object")
    except (OSError, ValueError) as error:
        raise ValueError(f"{path}: {error}") from error
    return catalog


def load_catalogs() -> dict[str, dict[str, str]]:
    return {name: load_catalog(path) for name, path in CATALOGS.items()}


def catalog_errors(catalogs: dict[str, dict[str, str]]) -> list[str]:
    errors: list[str] = []
    english = catalogs["en"]
    for locale, catalog in catalogs.items():
        missing = sorted(set(english) - set(catalog))
        extra = sorted(set(catalog) - set(english))
        if missing:
            errors.append(f"{locale}: missing keys: {', '.join(missing)}")
        if extra:
            errors.append(f"{locale}: extra keys: {', '.join(extra)}")
        for key in sorted(set(english) & set(catalog)):
            source_fields = sorted(PLACEHOLDER.findall(english[key]))
            target_fields = sorted(PLACEHOLDER.findall(catalog[key]))
            if source_fields != target_fields:
                errors.append(
                    f"{locale}:{key}: placeholders {target_fields} != {source_fields}"
                )
    return errors


def source_literals(source: str) -> list[tuple[int, str]]:
    line_breaks = [match.start() for match in re.finditer(r"\n", source)]
    matches = sorted(
        (match.start(), match.group(1))
        for pattern in (VISIBLE_CALLS, ICON_BUTTON)
        for match in pattern.finditer(source)
    )
    return [(bisect_left(line_breaks, offset) + 1, value) for offset, value in matches]


def visible_literals() -> list[tuple[str, int, str]]:
    candidates: list[tuple[str, int, str]] = []
    for path in sorted((ROOT / "src/app").rglob("*.rs")):
        if path.name == "localization.rs":
            continue
        name = path.relative_to(ROOT).as_posix()
        candidates.extend(
            (name, line, value) for line, value in source_literals(path.read_text(encoding="utf-8"))
        )
    return candidates


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--fail-on-literals",
        action="store_true",
        help="also fail if the source scan finds any candidates",
    )
    args = parser.parse_args()

    try:
        catalogs = load_catalogs()
    except ValueError as error:
        print(f"catalog error: {error}", file=sys.stderr)
        return 1
    errors = catalog_errors(catalogs)
    literals = visible_literals()
    print(f"catalog keys: {len(catalogs['en'])}")
    if errors:
        print("catalog errors:")
        for error in errors:
            print(f"  - {error}")
    print(f"visible literal candidates: {len(literals)}")
    for path, line, value in literals:
        single_line = value.replace("\n", r"\n")
        print(f"  {path}:{line}: {single_line}")
    return 1 if errors or (args.fail_on_literals and literals) else 0


if __name__ == "__main__":
    raise SystemExit(main())
