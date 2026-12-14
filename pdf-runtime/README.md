# SparkLine PDF worker

English · [Italiano](README.it.md)

The PDF worker uses Rust 1.96.0. Build and test it separately from the main
workspace. Package it with the app for PDF support.

```sh
cargo +1.96.0 build --locked --manifest-path pdf-runtime/Cargo.toml
cargo +1.96.0 test --locked --manifest-path pdf-runtime/Cargo.toml
python3 scripts/check_pdf_vendor.py
```

## Protocol 2

Send one JSON object such as `{"version":2,"pdf_base64":"..."}` on stdin and
close the stream. The worker emits newline-delimited JSON. Optional `progress`
messages precede one `report` or `error`. Each message carries `"version":2`.
See [protocol.rs](src/protocol.rs) for message types and limits.

The report includes the original SHA-256 digest and ordered pages. Each page
records double-precision vector geometry in millimeters, RGBA bitmaps with
pixel-to-millimeter transforms, outlined glyph counts and compatibility issues.
A failed page supplies no partial objects for import. The host revalidates the
report and document.

## Supported content

Lines, cubic curves, nonzero and even-odd fills, uniformly scaled solid
butt/miter strokes, RGB and grayscale images, compatible alpha stencils,
embedded glyphs, nested Forms and provably redundant convex clips are supported.
Active clipping, gradients, patterns, vector transparency, ICC or CMYK colors,
missing or Type 3 fonts, annotations and unsupported optional layers produce
explicit per-page errors. Colors use RGB8. The importer avoids system font
substitution and whole-page rasterization.

Each page records primitive ranges and parents for Forms and marked content.
Every invocation of a reused Form gets its own identity. The host validates
the hierarchy and creates page containers and subgroups without repeating
transforms.

## Process and dependencies

The [host](../src/pdf_io/process.rs) closes stdin, tracks progress, deadlines
and cancellation, terminates and reaps the worker, and rejects stale results.
File, instruction, element, resource and pixel limits do not bound total resident memory.

The two vendored packages retain their original licenses and manifests.
[Patch provenance](vendor/patch-provenance.json) records the changes.
Worker identity is `SparkLine PDF worker protocol2 Hayro0.9.0 source-preserve3`.
