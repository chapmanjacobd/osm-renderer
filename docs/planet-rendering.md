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

Do not use `dense_*` index types for regional extracts with sparse global node
IDs: on Chicago it attempted an index based on the ~14 billion max node ID and
was OOM-killed. `sparse_mmap_array` or `sparse_file_array` scales with node
count. On the full planet, `sparse_*_array` uses 16 bytes/node in memory/disk
and can exceed host RAM; use a disk-backed `dense_file_array` (8 bytes × max
node ID) with enough scratch space:
`osmium add-locations-to-ways -i dense_file_array,/mnt/scratch/planet-index.dat -O -o planet-located.osm.pbf planet-latest.osm.pbf`.
The manager script selects this automatically for inputs at least 10 GiB
(`--osmium-index` overrides it).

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
   of a node hash map. This removes the largest memory term. It also supports
   single-pass tiled output behind `--tile-size` (see below).

2. **Multi-region `osmium extract` tiling.**
   `osmium extract --config` can write several bbox extracts in one command
   (validated on Chicago: four tiles, 5.9 s). However, the default
   `complete_ways` strategy used ~15 GB RSS for just four Chicago tiles, and
   the low-memory `simple` strategy leaves ways incomplete at tile edges. This
   is not safe for planet-scale tiling without overlap/edge handling.

3. **Single-pass tiled streaming renderer (implemented).**
   The renderer reads a `LocationsOnWays` PBF once, classifies features, and
   routes deduplicated feature pixel marks into per-tile spools. Member way
   geometries needed by relations are spooled to partitioned files under the
   work directory and replayed one partition at a time, so planet-scale
   multipolygons do not accumulate in RAM. Each tile's marks are replayed into
   a sparse raster per layer, scored with a one-cell halo, and rendered in
   parallel across tiles. Relation metadata is extracted separately by the
   `osm-relations` helper into a compact cache and reused across score/raw
   runs. Tile output can then be:
   - published as regional tile COGs, or
   - mosaicked per layer into one global COG with a GDAL VRT followed by
     `gdal_translate -of COG` (preserving the existing `category/label/file`
     Terracotta key schema).

   For a 100 m planet, expected payload is ~15–26 GB plus ~3 GB of single-COG
   tile-table overhead; the tiled streaming and relation-cache paths are now
   implemented, while mosaic/output throughput remains the next optimization.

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
global grid is 25x25 = 625 tiles. The renderer is invoked once per mode:
it reads the located PBF once, routes pixel marks into per-tile spools, then
renders tiles in parallel. The script crops each tile back to its interior
with GDAL and caches it under `WORK_DIR/tiles/<mode>/<tile>/` with a
`.complete` marker. Mosaics are written to
`OUTPUT_DIR/<mode>/osm_<layer>.tif` (separate `score/` and `raw/` folders when
`--mode both`). `--bbox` restricts any stage to a regional test extent, and
`--skip-build --renderer PATH` uses an already built renderer binary.
Relation metadata is cached at `WORK_DIR/relations.bin` by the
`osm-relations` helper and reused on repeats; `--tile-jobs` is deprecated and
`--jobs` controls parallel tile rendering. Mosaic overviews are generated with
GDAL AVERAGE resampling; the 200 m base pixels are exact, while raw-mode global
overviews are averaged rather than the renderer's per-tile clipped-SUM pages,
so use `--mode score` for display and treat raw mode as the full-resolution
count reference.

The script uses the standard display settings by default:
`--pipeline streaming --score --score-connectivity 8`, Byte output, no
`--score-float`. `--mode raw` renders the unrounded count reference instead.
The download is resumable via curl and is verified against
`planet-latest.osm.pbf.md5` when that checksum URL is available. `prepare`
uses `osmium add-locations-to-ways` with a disk-backed `dense_file_array`
index for full-planet inputs (or `sparse_mmap_array` for small extracts,
overridable with `--osmium-index`) and deletes the temporary index after
success. Put `--work-dir` on scratch storage with room for the index, located
PBF, tile mark spools, and outputs.

## Runtime expectations and parallelization

Measured on the 16-core development host (200 m, full 224-layer catalog,
Chicago extract ~110 MB located PBF):

- Relation-only metadata pass for the full catalog: ~1.5 s wall, ~17 MB peak
  RSS, 9,924 cached relations.
- Single-layer single-pass tiled score render: ~38 s wall, ~89 MB peak RSS.
- Full-catalog single-pass tiled score render: ~65 s wall, ~91 MB peak RSS,
  216 layer outputs.

The old extent-at-a-time path took ~63 s for one layer and ~68 s / ~640 MB RSS
for the full catalog on the same extract, because it decoded the PBF twice and
held the node index/spool in memory. The tiled path removes the 625x per-tile
rescan multiplier and cuts peak RAM dramatically.

Extrapolating the single main pass to the 96.3 GB planet PBF gives roughly
**~9–10 hours single-threaded for PBF decode/classification/marking**, plus
**~30 minutes for the relation-only prepass**, before parallel tile
rasterization, COG packaging, and mosaic. Those estimates are dominated by
the serial `osmpbf` element loop and the per-layer output count; they assume
fast local storage and enough room for the located PBF plus tile mark spools.

Speedups in priority order:

1. **Parallelize PBF block decode/classification.** The main single pass is now
   the largest serial term (~9–10 h planet estimate). `osmpbf` can decode PBF
   blocks in parallel; pipeline batches of decoded nodes/ways to a parallel
   worker pool to speed classification/marking across cores.
2. **Avoid per-tile/per-layer `gdal_translate` subprocesses.** Write the final
   tiled COG directly from the renderer's sparse writer and compress blocks in
   parallel; crop halos in raster coordinates to avoid a second GDAL pass per
   layer per tile.
3. **Make the mosaic streaming/tile-aware.** A global 200 m layer has
   ~200,376^2 pixels and hundreds of thousands of 512 px tile entries. Building
   each layer with a VRT + `gdal_translate -of COG` is workable for a few
   layers but expensive for ~224 layers; write overviews tilewise or publish
   regional tiles as separate Terracotta datasets. `--mosaic-jobs` only
   parallelizes independent layers; each COG encode still reads its full
   sparse source.
4. **Use fast local storage and tune parallelism.** Point `--work-dir` and the
   renderer's temporary directory at NVMe storage with room for the located
   PBF (~100+ GB) plus tile mark spools; use `dense_file_array` for full
   planet input (never `dense_*` in-memory for sparse regional extracts) and
   keep the temporary index on scratch disk. Keep enough RAM for the largest
   sparse tile (`tile-size` 8192 keeps per-layer tile rasters bounded; 16384
   quadruples that memory). Run a small regional smoke test with `--bbox` and
   one or two tiles before committing to a planet run.

## Zoom/resolution notes

Web Mercator pixel resolution is `156543.03 / 2^zoom` m/px, so a 100 m base
raster matches zoom ~11; requests at zoom 12–15 are upsampled from that same
base and add no storage. A 10 m base (zoom ~14) needs 5 m for true zoom 15 and
2.4 m for zoom 16. Stopping at zoom 14 therefore keeps the current 10 m base;
going to true zoom 15/16 planet-wide multiplies raster pixels by 4×/16× and
also makes per-layer BigTIFF tile tables enormous (roughly ~1.2 TB / ~5 TB of
index overhead across ~222 layers at 100% global extent).
