# Source map

English · [Italiano](README.it.md)

[Run the app](../README.md) · [Contribute](../CONTRIBUTING.md) · [Build packages](../packaging/README.md)

| Area | Start here |
| --- | --- |
| CAD construction and joinery | [Geometry](../src/cad.rs), [commands](../src/commands/cad.rs) and [interface](../src/app/cad_tools.rs) |
| App and windows | [src/app](../src/app) |
| Document and undoable commands | [Model](../src/document) and [commands](../src/commands) |
| Engine | [engine](../engine) |
| Design and layout | [Boxes](../extensions/box-design/README.md) and [nesting](../extensions/nesting/README.md) |
| Optional assistant | [src/assistant](../src/assistant) |
| Worker processes | [PDF](../pdf-runtime/README.md) and [Python](../scripting-runtime/README.md) |
| Import compatibility | [Samples](audits/lightburn-766.md) and [fixtures](../fixtures/lbrn/README.md) |
| Regression tests | [Compatibility](../tests/fixtures/README.md), [SVG centers](../fixtures/svg_centers/README.md) and [clipping](../fixtures/symbol-clipping/PROVENANCE.md) |
| Updates | [src/updates](../src/updates) |

Computations use immutable inputs. The app checks results against the current
document and applies related changes in one undoable operation. Source coordinates
use double-precision millimeters. The renderer uses its own approximations for display.

## Reading the larger modules

- [Runtime](../src/machine/runtime.rs) owns session state. Its [tests](../src/machine/runtime/tests.rs) use simulated transports.
- [Machine UI](../src/app/machine_ui.rs) presents that state. Its [test modules](../src/app/machine_ui) cover positioning, display and daily use.
- [Document](../src/document/mod.rs) owns document data and history. See [persistence tests](../src/document/tests.rs) and [palette identity](../src/document/palette_identity_tests.rs).

## Engine provenance

[core-origin.json](../evidence/core-origin.json) records the source snapshot before this repository opened. The source commit identifies an earlier development tree and cannot be resolved in this repository. It is a maintainer record. To check the four files here, remove the historical `core/` prefix and compare SHA-256 digests. The [release report](releases/770.md) includes the command.
