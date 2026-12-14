#!/usr/bin/env python3
"""Compare normalized material geometry with the pinned local legacy oracle.

Run this script with the bundled legacy Python runtime, which already contains
Shapely and svgpathtools. It does not add a shipping dependency.
"""
from __future__ import annotations

import argparse
import itertools
import json
import os
from pathlib import Path
import subprocess
import sys
import xml.etree.ElementTree as ET

from shapely import affinity
from shapely.geometry import LineString, Point as ShapelyPoint, Polygon
from shapely.ops import polygonize, unary_union
from svgpathtools import Line, parse_path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from differential_oracle import (  # noqa: E402
    REVISION,
    ROOT,
    SVG_NS,
    corpus,
    legacy_request,
    legacy_role,
    run,
)

SAMPLE_STEP_MM = 0.05
DIMENSION_TOLERANCE_MM = 0.001
# Curved SVG paths are sampled at 0.05 mm solely for this development oracle.
# The area allowance covers that deterministic polygonization error; the much
# tighter Hausdorff limit still rejects a displaced or misshaped boundary.
AREA_TOLERANCE_MM2 = 0.02
BOUNDARY_TOLERANCE_MM = 0.001


def sampled_subpaths(path_data: str) -> list[LineString]:
    lines = []
    for subpath in parse_path(path_data).continuous_subpaths():
        points: list[tuple[float, float]] = []
        for segment in subpath:
            samples = (
                1
                if isinstance(segment, Line)
                else max(1, int(segment.length(error=1e-8) / SAMPLE_STEP_MM + 0.999999))
            )
            for index in range(samples):
                value = segment.point(index / samples)
                point = (float(value.real), float(value.imag))
                if not points or point != points[-1]:
                    points.append(point)
        if subpath:
            value = subpath[-1].end
            point = (float(value.real), float(value.imag))
            if not points or point != points[-1]:
                points.append(point)
        if len(points) >= 2:
            lines.append(LineString(points))
    return lines


def closed_polygons(paths: list[ET.Element]) -> list[Polygon]:
    linework = []
    for path in paths:
        linework.extend(sampled_subpaths(path.attrib["d"]))
    return [polygon for polygon in polygonize(unary_union(linework)) if polygon.area > 1e-9]


def legacy_material(group: ET.Element):
    paths = group.findall(SVG_NS + "path")
    black = [path for path in paths if path.attrib.get("stroke") == "rgb(0,0,0)"]
    cuts = [path for path in paths if path.attrib.get("stroke") == "rgb(0,0,255)"]
    boundary_polygons = closed_polygons(black)
    if not boundary_polygons:
        raise RuntimeError(f"legacy group {group.attrib.get('id')} has no closed boundary")
    outer = max(boundary_polygons, key=lambda polygon: polygon.area)
    cut_polygons = closed_polygons(cuts)
    material = outer.difference(unary_union(cut_polygons)) if cut_polygons else outer
    if material.is_empty or not material.is_valid:
        raise RuntimeError(f"legacy group {group.attrib.get('id')} produced invalid material")
    return material


def rust_contour(contour: dict):
    kind = contour["kind"]
    if kind == "polygon":
        points = [(point["x"], point["y"]) for point in contour["points"]]
        return Polygon(points)
    if kind == "circle":
        center = contour["center"]
        return ShapelyPoint(center["x"], center["y"]).buffer(contour["radius"], quad_segs=256)
    if kind == "capsule":
        start, end = contour["start"], contour["end"]
        return LineString([(start["x"], start["y"]), (end["x"], end["y"])]).buffer(
            contour["radius"], quad_segs=256, cap_style="round"
        )
    raise RuntimeError(f"unsupported Rust contour kind {kind}")


def rust_material(panel: dict):
    material = rust_contour(panel["outer"])
    for contour in panel["holes"]:
        material = material.difference(rust_contour(contour))
    if material.is_empty or not material.is_valid:
        raise RuntimeError(f"Rust panel {panel['id']} produced invalid material")
    return material


def normalize_bounds(geometry):
    min_x, min_y, _, _ = geometry.bounds
    return affinity.translate(geometry, xoff=-min_x, yoff=-min_y)


def orientations(geometry):
    # Eight rigid/reflected orientations make comparison independent of page
    # placement, panel rotation and legacy drawing direction.
    for matrix in (
        (1, 0, 0, 1),
        (-1, 0, 0, 1),
        (1, 0, 0, -1),
        (-1, 0, 0, -1),
        (0, 1, 1, 0),
        (0, -1, 1, 0),
        (0, 1, -1, 0),
        (0, -1, -1, 0),
    ):
        yield normalize_bounds(affinity.affine_transform(geometry, (*matrix, 0, 0)))


