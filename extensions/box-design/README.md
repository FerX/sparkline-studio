# Box design and folding cartons

English · [Italiano](README.it.md)

The Rust module generates panels, joints and dividers, as well as cut and fold
paths for single-sheet cartons. Supply inside dimensions and material thickness
in millimeters. The app checks the result and adds it to the document as one
undoable operation.

Run the tests from the repository root.

```sh
cargo test --locked --manifest-path extensions/box-design/Cargo.toml
```

Use the 3D view to inspect panel placement. Check the fit with a physical sample
before making a full batch.
