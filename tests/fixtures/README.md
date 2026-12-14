# Compatibility fixtures

English · [Italiano](README.it.md)

## Schema 4 persistence

The schema 4 planner generated `schema4-processing-output.json` on October 25,
2026, before the processing stage migration. The synthetic drawings cover lines,
mixed raster and vector work, fills with holes, fill plus line and independent
shapes. Results include SHA-256 hashes of compact movements and G-code,
movement counts and bounds.

The newer reader and planner must reproduce the processing bytes. The plan ID
may change because it includes stage provenance. Regeneration requires the
original planner and a compatibility comparison.

- Original planner SHA-256 `d1ef085a7d6ac8718369659278604d8b677e804d01c57c0c935c304869f96756`
- Fixture SHA-256 `3711b648ac2d35c9106c141b7aaece4ed644af91fdf8302bd8588d687c1e0f75`

## Firmware transcripts

GRBL, grblHAL and FluidNC replays use the protocol references and simulators
identified in the files. Both Falcon nonfinite-offset samples are synthetic.
The [connection replay](firmware/falcon-nonfinite-origin-replay.json) includes
six queries, `CR CR LF` endings, a finite nonzero Y and a partial second
response. The [offset sample](firmware/falcon-nonfinite-offsets.txt) leaves
the timing of the `ok` acknowledgment to the test.