def compare_pair(legacy, rust) -> dict:
    legacy = normalize_bounds(legacy)
    best = None
    for candidate in orientations(rust):
        symmetric_area = legacy.symmetric_difference(candidate).area
        dimension_delta = max(
            abs((legacy.bounds[2] - legacy.bounds[0]) - (candidate.bounds[2] - candidate.bounds[0])),
            abs((legacy.bounds[3] - legacy.bounds[1]) - (candidate.bounds[3] - candidate.bounds[1])),
        )
        metric = (symmetric_area, dimension_delta)
        if best is None or metric < best[0]:
            best = (metric, candidate)
    (symmetric_area, dimension_delta), candidate = best
    boundary_distance = legacy.boundary.hausdorff_distance(candidate.boundary)
    reference_area = max(legacy.area, candidate.area, 1e-12)
    return {
        "legacy_area_mm2": legacy.area,
        "rust_area_mm2": candidate.area,
        "symmetric_difference_mm2": symmetric_area,
        "symmetric_difference_ratio": symmetric_area / reference_area,
        "boundary_hausdorff_mm": boundary_distance,
        "dimension_delta_mm": dimension_delta,
        "equivalent_within_tolerance": (
            symmetric_area <= AREA_TOLERANCE_MM2
            and boundary_distance <= BOUNDARY_TOLERANCE_MM
            and dimension_delta <= DIMENSION_TOLERANCE_MM
        ),
    }


def best_role_matching(legacy: list, rust: list) -> list[dict]:
    if len(legacy) != len(rust):
        return []
    best = None
    for permutation in itertools.permutations(range(len(rust))):
        comparisons = [compare_pair(left, rust[index]) for left, index in zip(legacy, permutation)]
        score = sum(item["symmetric_difference_mm2"] for item in comparisons)
        if best is None or score < best[0]:
            best = (score, permutation, comparisons)
    _, permutation, comparisons = best
    return [dict(item, legacy_index=index, rust_index=permutation[index]) for index, item in enumerate(comparisons)]


def metrics(legacy_result: dict, rust_result: dict, style: str) -> dict:
    root = ET.fromstring(legacy_result["svg"])
    groups = {group.attrib["id"]: group for group in root.findall(SVG_NS + "g")}
    legacy_by_role: dict[str, list] = {}
    for part in legacy_result["manifest"]["parts"]:
        role = legacy_role(part["identity"], part["kind"], style)
        legacy_by_role.setdefault(role, []).append(legacy_material(groups[f"p-{part['group']}"]))
    rust_by_role: dict[str, list] = {}
    for panel in rust_result["panels"]:
        rust_by_role.setdefault(panel["role"], []).append(rust_material(panel))

    results = []
    for role in sorted(set(legacy_by_role) | set(rust_by_role)):
        legacy = legacy_by_role.get(role, [])
        rust = rust_by_role.get(role, [])
        comparisons = best_role_matching(legacy, rust)
        results.append(
            {
                "role": role,
                "legacy_count": len(legacy),
                "rust_count": len(rust),
                "comparisons": comparisons,
                "equivalent_within_tolerance": (
                    len(legacy) == len(rust)
                    and bool(comparisons)
                    and all(item["equivalent_within_tolerance"] for item in comparisons)
                ),
            }
        )
    return {"roles": results}


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, default=ROOT / "target/release/sparkline-box-design")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--legacy-root", type=Path, required=True, help="Checkout of the pinned legacy product")
    parser.add_argument("--legacy-python", type=Path, required=True, help="Python with the legacy dependencies installed")
    args = parser.parse_args()
    env = dict(os.environ, PYTHONPATH=str(args.legacy_root / "src/SparkLine"))
    cases = []
    for name, spec in corpus():
        payload = legacy_request(spec)
        legacy = run([str(args.legacy_python), "-m", "sparkline.box_design", "--assembly"], payload, env)
        rust = run([str(args.binary), "--legacy"], payload)
        result = metrics(legacy, rust, spec["lid_style"])
        roles = result["roles"]
        comparisons = [comparison for role in roles for comparison in role["comparisons"]]
        result.update(
            case=name,
            equivalent_role_count=sum(role["equivalent_within_tolerance"] for role in roles),
            role_count=len(roles),
            max_symmetric_difference_mm2=max(
                (item["symmetric_difference_mm2"] for item in comparisons), default=0.0
            ),
            max_boundary_hausdorff_mm=max(
                (item["boundary_hausdorff_mm"] for item in comparisons), default=0.0
            ),
            all_equivalent_within_tolerance=bool(roles)
            and all(role["equivalent_within_tolerance"] for role in roles),
        )
        cases.append(result)
    report = {
        "legacy_revision": REVISION,
        "runtime": "operator-configured legacy Python",
        "method": "material polygons: outer boundary minus cut contours; best rigid/reflected alignment per semantic role",
        "tolerances": {
            "sampling_step_mm": SAMPLE_STEP_MM,
            "dimension_mm": DIMENSION_TOLERANCE_MM,
            "symmetric_difference_mm2": AREA_TOLERANCE_MM2,
            "boundary_hausdorff_mm": BOUNDARY_TOLERANCE_MM,
        },
        "cases": cases,
    }
    output = json.dumps(report, indent=2, sort_keys=True) + "\n"
    if args.output:
        args.output.write_text(output)
    print(output, end="")


if __name__ == "__main__":
    main()
