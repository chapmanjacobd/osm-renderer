# osm-renderer

Native Rust renderer for OSM count COGs used by `geotiff_server`/Terracotta.
It parses OSM extracts directly instead of running `osmium` plus hundreds of
`ogr2ogr`/`gdal_rasterize` passes over a GeoPackage.

```sh
cargo build --release --manifest-path apps/osm-renderer/Cargo.toml
apps/osm-renderer/target/release/osm-renderer \
  --bbox -88.006,41.643,-87.398,42.093 \
  --resolution 10 --jobs 4 \
  Chicago.osm.pbf out/
```

The CLI supports the same arguments as `scripts/render-geotiff-cogs.py`.
`--pipeline in-memory` is the original all-nodes-in-memory path (default).
`--pipeline streaming` skips the node index by reading a PBF prepared with
`osmium add-locations-to-ways`; see [docs/planet-rendering.md](../../docs/planet-rendering.md).

`--tile-size <PIXELS>` with `--pipeline streaming` enables the single-pass
tiled renderer. The PBF is read once; matched features route deduplicated
pixel marks into per-tile spools (one-cell halo by default via
`--halo-cells 1`), then tiles are rendered in parallel to
`OUTPUT_DIR/<tile_id>/<layer>.tif` and can be cropped/mosaicked downstream.
`--relations-cache <PATH>` reuses cached relation metadata; the companion
`osm-relations` binary builds it with:
`osm-relations planet.osm.pbf relations.bin [--layers ...] [--reuse]`.

`--density` renders unscaled Gaussian-smoothed kernel density instead of raw
counts. The bandwidth defaults to the output resolution and can be overridden
with `--density-sigma-m <METRES>`. Default density output is rounded to `Byte`
counts in restaurant units clamped at 255; `--density-float` writes fractional
`Float32` values instead, preserving the total smoothed count mass.

`--score` renders an unnormalized decaying proximity score instead: each
nonzero cell contributes `count * exp(-d² / (2σ²))` to every cell within the
kernel cutoff, including other known cells. This is a score field rather than a
count field, so nearby cells can boost each other. `--score-sigma-m` sets the
bandwidth and `--score-float` selects `Float32` output. Use
`--score-connectivity 4|8|24` replaces the Gaussian score with a weighted
connected-neighborhood score over a 4-connected plus (5 cells), 8-connected
3x3 block (9 cells), or 24-connected 5x5 block (25 cells). The cell itself has
weight 1 and every neighbor has weight 0.5, rounded half-up to Byte. Density and
score modes both keep `NoData=0` and average non-empty pixels in overviews;
raw count output remains the default.
Feature geometries are spooled by matching layer while the extract is read
once, then layers are rasterized in parallel into sparse 512 px blocks.
Overview pages use clipped SUM sampling and are written directly as a tiled
BigTIFF; `gdal_translate -of COG` packages the final sparse COG. No full
global NumPy array is allocated.

The layer catalog (`layers.json`) is generated from `scripts/osm_layers.py`:

```sh
python3 scripts/export_osm_layers.py apps/osm-renderer/layers.json
```

Run the Rust and Python renderer tests with:

```sh
cargo test --manifest-path apps/osm-renderer/Cargo.toml
python3 -m pytest -q scripts/tests/test_render_geotiff_cogs.py
```
