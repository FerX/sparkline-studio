#!/usr/bin/env python3
"""Compare normalized standalone panels with the pinned local legacy oracle."""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[1]
REVISION = "d09a07ea464f674fc320a88426c033ee7ddfe691"
SVG_NS = "{http://www.w3.org/2000/svg}"
NUMBER = r"[-+]?(?:\d*\.\d+|\d+)"


def base_spec() -> dict:
    return {
        "width": 180,
        "depth": 120,
        "height": 60,
        "thickness": 3,
        "lid": True,
        "compartments": True,
        "columns": 3,
        "rows": 2,
        "divider_height": 45,
        "removed": [],
        "partition": None,
        "wall_layout": None,
        "wall_links": None,
        "finger_width": None,
        "finger_space": None,
        "joint_clearance": 0,
        "lid_style": "none",
        "lid_handle": "none",
        "lid_clearance": 0.1,
        "lid_play": 0.3,
        "lid_height": 12,
        "brim_height": 3,
        "handle_height": 24,
        "fitted_handles": False,
        "handle_width": 0,
        "handle_axis": 0,
        "handle_clearance": 0,
        "fang_size": 0,
        "split": None,
        "inset_openings": [],
        "inset_hole_diameter": 20,
        "inset_slot_length": 30,
        "inset_slot_width": 10,
        "inset_slot_inset": 15,
        "assembly_references": False,
        "reference_height": 3,
        "reference_margin": 2,
    }


def corpus() -> list[tuple[str, dict]]:
    cases = []
    for style in ("none", "flat", "overthetop", "ontop", "flatbrim", "flatfang", "inset"):
        spec = base_spec()
        spec["lid_style"] = style
        if style == "inset":
            spec["inset_openings"] = ["center", "top", "left"]
        cases.append((f"lid-{style}", spec))
    partition = base_spec()
    partition.update(columns=1, rows=1, partition=["v", 0.5, [], ["h", 0.5, [], []]])
    cases.append(("partition-tree", partition))
    layout = base_spec()
    layout.update(
        columns=2,
        rows=2,
        wall_layout={
            "xs": [0.5],
            "ys": [0.5],
            "v": [[True, True, True], [True, False, True]],
            "h": [[True, True], [True, True], [True, True]],
        },
        wall_links=None,
    )
    cases.append(("wall-mask", layout))
    clearance = base_spec()
    clearance["joint_clearance"] = 0.2
    cases.append(("joint-clearance", clearance))
    return cases


def legacy_request(spec: dict) -> bytes:
    return json.dumps({"schema": 10, "revision": REVISION, "spec": spec}).encode()


