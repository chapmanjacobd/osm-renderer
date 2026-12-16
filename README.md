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

The CLI supports the same arguments as `scripts/render-geotiff-cogs.py` plus
pre-render geometry controls:

- `--pre-render exact|bbox` keeps the exact geometry (default) or replaces each
  line/polygon with its full axis-aligned bounding box before rasterization.
- `--buffer-m METERS` or `--buffer-pixels PIXELS` expands each feature
  footprint by a Euclidean disk before counting.
- `--max-area-m2 M2` filters out polygon features with area `>= M2`, and
  `--max-length-m M` filters out line features longer than `M`.
- `--max-area` and `--max-length` are visible aliases for the unit-suffixed
  options.

`--pipeline in-memory` is the original all-nodes-in-memory path (default).
`--pipeline streaming` skips the node index by reading a PBF prepared with
`osmium add-locations-to-ways`; see [docs/planet-rendering.md](../../docs/planet-rendering.md).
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
