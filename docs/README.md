# Source map

English · [Italiano](README.it.md)

[Run the app](../README.md) · [Contribute](../CONTRIBUTING.md) · [Build packages](../packaging/README.md)

| Area | Start here |
| --- | --- |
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
