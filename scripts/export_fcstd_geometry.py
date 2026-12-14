"""Write selected planar contours from a saved CAD document for SVG import."""

import math
import os
from pathlib import Path
from tempfile import NamedTemporaryFile
from xml.etree import ElementTree


GEOMETRY_TOLERANCE_MM = 1e-7
SVG_PATH_LIMIT = 1_000
SVG_BYTE_LIMIT = 4 * 1024 * 1024


def _number(value):
    if not math.isfinite(value):
        raise ValueError("Geometry contains a non-finite coordinate")
    return str(float(value))


def _global_shape(document, name):
    obj = document.getObject(name)
    if obj is None or not obj.isDerivedFrom("Part::Feature"):
        raise ValueError(f"{name}: select a saved object with Part geometry")
    if "Invalid" in obj.State or "Touched" in obj.State:
        raise ValueError(f"{name}: recompute and save the source before transferring")
    shape = obj.Shape.copy()
    if shape.isNull() or not shape.isValid():
        raise ValueError(f"{name}: the source shape is empty or invalid")
    parent = obj.getGlobalPlacement().multiply(obj.Placement.inverse())
    shape.Placement = parent.multiply(shape.Placement)
    if shape.Solids or shape.Shells:
        raise ValueError(f"{name}: solids and shells require separate planar contours")
    bounds = shape.BoundBox
    if not bounds.isValid() or not all(
        math.isfinite(value) for value in
        (bounds.XMin, bounds.XMax, bounds.YMin, bounds.YMax, bounds.ZMin, bounds.ZMax)
    ):
        raise ValueError(f"{name}: invalid shape bounds")
    if max(abs(bounds.ZMin), abs(bounds.ZMax)) > GEOMETRY_TOLERANCE_MM:
        raise ValueError(f"{name}: the shape must lie in the XY plane at Z=0")
    return shape


def _wire(wire):
    edges = wire.OrderedEdges
    if not edges or len(edges) != len(wire.Edges):
        raise ValueError("The wire does not have one complete ordered boundary")
    return edges, wire.isClosed()


def _paths(shape, part):
    if shape.ShapeType == "Face":
        if not isinstance(shape.Surface, part.Plane):
            raise ValueError("Only planar face surfaces are supported")
        contours = [_wire(wire) for wire in shape.Wires]
        if not contours or not all(closed for _, closed in contours):
            raise ValueError("A planar face must have closed boundary wires")
        yield contours, True
    elif shape.ShapeType == "Wire":
        yield [_wire(shape)], False
    elif shape.ShapeType == "Edge":
        yield [([shape], shape.isClosed())], False
    elif shape.ShapeType == "Compound":
        children = shape.childShapes()
        if not children:
            raise ValueError("The compound has no transferable members")
        for child in children:
            yield from _paths(child, part)
    else:
        raise ValueError(f"Unsupported shape type: {shape.ShapeType}")


def _parameters(edge):
    if edge.Orientation == "Forward":
        return edge.FirstParameter, edge.LastParameter
    if edge.Orientation == "Reversed":
        return edge.LastParameter, edge.FirstParameter
    raise ValueError(f"Unsupported edge orientation: {edge.Orientation}")


def _require_join(left, right):
    if (left - right).Length > GEOMETRY_TOLERANCE_MM:
        raise ValueError("Curve endpoints do not join in the source boundary")


def _conic_commands(edge, curve, start, end, point, part):
    if abs(abs(curve.Axis.z) - 1.0) > 1e-12 or abs(curve.Center.z) > GEOMETRY_TOLERANCE_MM:
        raise ValueError("The conic axis is not perpendicular to the XY plane")
    if isinstance(curve, part.Circle):
        major, minor, rotation = curve.Radius, curve.Radius, 0.0
    else:
        major, minor = curve.MajorRadius, curve.MinorRadius
        rotation = math.degrees(math.atan2(-curve.XAxis.y, curve.XAxis.x))
    if min(major, minor) <= 0:
        raise ValueError("The conic has an invalid radius")
    delta = end - start
    if not 0 < abs(delta) <= math.tau + 1e-12:
        raise ValueError("The conic has an invalid parameter span")
    count = math.ceil(abs(delta) / (math.pi / 2))
    sweep = int(delta * curve.Axis.z < 0)
    prefix = f"A {_number(major)} {_number(minor)} {_number(rotation)} 0 {sweep}"
    for index in range(1, count + 1):
        parameter = end if index == count else start + delta * index / count
        yield f"{prefix} {point(edge.valueAt(parameter))}"


