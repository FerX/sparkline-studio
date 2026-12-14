"""Create and verify a synthetic migration corpus in the source CAD runtime."""

import hashlib
from pathlib import Path
import runpy


def generate(directory):
    import FreeCAD as App
    import Part

    directory = Path(directory)
    directory.mkdir(parents=True, exist_ok=True)
    script = Path(__file__).resolve().parents[2] / "scripts/export_fcstd_geometry.py"
    export = runpy.run_path(str(script))["export_planar_svg"]
    original = directory / "Planar geometry.FCStd"
    output = directory / "planar.svg"
    if original.exists() or output.exists():
        raise FileExistsError("Use a fresh corpus directory")

    V = App.Vector

    def wire(coords):
        points = [V(x, y, 0) for x, y in coords]
        return Part.makePolygon(points + points[:1])

    def feature(name, shape, parent):
        obj = document.addObject("Part::Feature", name)
        parent.addObject(obj)
        obj.Shape = shape
        return obj

    document = App.newDocument("SyntheticPlanarTransfer")
    try:
        document.CreatedBy = "SparkLine synthetic fixture"
        frame = document.addObject("App::Part", "Frame")
        frame.Placement = App.Placement(V(100000.5, -75000.25, 0), App.Rotation())
        plate = Part.Face(wire([(-35, 12), (7, 12), (7, 40), (-35, 40)]))
        plate = plate.cut(Part.Face(wire([(-27, 17), (-27, 25), (-14, 25), (-14, 17)])))
        plate = plate.cut(Part.Face(Part.Wire([Part.makeCircle(3, V(-3, 31, 0))])))
        feature("Plate", plate.Faces[0], frame)
        cubic = Part.BezierCurve()
        cubic.setPoles([V(0, 53, 0), V(15, 53, 0), V(12, 63, 0), V(22, 63, 0)])
        feature("OpenCurve", cubic.toShape(), frame)
        feature("Circle", Part.makeCircle(8, V(24, 35, 0)), frame)
        feature("OpenArc", Part.Arc(V(33, 19, 0), V(38, 24, 0), V(43, 19, 0)).toShape(), frame)
        spline = Part.BSplineCurve()
        spline.buildFromPolesMultsKnots(
            [V(x, y, 0) for x, y in [(46, 6), (50, 7), (54, 11), (62, 3), (67, 9)]],
            [4, 1, 4], [0.0, 0.45, 1.0], False, 3,
        )
        feature("Spline", spline.toShape(0.1, 0.9), frame)

        container = document.addObject("App::Part", "Rotated")
        frame.addObject(container)
        container.Placement = App.Placement(V(54.25, 37.5, 0), App.Rotation(V(0, 0, 1), 31))
        ellipse = Part.Ellipse(V(9, 0, 0), V(0, 4, 0), V(0, 0, 0)).toShape()
        arc = Part.Arc(V(0, -11, 0), V(3, -7, 0), V(6, -11, 0)).toShape()
        reverse_wire = Part.Wire([arc, Part.makeLine(V(6, -11, 0), V(8, -12, 0))])
        reverse_wire.reverse()
        trimmed = Part.BezierCurve()
        trimmed.setPoles([V(4, 8, 0), V(6, 13, 0), V(10, 12, 0), V(17, 9, 0)])
        trimmed_edge = trimmed.toShape(0.2, 0.8)
        trimmed_edge.reverse()
        positioned = feature("Positioned", Part.makeCompound(
            [ellipse, reverse_wire, trimmed_edge]
        ), container)
        positioned.Placement = App.Placement(V(6.25, 2.5, 0), App.Rotation())

        feature("Tilted", Part.makeLine(V(0, 0, 0), V(10, 10, 3)), frame)
        feature("Solid", Part.makeBox(10, 10, 3), frame)
        quartic = Part.BezierCurve()
        quartic.setPoles([V(x, y, 0) for x, y in [(0, 0), (2, 9), (4, -5), (8, 3), (10, 0)]])
        feature("Quartic", quartic.toShape(), frame)
        rational = Part.BezierCurve()
        rational.setPoles([V(0, 0, 0), V(5, 8, 0), V(10, 0, 0)])
        rational.setPole(2, V(5, 8, 0), 0.7)
        feature("Rational", rational.toShape(), frame)
        document.recompute()
        document.saveAs(str(original))
    finally:
        App.closeDocument(document.Name)

    evidence = hashlib.sha256(original.read_bytes()).hexdigest()
    saved_at = original.stat().st_mtime_ns
    document = App.openDocument(str(original))
    try:
        names = ("Plate", "OpenCurve", "Circle", "OpenArc", "Positioned", "Spline")
        assert export(document, names, output) == 8
        payload = output.read_bytes()
        for name, reason in (
            ("Tilted", "XY plane"),
            ("Solid", "solids and shells"),
            ("Quartic", "degree 3"),
            ("Rational", "non-rational"),
        ):
            rejected = directory / f"rejected-{name}.svg"
            try:
                export(document, ("Plate", name), rejected)
            except ValueError as error:
                assert name in str(error) and reason in str(error), error
            else:
                raise AssertionError(f"{name} unexpectedly exported")
            assert not rejected.exists()
        try:
            export(document, ("Plate",), output)
        except FileExistsError:
            pass
        else:
            raise AssertionError("Existing SVG was overwritten")
        assert output.read_bytes() == payload
        assert not list(directory.glob(".geometry-*"))
    finally:
        App.closeDocument(document.Name)
    assert hashlib.sha256(original.read_bytes()).hexdigest() == evidence
    assert original.stat().st_mtime_ns == saved_at
    print("SPARKLINE_FCSTD_CORPUS", len(payload), evidence)
