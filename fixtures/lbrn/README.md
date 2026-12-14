# Import fixtures for `.lbrn` and `.lbrn2`

English · [Italiano](README.it.md)

These synthetic XML files contain original SparkLine test drawings and data
under the project license.

- `compact.lbrn2` includes an asymmetric nested affine group, shared geometry
  defined after first use, an open cubic and separate image and vector settings
  for the same color.
- `legacy.lbrn` uses explicit V/P records for a closed compound path with a hole.
- `smooth.lbrn2` has two cubic curves meeting smoothly at (10, 5), with bounds
  of 20 × 5 mm. The sample dates from December 12, 2026.
- `interface.lbrn2` includes a 30 × 10 mm rectangle, a 20 × 10 mm ellipse, an open
  cubic and a 2 × 2 red and blue PNG spanning 20 × 20 mm. Source bounds are
  x = 5…90 and y = 15…60 mm. Expect an 85 × 45 mm page with x′ = x − 5 and y′ = 60 − y.
- `composition.lbrn2` uses a 92 × 52 mm page with a rounded rectangle of radius
  9 mm, a circle on the left and an L-shaped contour on the right, grouped on one layer.
- [recovery.lbrn2](recovery.lbrn2) adds the path from `smooth.lbrn2` and a rotated
  3 × 2 PNG with two pixels at alpha 128. Recovery should preserve all five
  objects without processing operations.

See the [reader tests](../../src/lbrn_import/tests.rs) and
[external sample sources](../../docs/audits/lightburn-766.md).

| Fixture | SHA-256 |
| --- | --- |
| `smooth.lbrn2` | `a32f9f48279fce4264aae2381104b47e9c4e0525c2c20a36ba71770188b14ffc` |
| `compact.lbrn2` | `dc1590553be74979025eb20327acc1e9f18ba8a61a9a4e16464ba2b14c95c810` |
| `interface.lbrn2` | `6b4031a4ed826884f0b6082b4c1dcb921b392982bf453806e25ccf32f35e1b0b` |
| `legacy.lbrn` | `35b66838b5409080865705416d0511882695ffa165127ec5d7fa4c9c72860e82` |
| `composition.lbrn2` | `f2f1bce361dd3ec8c3233b88e0769eda2325b3bc11cc837731ff875209ff39ae` |
| `recovery.lbrn2` | `aeaa27dafcc87069b5f5930b13d972d59fa7aa2f918a6d52997e3a82ff581b86` |