def run(command: list[str], payload: bytes, env: dict | None = None) -> dict:
    process = subprocess.run(command, input=payload, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
    if process.returncode:
        raise RuntimeError(process.stderr.decode().strip())
    return json.loads(process.stdout)


def path_points(data: str) -> list[tuple[float, float]]:
    tokens = re.findall(r"[A-Za-z]|" + NUMBER, data)
    points = []
    x = y = 0.0
    command = None
    index = 0
    arity = {"M": 2, "L": 2, "H": 1, "V": 1, "C": 6, "Q": 4}
    while index < len(tokens):
        if tokens[index].isalpha():
            command = tokens[index].upper()
            index += 1
            if command == "Z":
                continue
        if command not in arity:
            raise RuntimeError(f"unsupported SVG command {command}")
        count = arity[command]
        values = [float(value) for value in tokens[index : index + count]]
        index += count
        if command in ("M", "L"):
            x, y = values
            points.append((x, y))
        elif command == "H":
            x = values[0]
            points.append((x, y))
        elif command == "V":
            y = values[0]
            points.append((x, y))
        elif command == "C":
            points.extend([(values[0], values[1]), (values[2], values[3])])
            x, y = values[4:]
            points.append((x, y))
        elif command == "Q":
            points.append((values[0], values[1]))
            x, y = values[2:]
            points.append((x, y))
    return points


def legacy_role(identity: str, kind: str, style: str) -> str:
    if identity.startswith("wall/"):
        return identity.replace("wall/", "") + "_wall"
    if identity.startswith("divider/horizontal"):
        return "horizontal_divider"
    if identity.startswith("divider/vertical"):
        return "vertical_divider"
    if kind == "floor":
        return "floor"
    if kind == "support":
        return "lid_support"
    if style == "flatfang" and kind == "rectangle" and "lid-top" not in identity:
        return "lid_fang"
    for token, role in (
        ("lid-bottom", "lid_bottom"),
        ("lid-top", "lid_top"),
        ("inset-lid", "lid_top"),
        ("lid-brim", "lid_brim"),
        ("lid-front", "lid_side"),
        ("lid-back", "lid_side"),
        ("lid-left", "lid_side"),
        ("lid-right", "lid_side"),
        ("lid-fangs", "lid_fang"),
    ):
        if token in identity:
            return role
    return "other"


def legacy_metrics(result: dict, style: str) -> dict[str, list[tuple[float, float, int, int]]]:
    root = ET.fromstring(result["svg"])
    groups = {group.attrib["id"]: group for group in root.findall(SVG_NS + "g")}
    metrics: dict[str, list[tuple[float, float, int]]] = {}
    for part in result["manifest"]["parts"]:
        points = []
        paths = groups[f"p-{part['group']}"].findall(SVG_NS + "path")
        for path in paths:
            if path.attrib.get("stroke") == "rgb(0,0,0)":
                points.extend(path_points(path.attrib["d"]))
        if not points:
            continue
        width = max(x for x, _ in points) - min(x for x, _ in points)
        height = max(y for _, y in points) - min(y for _, y in points)
        role = legacy_role(part["identity"], part["kind"], style)
        metrics.setdefault(role, []).append((width, height, len(points), max(0, len(paths) - 1)))
    return metrics


def current_metrics(proposal: dict) -> dict[str, list[tuple[float, float, int, int]]]:
    metrics: dict[str, list[tuple[float, float, int]]] = {}
    for panel in proposal["panels"]:
        bounds = panel["bounds"]
        contour = panel["outer"]
        count = len(contour.get("points", []))
        metrics.setdefault(panel["role"], []).append(
            (
                bounds["max_x"] - bounds["min_x"],
                bounds["max_y"] - bounds["min_y"],
                count,
                len(panel["holes"]),
            )
        )
    return metrics


def normalized(values: list[tuple[float, float, int, int]]) -> list[tuple[float, float, int, int]]:
    return sorted(
        (round(min(w, h), 6), round(max(w, h), 6), vertices, holes)
        for w, h, vertices, holes in values
    )


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, default=ROOT / "target/release/sparkline-box-design")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--legacy-root", type=Path, required=True, help="Checkout of the pinned legacy product")
    parser.add_argument("--legacy-python", type=Path, required=True, help="Python with the legacy dependencies installed")
    args = parser.parse_args()
    env = dict(os.environ, PYTHONPATH=str(args.legacy_root / "src/SparkLine"))
    reports = []
    for name, spec in corpus():
        payload = legacy_request(spec)
        legacy = run([str(args.legacy_python), "-m", "sparkline.box_design", "--assembly"], payload, env)
        current = run([str(args.binary), "--legacy"], payload)
        expected = legacy_metrics(legacy, spec["lid_style"])
        actual = current_metrics(current)
        roles = sorted(set(expected) | set(actual))
        differences = []
        detail_differences = []
        max_dimension_delta = 0.0
        for role in roles:
            left = normalized(expected.get(role, []))
            right = normalized(actual.get(role, []))
            if len(left) != len(right):
                differences.append({"role": role, "legacy_count": len(left), "rust_count": len(right)})
                continue
            deltas = [max(abs(a[0] - b[0]), abs(a[1] - b[1])) for a, b in zip(left, right)]
            delta = max(deltas, default=0.0)
            max_dimension_delta = max(max_dimension_delta, delta)
            if delta > 0.001:
                differences.append({"role": role, "max_dimension_delta_mm": delta, "legacy": left, "rust": right})
            if any(a[2:] != b[2:] for a, b in zip(left, right)):
                detail_differences.append(
                    {
                        "role": role,
                        "legacy_vertices_holes": [value[2:] for value in left],
                        "rust_vertices_holes": [value[2:] for value in right],
                    }
                )
        reports.append(
            {
                "case": name,
                "max_dimension_delta_mm": max_dimension_delta,
                "differences": differences,
                "detail_differences": detail_differences,
                "legacy_roles": {key: len(value) for key, value in expected.items()},
                "rust_roles": {key: len(value) for key, value in actual.items()},
            }
        )
    report = {
        "legacy_revision": REVISION,
        "runtime": "operator-configured legacy Python",
        "comparison": "black cut-path envelope and semantic panel multiplicity; vertex counts recorded but not asserted",
        "cases": reports,
    }
    output = json.dumps(report, indent=2, sort_keys=True) + "\n"
    if args.output:
        args.output.write_text(output)
    print(output, end="")


if __name__ == "__main__":
    main()
