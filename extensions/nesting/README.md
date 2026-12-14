# SparkLine nesting service

This directory is an isolated Rust workspace for finite-sheet irregular nesting.
It does not mutate a SparkLine document. The host captures immutable page-local
millimetre geometry, calls the library or JSON CLI, checks freshness, and publishes
the returned rigid transforms in one host-owned transaction.

## Delivered scope

- versioned serde request/result DTOs with stable document, job, piece, member,
  group, sheet and expanded-instance identities;
- quantities, rigid compound pieces, finite sheets and obstacles;
- f64 millimetres, x right/y down, per-piece rotations, spacing and edge margin;
- reserved holes and opt-in placement in holes;
- deterministic bounded bottom-left/vertex-contact search across multiple sheets;
- up to three independently verified, distinct and ranked strategy proposals;
- fixed-sheet material ranking by allocated Page area then page count, with independently
  verified required-stock rectangles (including margins) as a compactness tie-break and
  no false monetary-cost or machining-time claim;
- separate Stop-keeps-best and Cancel-discards controls, plus wall-clock budgets;
- certified conservative circle/ellipse and explicitly closed quadratic/cubic Bézier
  region proxies, including concavity and holes, with source digest and error bound;
- all-or-nothing or partial-result policy;
- cooperative cancellation/Stop and phase/count/proposal progress events;
- independent f64 verification with `geo` boolean operations and distance;
- request fingerprinting and a freshness helper;
- pure JSON `solve`, `portfolio` and `verify` CLI commands.

The search is **not** bounding-box packing. Bounds only reject impossible pairs and
generate candidate contacts. Every accepted candidate is checked against polygon
material (including holes when enabled), then checked again by a different geometry
implementation before it is returned.

## Build and test

```sh
cd extensions/nesting
CARGO_BUILD_JOBS=1 CARGO_TARGET_DIR="$PWD/target" cargo test --workspace
CARGO_BUILD_JOBS=1 CARGO_TARGET_DIR="$PWD/target" cargo clippy --workspace --all-targets -- -D warnings
CARGO_BUILD_JOBS=1 CARGO_TARGET_DIR="$PWD/target" cargo build --release --bin sparkline-nesting
./target/release/sparkline-nesting solve fixtures/concave-group-holes.json
```

The CLI reads stdin when no path is supplied. Progress is NDJSON on stderr; the
atomic result is JSON on stdout. `verify` accepts `{ "request": ..., "outcome": ... }`.

## Limiti

Il risultato è una disposizione valida entro i limiti di ricerca, senza
garanzia di ottimalità globale. I contorni aperti non costituiscono materiale
per le collisioni. Per le curve servono inviluppi conservativi certificati.
Vedi il [protocollo](docs/api.md) e le [dipendenze](THIRD_PARTY.md).
