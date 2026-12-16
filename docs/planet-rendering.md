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

## Zoom/resolution notes

Web Mercator pixel resolution is `156543.03 / 2^zoom` m/px, so a 100 m base
raster matches zoom ~11; requests at zoom 12–15 are upsampled from that same
base and add no storage. A 10 m base (zoom ~14) needs 5 m for true zoom 15 and
2.4 m for zoom 16. Stopping at zoom 14 therefore keeps the current 10 m base;
going to true zoom 15/16 planet-wide multiplies raster pixels by 4×/16× and
also makes per-layer BigTIFF tile tables enormous (roughly ~1.2 TB / ~5 TB of
index overhead across ~222 layers at 100% global extent).
