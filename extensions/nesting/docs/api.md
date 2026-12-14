# API contract

English · [Italiano](api.it.md)

Schema version is `3`. Version 2 adds two independently verified stock facts and
intentionally rejects version-1 requests/results instead of guessing missing metrics.
Version 3 adds piece clearance (see below) and rejects version 2 for the same reason.
All geometry uses page-local f64 millimetres, x right/y down.
Rings are implicit-closure point arrays with at least three finite, simple points.
`Region.outer - Region.holes` is material. Every region carries a geometry authority:
`exact_polygon`, or a conservative analytic proxy receipt. Circle, ellipse and closed
quadratic/cubic Bézier-region receipts contain the analytic source, maximum error,
conservative flag and source digest; the service regenerates and compares their
vertices before search. The Bézier proxy is an outward collision envelope built with
adaptive De Casteljau subdivision and conservative boundary capsules; hole cores are
reduced rather than enlarged. It is reproducible and independently checked against a
denser source witness, but it is not represented as exact curve geometry. The host
must never pass display-only approximations as `exact_polygon`.

`NestRequest` owns operation/document/revision/job identity, logical piece definitions,
finite sheet definitions, policies and budgets. `Piece.quantity` expands stable IDs as
`piece_id#1..N`; sheet quantity expands similarly. Members never move independently.

`NestOutcome` contains only rigid transforms, explicit unplaced records, objective
facts and an independent verification receipt. `required_stock_area_mm2` reproduces
the retained legacy envelope metric (not the primary fixed-sheet ranking): for every used sheet, find the bounds of the
actual transformed placed material and add the edge margin once on every side, then
sum `(width + 2m) * (height + 2m)`. `allocated_sheet_area_mm2` is separately the sum
of the complete width times height of every unique used sheet instance. Obstacles do
not alter either stock fact, and unused sheets do not contribute. Neither metric is a
monetary cost, common-line saving or machining-time claim. The outcome contains a
SHA-256 of the canonical serde JSON request used by the service. It contains no cloned
document and performs no I/O or publication.

## Single result

```rust
NestService.solve(
    &request,
    &CancellationToken,
    Option<&dyn ProgressSink>,
) -> Result<NestOutcome, NestError>
```

## Multiple proposals

```rust
NestService.solve_portfolio(
    &request,
    &NestingControl,
    Option<&dyn ProgressSink>,
) -> Result<NestPortfolioOutcome, NestError>
```

The portfolio tries one to four deterministic order/rotation strategies and returns
at most three distinct independently verified proposals. `ProgressSink::verified_proposal`
streams each immutable result only after independent verification, while later
strategies continue. Ranking prefers complete, then placed count, allocated Page area, page count,
required stock area, used envelope and candidate count.
`max_search_time_ms = 0` means no wall-clock limit, not no cancellation.
`request_stop()` starts no new
trial and returns already verified proposals; `request_cancel()` returns no portfolio.

Progress is phase/count based (`prepare`, `search`, `verify`, `proposal`), never a
fabricated percentage. Cancellation and time budgets are checked during analytic
subdivision/certificate verification, before search, between pieces and inside
candidate loops. Cancel returns no outcome. The default incomplete
policy returns no transforms if any physical instance remains unplaced.

Before applying, the host must call `prepare_apply` (which includes freshness,
verification, completeness and member-resolution admission), and
publish page creation/copies and transforms in one rollback-safe transaction. It must
invalidate any processing plan after publication. The module never connects to a
machine or modifies source artwork.

## Piece clearance in schema 3

`Piece.clearance` lists optional regions that move rigidly with the piece.
A region can reserve space for an open line grouped with the piece and
extending beyond the material. Serialization omits an empty list.

- Search and independent verification use `Piece::footprint` for collisions,
  spacing, obstacles and sheet margins.
- Clearance contributes to `used_envelope_area_mm2` and `required_stock_area_mm2`.
  It contributes neither to `material_area_mm2` nor to `shared_cut_mm` and disables
  shortcuts for repeated rectangles and paired triangles.
- Clearance may overlap its own material. Every ring must be valid.
- `rigid::uncovered_clearance` returns clearance regions that no single material
  region of the same unit covers completely.
