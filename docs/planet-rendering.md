# Planet-scale OSM rendering

The Rust renderer keeps the original single-extract, all-nodes-in-memory
pipeline available behind `--pipeline in-memory` (the default). Use
`--pipeline streaming` for a PBF prepared with `LocationsOnWays`, which skips
the node index entirely.

## Measured baselines

| Workload | Nodes | Output | Time | Peak RSS |
| --- | ---: | ---: | ---: | ---: |
| Chicago 10 m (`in-memory`) | ~8M | 31 MB | ~49 s | ~640 MB |
| Chicago 10 m (`streaming`) | ~8M | 32 MB | ~48 s | ~195 MB |
| Illinois 100 m (`in-memory`) | 49.5M | 25.7 MB | 2 min 03 s | 2.5 GB |
| Illinois 100 m (`streaming`, projected) | 49.5M | ~25.6 MB | — | ~0.2 GB est. |

Preparing `LocationsOnWays` for Chicago:

```sh
osmium add-locations-to-ways -i sparse_mmap_array,/tmp/index.dat \
  -O -o Chicago-located.osm.pbf Chicago.osm.pbf
# 2.2 s, ~390 MB RSS; 104 MB input -> 110 MB output
```

Do not use `dense_*` index types for extracts with sparse global node IDs:
on Chicago it attempted an index based on the ~14 billion max node ID and was
OOM-killed. `sparse_mmap_array` or `sparse_file_array` scales with node count.

## Why the in-memory path does not scale to the planet

- The 96.3 GB planet PBF has roughly 200–275× the input size of Illinois, with
  billions of nodes; the per-node hash map alone cannot fit in RAM.
- Illinois produced ~1.6 GB of temporary spool I/O for 351 MB of PBF. Linear
  extrapolation is ~400–500 GB of temporary workspace for the planet, before
  the prepared `LocationsOnWays` file and final COGs.
- A single global 100 m layer is 40,075² pixels (1.6 billion); sparse block
  maps and raw 512 px tiles for dense layers must be bounded by spatial
  partitioning.

## Alternative approaches considered

1. **LocationsOnWays streaming pass (implemented).**
   `osmium add-locations-to-ways` writes node coordinates into ways, then the
   renderer streams the prepared PBF once using `way.node_locations()` instead
   of a node hash map. This removes the largest memory term. It still spools
   matched layer geometries and renders one extent at a time, so use it with
   spatial tiles for the planet.

2. **Multi-region `osmium extract` tiling.**
   `osmium extract --config` can write several bbox extracts in one command
   (validated on Chicago: four tiles, 5.9 s). However, the default
   `complete_ways` strategy used ~15 GB RSS for just four Chicago tiles, and
   the low-memory `simple` strategy leaves ways incomplete at tile edges. This
   is not safe for planet-scale tiling without overlap/edge handling.

3. **Custom single-pass tiled streaming renderer (recommended next step).**
   Read a `LocationsOnWays` PBF once; classify features and route each matched
   geometry to per-tile/per-layer spool files, quantized to output pixel
   coordinates to reduce workspace size. Render one spatial tile at a time in
   parallel (nodes never held in memory), then either:
   - publish regional tile COGs as separate datasets, or
   - mosaic tiles per layer into one global COG with a GDAL VRT followed by
     `gdal_translate -of COG` (preserving the existing `category/label/file`
     Terracotta key schema).

   For a 100 m planet, expected payload is ~15–26 GB plus ~3 GB of single-COG
   tile-table overhead, so the storage target is feasible; the tiled streaming
   layout is the remaining engineering work.

## Pipeline manager script

`scripts/planet-geotiff.py` manages the documented download, preparation,
tiling, halo rendering, cropping, and mosaic stages:

```sh
# Full workflow: download planet-latest.osm.pbf, add LocationsOnWays,
# plan tiles, render 200 m weighted Byte 8-connected score, and mosaic.
scripts/planet-geotiff.py all \
  --work-dir /var/tmp/planet-geotiff \
  --resolution 200 \
  --tile-size 8192 \
  --mode score \
  --jobs 4 \
  --tile-jobs 1 \
  --mosaic-jobs 1

# Individual stages are resumable and can be rerun independently.
scripts/planet-geotiff.py download --work-dir /var/tmp/planet-geotiff
scripts/planet-geotiff.py prepare --work-dir /var/tmp/planet-geotiff
scripts/planet-geotiff.py plan --work-dir /var/tmp/planet-geotiff
scripts/planet-geotiff.py render --work-dir /var/tmp/planet-geotiff
scripts/planet-geotiff.py mosaic --work-dir /var/tmp/planet-geotiff
```

The default covers the full Web Mercator extent at 200 m (`200,376 x 200,376`
pixels) and uses 8192 px interior tiles with a one-cell (200 m) halo. The
global grid is 25x25 = 625 tiles. Each tile is rendered
with the halo, cropped back to its interior with GDAL, and cached under
`WORK_DIR/tiles/<mode>/<tile>/` with a `.complete` marker. Mosaics are written
to `OUTPUT_DIR/<mode>/osm_<layer>.tif` (separate `score/` and `raw/` folders
when `--mode both`). `--bbox` restricts any stage to a regional test extent,
and `--skip-build --renderer PATH` uses an already built renderer binary.
Mosaic overviews are generated with GDAL AVERAGE resampling; the 200 m base
pixels are exact, while raw-mode global overviews are averaged rather than the
renderer's per-tile clipped-SUM pages, so use `--mode score` for display and
treat raw mode as the full-resolution count reference.

