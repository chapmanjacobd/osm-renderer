# osm-renderer

Native Rust renderer that turns OpenStreetMap extracts into high-detail Web
Mercator GeoTIFF COGs. It parses PBF/OSM input directly, classifies features
against a curated layer catalog, and rasterizes them into tiled COGs with
internal overviews for map tile servers such as Terracotta.

The repository also carries the Python layer catalog, the original Python
reference renderer, and the planet-scale tiling pipeline managed by
`scripts/planet-geotiff.py`.

- [Live map demo](https://unli.xyz/maps/)
- [crates.io package](https://crates.io/crates/osm-renderer)

## Screenshots

The production map at [unli.xyz/maps](https://unli.xyz/maps/) serves the 200 m
weighted Byte 8-connected score dataset rendered with this tool. The Dining
preset highlights overlapping restaurant layers over the Chicago area:

![UNLI Maps dining preset over Chicago](docs/screenshots/unli-maps-dining.png)

A custom compute layer can use Restaurants as its output with Libraries &
Bookshops included as a validity mask:

![UNLI Maps restaurants masked by libraries over Chicago](docs/screenshots/unli-maps-food-libraries.png)

Zooming out shows the global dataset across continents:

![UNLI Maps global view](docs/screenshots/unli-maps-world.png)
## Requirements

- Rust 1.85 or newer (edition 2024)
- GDAL's `gdal_translate` on `PATH` for final COG packaging
- `osmium` for streaming/tiled input preparation
- Python 3 with `numpy`, `tifffile`, and GDAL bindings (`osgeo`) for the
  Python renderer and planet pipeline

## Build

```sh
cargo build --release
```

The binaries are `target/release/osm-renderer` and
`target/release/osm-relations`.

## Quick start

Render all layers for a Chicago extract at 10 m resolution:

```sh
cargo build --release
target/release/osm-renderer \
  --bbox -88.006,41.643,-87.398,42.093 \
  --resolution 10 --jobs 4 \
  Chicago.osm.pbf out/
```

Output files are written as `OUTPUT_DIR/<layer>.tif` (`osm_restaurants.tif`,
`osm_schools.tif`, and so on). Empty layers are skipped with a warning.

Render a single layer, or the 200 m weighted Byte 8-connected score used for
the global display dataset:

```sh
# Raw counts at 200 m
target/release/osm-renderer \
  --bbox -88.006,41.643,-87.398,42.093 \
  --resolution 200 --jobs 4 \
  Chicago.osm.pbf out-raw/

# Weighted 8-connected Byte score at 200 m
target/release/osm-renderer \
  --bbox -88.006,41.643,-87.398,42.093 \
  --resolution 200 \
  --score --score-connectivity 8 \
  --jobs 4 \
  Chicago.osm.pbf out-score/

# A single layer
target/release/osm-renderer \
  --bbox -88.006,41.643,-87.398,42.093 \
  --resolution 200 --layers osm_restaurants \
  Chicago.osm.pbf out-single/
```

`osm-renderer --help` lists all options. Raw counts are the default; `NoData`
is `0`, counts are capped at `255`, and overviews use clipped SUM sampling.
`--density` applies normalized Gaussian KDE smoothing
(`--density-sigma-m`, default: output resolution) and `--score` applies an
unnormalized decaying proximity score (`--score-sigma-m`, default: output
resolution). `--density-float` and `--score-float` keep fractional `Float32`
values instead of rounding to `Byte`. `--score-connectivity 4|8|24` replaces
the Gaussian score with a weighted connected-neighborhood sum over a 4-, 8-,
or 24-connected neighborhood; the center cell has weight 1 and neighbors 0.5.
Density and score modes use `NoData=0` and average non-empty pixels in
overviews.

## Streaming and planet-scale rendering

The default `--pipeline in-memory` keeps all node coordinates in memory and is
intended for regional extracts. For large inputs, prepare a `LocationsOnWays`
PBF with `osmium add-locations-to-ways` and use `--pipeline streaming` to
skip the node index:

```sh
osmium add-locations-to-ways -i sparse_mmap_array,/tmp/index.dat \
  -O -o Chicago-located.osm.pbf Chicago.osm.pbf

target/release/osm-renderer \
  --pipeline streaming \
  --bbox -88.006,41.643,-87.398,42.093 \
  --resolution 200 --jobs 4 \
  Chicago-located.osm.pbf out/
```

Adding `--tile-size <PIXELS>` enables the single-pass tiled renderer. The PBF
is read once, matched features route deduplicated pixel marks into per-tile
spools (one-cell halo by default via `--halo-cells 1`), and tiles are rendered
in parallel to `OUTPUT_DIR/<tile_id>/<layer>.tif` for downstream crop and
mosaic. `--relations-cache <PATH>` reuses cached relation metadata; build it
with the companion binary:

```sh
osm-relations planet.osm.pbf relations.bin [--layers ...] [--reuse]
```

See [docs/planet-rendering.md](docs/planet-rendering.md) for measured
baselines, memory guidance, and the full workflow.

`scripts/planet-geotiff.py` automates download, `LocationsOnWays` preparation,
tile planning, halo rendering, cropping, and mosaicking:

```sh
# Full workflow: download planet-latest.osm.pbf, add LocationsOnWays,
# plan tiles, render 200 m weighted Byte 8-connected score, and mosaic.
scripts/planet-geotiff.py all \
  --work-dir /var/tmp/planet-geotiff \
  --resolution 200 \
  --tile-size 8192 \
  --mode score \
  --jobs 4 \
  --mosaic-jobs 1

# Individual resumable stages
scripts/planet-geotiff.py download --work-dir /var/tmp/planet-geotiff
scripts/planet-geotiff.py prepare --work-dir /var/tmp/planet-geotiff
scripts/planet-geotiff.py plan --work-dir /var/tmp/planet-geotiff
scripts/planet-geotiff.py render --work-dir /var/tmp/planet-geotiff
scripts/planet-geotiff.py mosaic --work-dir /var/tmp/planet-geotiff
```

Use `--bbox` for a regional test extent and `--skip-build --renderer PATH`
to reuse an existing binary. Put `--work-dir` on scratch storage with room for
the temporary osmium index, located PBF, tile mark spools, and outputs.

## Python reference renderer

`scripts/render-geotiff-cogs.py` is the original implementation using
`osmium`, `ogr2ogr`, `gdal_rasterize`, and `gdal_translate`. It accepts the
same core arguments as the Rust renderer:

```sh
python3 scripts/render-geotiff-cogs.py \
  --bbox -88.006,41.643,-87.398,42.093 \
  --resolution 10 --jobs 4 \
  /tmp/Chicago.osm.pbf /tmp/geotiff-chicago
```

## Layer catalog

The curated 224-layer catalog lives in `scripts/osm_layers.py`. The Rust
renderer embeds `layers.json`, which is generated from that source:

```sh
python3 scripts/export_osm_layers.py layers.json
```

Layers intentionally overlap: a mall can contain shops, parking, food, and a
fountain on the same pixel, and building polygons inside landuse areas add
specificity to the heatmap. Ambiguous Buildings and Ambiguous Shops are
fallbacks that exclude features covered by more specific place layers.

## Tests

```sh
cargo test
python3 -m pytest -q \
  scripts/tests/test_osm_layer_export.py \
  scripts/tests/test_osm_layer_predicates.py \
  scripts/tests/test_render_geotiff_cogs.py \
  scripts/tests/test_planet_geotiff.py
```

The Python renderer test requires GDAL's `osm` and `COG` drivers.

## Data attribution

OpenStreetMap data is © OpenStreetMap contributors and available under the
[Open Database License](https://www.openstreetmap.org/copyright). Generated
rasters are not committed to this repository.

## License

BSD 2-Clause. See [LICENSE](LICENSE).