def _polynomial_commands(edge, curve, start, end, point, part):
    if curve.isRational() or not 1 <= curve.Degree <= 3:
        raise ValueError("Only non-rational polynomial curves up to degree 3 are supported")
    trimmed = curve.copy()
    # Clip the curve before decomposition so its endpoints stay on the saved edge.
    trimmed.segment(min(start, end), max(start, end))
    segments = [trimmed] if isinstance(trimmed, part.BezierCurve) else trimmed.toBezier()
    if not segments:
        raise ValueError("The spline has no Bézier segments")
    backwards = start > end
    previous = edge.valueAt(start)
    for segment in reversed(segments) if backwards else segments:
        poles = segment.getPoles()
        if backwards:
            poles = list(reversed(poles))
        command = {2: "L", 3: "Q", 4: "C"}.get(len(poles))
        if command is None:
            raise ValueError("The curve contains an unsupported Bézier segment")
        _require_join(previous, poles[0])
        yield f"{command} " + " ".join(point(pole) for pole in poles[1:])
        previous = poles[-1]
    _require_join(previous, edge.valueAt(end))


def _edge_commands(edge, start, end, point, part):
    curve = edge.Curve
    if isinstance(curve, (part.Line, part.LineSegment)):
        yield f"L {point(edge.valueAt(end))}"
    elif isinstance(curve, (part.Circle, part.Ellipse)):
        yield from _conic_commands(edge, curve, start, end, point, part)
    elif isinstance(curve, (part.BezierCurve, part.BSplineCurve)):
        yield from _polynomial_commands(edge, curve, start, end, point, part)
    else:
        raise ValueError(f"Unsupported curve: {type(curve).__name__}")


def _path_data(contours, point, part):
    commands = []
    for edges, closed in contours:
        start, _ = _parameters(edges[0])
        first = previous = edges[0].valueAt(start)
        commands.append(f"M {point(first)}")
        for edge in edges:
            start, end = _parameters(edge)
            _require_join(previous, edge.valueAt(start))
            commands.extend(_edge_commands(edge, start, end, point, part))
            previous = edge.valueAt(end)
        if closed:
            _require_join(previous, first)
            commands.append("Z")
    return " ".join(commands)


def _publish_new(destination, payload):
    scratch = None
    try:
        with NamedTemporaryFile(dir=destination.parent, prefix=".geometry-", delete=False) as file:
            scratch = Path(file.name)
            file.write(payload)
            file.flush()
            os.fsync(file.fileno())
        # Publish a complete file and let the filesystem reject an existing destination.
        os.link(scratch, destination)
    finally:
        if scratch is not None:
            scratch.unlink()


def export_planar_svg(document, object_names, destination):
    """Transfer geometry only. Call in the CAD Python runtime with explicit object names."""
    import Part

    original = Path(document.FileName)
    if original.suffix.lower() != ".fcstd" or not original.is_file():
        raise ValueError("Save the original .FCStd document before transferring")
    destination = Path(destination)
    if destination.suffix.lower() != ".svg":
        raise ValueError("Choose a new .svg file for the transfer")
    names = tuple(object_names)
    if not names or len(set(names)) != len(names):
        raise ValueError("Select one or more distinct source objects")
    shapes = [(name, _global_shape(document, name)) for name in names]
    bounds = [shape.BoundBox for _, shape in shapes]
    left, top = min(box.XMin for box in bounds), max(box.YMax for box in bounds)
    width = _number(max(box.XMax for box in bounds) - left or 1.0)
    height = _number(top - min(box.YMin for box in bounds) or 1.0)

    def point(vector):
        if not math.isfinite(vector.z) or abs(vector.z) > GEOMETRY_TOLERANCE_MM:
            raise ValueError("A curve point lies outside the XY plane at Z=0")
        return f"{_number(vector.x - left)} {_number(top - vector.y)}"

    root = ElementTree.Element("svg", {
        "xmlns": "http://www.w3.org/2000/svg",
        "width": f"{width}mm",
        "height": f"{height}mm",
        "viewBox": f"0 0 {width} {height}",
    })
    count = 0
    for name, shape in shapes:
        group = ElementTree.SubElement(root, "g", id=f"source-{name}")
        start_count = count
        try:
            for contours, filled in _paths(shape, Part):
                count += 1
                if count > SVG_PATH_LIMIT:
                    raise ValueError("The SVG import limit is 1,000 paths")
                style = {"fill": "#000000", "fill-rule": "evenodd"} if filled else {
                    "fill": "none", "stroke": "#000000", "stroke-width": "0.1",
                }
                ElementTree.SubElement(group, "path", {
                    "id": f"{name}-{count}",
                    "d": _path_data(contours, point, Part),
                    **style,
                })
            if count == start_count:
                raise ValueError("The selected object has no transferable contours")
        except ValueError as error:
            raise ValueError(f"{name}: {error}") from error

    payload = ElementTree.tostring(root, encoding="utf-8", xml_declaration=True)
    if len(payload) > SVG_BYTE_LIMIT:
        raise ValueError("The SVG import limit is 4 MiB")
    _publish_new(destination, payload)
    return count