The script uses the standard display settings by default:
`--pipeline streaming --score --score-connectivity 8`, Byte output, no
`--score-float`. `--mode raw` renders the unrounded count reference instead.
The download is resumable via curl and is verified against
`planet-latest.osm.pbf.md5` when that checksum URL is available. `prepare`
uses `osmium add-locations-to-ways -i sparse_mmap_array,...` and deletes the
temporary index after success.

**Important current limitation:** the renderer still processes one snapped
extent per process and rescans the entire PBF on every invocation. The script's
`--tile-jobs` can run tile processes in parallel, but it multiplies PBF reads
and temporary spool I/O. It is suitable for small extracts and for preparing
regional tiles now, but a global run should wait for the single-pass tiled
streaming renderer described below. The `all` stage prints a warning when the
plan has more than 100 tiles.

## Runtime expectations and parallelization

Measured on the 16-core development host (200 m, full 224-layer catalog,
Chicago extract ~100 MB PBF):

- Full score render: ~68 s wall, ~640 MB peak RSS, ~2.9 MB output.
- Single-layer score render: ~63 s wall, confirming that reading and
  classifying the PBF twice (relations pass and geometry spool pass) dominates;
  parallel per-layer rasterization/COG output takes only a few seconds here.
- The documented Illinois 100 m streaming/in-memory baseline is ~2 min for
  ~351 MB and 49.5 M nodes.

Extrapolating the current two-pass scanner to the 96.3 GB planet PBF
(roughly 200-275x the Illinois input) gives **~7-10 hours for one full
read/classify/spool pass set** before per-layer rasterization and COG
packaging, assuming the temporary spool fits on disk. That estimate is a
lower bound on one process with no tiling; the current in-memory path cannot
hold the planet node index, and a single global 200 m extent is not a safe
sparse-raster workload. With the current per-tile invocation, a 25x25 = 625
tile grid therefore implies roughly 625 full-PBF rescans (~hundreds of CPU
days); parallelizing tiles across 16 cores only reduces wall time to weeks,
while multiplying spool disk I/O. Do not launch the global tile run against
the current per-tile renderer without first implementing the single-pass
path.

Speedups in priority order:

1. **Single-pass tiled streaming renderer.** Read the `LocationsOnWays` PBF
   once, classify features, and route matched geometries directly to per-tile
   (or per-tile/per-layer) spool files with a one-cell halo, quantized to tile
   pixel coordinates. Render tiles in parallel after the single read. This
   removes the 625x rescan multiplier and the full-planet spool file.
2. **Remove the extra full PBF pass and single-threaded decode bottleneck.**
   The relation-collection pass currently decodes the whole file just to find
   relation members; pre-extract relation metadata or parallelize PBF block
   decoding across cores. In streaming mode, skip projecting/decoding work for
   untagged nodes that are not relation members (the renderer now does the
   projection skip), and filter out-of-extent ways/relations before spooling
   (the renderer now does the bbox filter).
3. **Avoid per-tile/per-layer `gdal_translate` subprocesses.** Write the final
   tiled COG directly from the renderer's sparse writer and compress blocks in
   parallel; cropping halos in raster coordinates also avoids a second GDAL
   pass per layer per tile.
4. **Make the mosaic streaming/tile-aware.** A global 200 m layer has
   ~200,376^2 pixels and hundreds of thousands of 512 px tile entries. Building
   each layer with a VRT + `gdal_translate -of COG` is workable for a few
   layers but expensive for ~224 layers; write overviews tilewise or publish
   regional tiles as separate Terracotta datasets. `--mosaic-jobs` only
   parallelizes independent layers; each COG encode still reads its full
   sparse source.
5. **Use fast local storage and tune parallelism.** Point `--work-dir` and the
   renderer's temporary directory at NVMe storage with room for the located
   PBF (~100+ GB) plus the prepared file; use `sparse_mmap_array` for the node
   index (never `dense_*` index types). Keep enough RAM for the largest sparse
   tile (`tile-size` 8192 keeps per-layer tile rasters bounded; 16384 quadruples
   that memory). Run a small regional smoke test with `--bbox` and one or two
   tiles before committing to a planet run.

## Zoom/resolution notes

Web Mercator pixel resolution is `156543.03 / 2^zoom` m/px, so a 100 m base
raster matches zoom ~11; requests at zoom 12–15 are upsampled from that same
base and add no storage. A 10 m base (zoom ~14) needs 5 m for true zoom 15 and
2.4 m for zoom 16. Stopping at zoom 14 therefore keeps the current 10 m base;
going to true zoom 15/16 planet-wide multiplies raster pixels by 4×/16× and
also makes per-layer BigTIFF tile tables enormous (roughly ~1.2 TB / ~5 TB of
index overhead across ~222 layers at 100% global extent).
