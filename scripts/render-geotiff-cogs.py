#!/usr/bin/env python3
"""Render high-detail single-band OSM count COGs for geotiff_server/Terracotta.

The source is a PBF/OSM extract, normally a city or regional extract. Features
matching each layer definition are counted per output pixel and written as
compressed Cloud Optimized GeoTIFFs with internal overviews in Web Mercator.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import logging
import math
import os
import shutil
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path

from osgeo import gdal, osr

gdal.UseExceptions()
osr.UseExceptions()

LOGGER = logging.getLogger("render-geotiff-cogs")
GEOMETRY_LAYERS = (
    "points",
    "lines",
    "multipolygons",
    "multilinestrings",
    "other_relations",
)

# Keep this list in sync with the SQL expressions in LAYER_SPECS. The OSM
# driver launders ':' to '_', so building:levels is queried as building_levels.
OSM_TAG_FIELDS = (
    "amenity",
    "building",
    "building:levels",
    "landuse",
    "leisure",
    "natural",
    "shop",
    "highway",
    "railway",
    "place",
    "public_transport",
    "waterway",
    "parking",
    "crossing",
    "footway",
    "foot",
)


def _sql_in(column: str, values: tuple[str, ...]) -> str:
    quoted = ", ".join("'" + value.replace("'", "''") + "'" for value in values)
    return f"{column} IN ({quoted})"


def _present(column: str) -> str:
    return f"({column} IS NOT NULL AND {column} <> '')"


@dataclass(frozen=True)
class LayerSpec:
    name: str
    where: str


WALKABLE_HIGHWAYS = (
    "footway",
    "path",
    "pedestrian",
    "steps",
    "track",
    "cycleway",
    "bridleway",
    "corridor",
)
RESIDENTIAL_BUILDINGS = (
    "residential",
    "house",
    "apartments",
    "detached",
    "semidetached_house",
    "terrace",
    "dormitory",
    "static_caravan",
    "bungalow",
    "villa",
    "barracks",
)
RAILWAY_LINES = (
    "rail",
    "light_rail",
    "subway",
    "tram",
    "narrow_gauge",
    "funicular",
    "monorail",
)

LAYER_SPECS: tuple[LayerSpec, ...] = (
    LayerSpec(
        "osm_amenity_cafe",
        "amenity = 'cafe' OR shop = 'coffee'",
    ),
    LayerSpec(
        "osm_building_hospital",
        "building = 'hospital' OR amenity = 'hospital'",
    ),
    LayerSpec(
        "osm_building_levels_10",
        "building_levels IS NOT NULL AND CAST(building_levels AS REAL) >= 10",
    ),
    LayerSpec(
        "osm_building_levels_20",
        "building_levels IS NOT NULL AND CAST(building_levels AS REAL) >= 20",
    ),
    LayerSpec(
        "osm_building_levels_30",
        "building_levels IS NOT NULL AND CAST(building_levels AS REAL) >= 30",
    ),
    LayerSpec("osm_building_office", "building = 'office'"),
    LayerSpec(
        "osm_building_residential",
        _sql_in("building", RESIDENTIAL_BUILDINGS),
    ),
    LayerSpec(
        "osm_building_school",
        "building IN ('school', 'college') OR amenity = 'school'",
    ),
    LayerSpec(
        "osm_building_university",
        "building IN ('university', 'college') OR amenity = 'university'",
    ),
    LayerSpec("osm_building_yes", _present("building")),
    LayerSpec("osm_church_mosque", "amenity = 'place_of_worship'"),
    LayerSpec(
        "osm_crossing_all",
        "highway = 'crossing' OR footway = 'crossing' OR crossing IS NOT NULL",
    ),
    LayerSpec("osm_fast_food", "amenity = 'fast_food'"),
    LayerSpec("osm_highway_all", _present("highway")),
    LayerSpec(
        "osm_industrial_all",
        "landuse = 'industrial' OR building = 'industrial'",
    ),
    LayerSpec("osm_landuse_commercial", "landuse = 'commercial'"),
    LayerSpec("osm_landuse_residential", "landuse = 'residential'"),
    LayerSpec("osm_landuse_retail", "landuse = 'retail'"),
    LayerSpec(
        "osm_leisure_park",
        _sql_in("leisure", ("park", "garden", "playground", "nature_reserve")),
    ),
    LayerSpec("osm_natural_tree", "natural = 'tree'"),
    LayerSpec(
        "osm_natural_water",
        "natural = 'water' OR landuse IN ('reservoir', 'basin') "
        f"OR {_present('waterway')}",
    ),
    LayerSpec(
        "osm_parking_all",
        "amenity IN ('parking', 'parking_space', 'parking_entrance') "
        f"OR {_present('parking')}",
    ),
    LayerSpec(
        "osm_place_neighbourhood",
        "place IN ('neighbourhood', 'suburb', 'quarter')",
    ),
    LayerSpec(
        "osm_public_transport",
        f"{_present('public_transport')} OR highway = 'bus_stop'",
    ),
    LayerSpec(
        "osm_railway_station",
        "railway IN ('station', 'halt', 'subway_entrance', 'tram_stop')",
    ),
    LayerSpec(
        "osm_restaurant_pub",
        "amenity IN ('restaurant', 'pub', 'bar')",
    ),
    LayerSpec("osm_shop_yes", _present("shop")),
    LayerSpec("osm_train_all", _sql_in("railway", RAILWAY_LINES)),
    LayerSpec(
        "osm_walkable_all",
        f"{_sql_in('highway', WALKABLE_HIGHWAYS)} "
        "OR foot IN ('yes', 'permissive', 'designated')",
    ),
)

LAYER_SPEC_BY_NAME = {spec.name: spec for spec in LAYER_SPECS}


def parse_bbox(value: str) -> tuple[float, float, float, float]:
    try:
        parts = tuple(float(part) for part in value.split(","))
    except ValueError as error:
        raise argparse.ArgumentTypeError(
            "bbox must be min_lon,min_lat,max_lon,max_lat"
        ) from error
    if len(parts) != 4:
        raise argparse.ArgumentTypeError("bbox must be min_lon,min_lat,max_lon,max_lat")
    min_lon, min_lat, max_lon, max_lat = parts
    if not (-180 <= min_lon < max_lon <= 180):
        raise argparse.ArgumentTypeError(
            "bbox longitudes must be ordered within [-180, 180]"
        )
    if not (-85.05 <= min_lat < max_lat <= 85.05):
        raise argparse.ArgumentTypeError(
            "bbox latitudes must be ordered within [-85.05, 85.05]"
        )
    return min_lon, min_lat, max_lon, max_lat


def positive_float(value: str) -> float:
    try:
        parsed = float(value)
    except ValueError as error:
        raise argparse.ArgumentTypeError("must be a number") from error
    if parsed <= 0:
        raise argparse.ArgumentTypeError("must be positive")
    return parsed


def positive_int(value: str) -> int:
    try:
        parsed = int(value)
    except ValueError as error:
        raise argparse.ArgumentTypeError("must be an integer") from error
    if parsed <= 0:
        raise argparse.ArgumentTypeError("must be positive")
    return parsed


def project_bbox(
    bbox: tuple[float, float, float, float],
) -> tuple[float, float, float, float]:
    source = osr.SpatialReference()
    source.ImportFromEPSG(4326)
    source.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
    target = osr.SpatialReference()
    target.ImportFromEPSG(3857)
    target.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
    transform = osr.CoordinateTransformation(source, target)
    min_lon, min_lat, max_lon, max_lat = bbox
    corners = (
        transform.TransformPoint(min_lon, min_lat),
        transform.TransformPoint(max_lon, max_lat),
    )
    xs = [point[0] for point in corners]
    ys = [point[1] for point in corners]
    return min(xs), min(ys), max(xs), max(ys)


def snap_extent(
    projected: tuple[float, float, float, float], resolution: float
) -> tuple[float, float, float, float]:
    min_x, min_y, max_x, max_y = projected
    return (
        math.floor(min_x / resolution) * resolution,
        math.floor(min_y / resolution) * resolution,
        math.ceil(max_x / resolution) * resolution,
        math.ceil(max_y / resolution) * resolution,
    )


def write_osmconf(path: Path) -> None:
    attributes = ",".join(OSM_TAG_FIELDS)
    sections = [
        "points",
        "lines",
        "multipolygons",
        "multilinestrings",
        "other_relations",
    ]
    content = [
        "[general]",
        (
            "closed_ways_are_polygons=aeroway,amenity,boundary,building,craft,"
            "geological,historic,landuse,leisure,military,natural,office,place,"
            "shop,sport,tourism,highway=platform,public_transport=platform"
        ),
        "attribute_name_laundering=yes",
        "",
    ]
    for section in sections:
        content.extend(
            [
                f"[{section}]",
                "osm_id=yes",
                "osm_version=no",
                "osm_timestamp=no",
                "osm_uid=no",
                "osm_user=no",
                "osm_changeset=no",
                f"attributes={attributes}",
                "unsignificant=created_by,converted_by",
                "ignore=created_by,converted_by,source,time,ele,note,todo,fixme,FIXME",
                "other_tags=no",
                "",
            ]
        )
    path.write_text("\n".join(content), encoding="utf-8")


def run_command(command: list[str], *, verbose: int) -> str:
    LOGGER.debug("run: %s", " ".join(command))
    result = subprocess.run(
        command,
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        details = result.stderr.strip() or result.stdout.strip()
        raise RuntimeError(
            f"command failed ({result.returncode}): {' '.join(command)}\n{details}"
        )
    if verbose >= 2:
        if result.stdout.strip():
            LOGGER.debug("%s", result.stdout.strip())
        if result.stderr.strip():
            LOGGER.debug("%s", result.stderr.strip())
    return result.stdout


def check_tools() -> None:
    missing = [
        tool
        for tool in ("osmium", "ogr2ogr", "gdal_rasterize", "gdal_translate")
        if shutil.which(tool) is None
    ]
    if missing:
        raise RuntimeError(f"missing required tools: {', '.join(missing)}")


def raster_has_data(path: Path) -> bool:
    try:
        dataset = gdal.Open(str(path))
        if dataset is None:
            return False
        stats = dataset.GetRasterBand(1).ComputeStatistics(False)
        return stats is not None and stats[1] > 0
    except RuntimeError:
        return False


def render_layer(
    spec: LayerSpec,
    *,
    gpkg: Path,
    output_dir: Path,
    work_dir: Path,
    extent: tuple[float, float, float, float],
    resolution: float,
    verbose: int,
) -> bool:
    raw_path = work_dir / f"{spec.name}.raw.tif"
    cog_path = work_dir / f"{spec.name}.cog.tif"
    target_path = output_dir / f"{spec.name}.tif"
    extent_args = [format(value, ".10g") for value in extent]

    rasterize_command = [
        "gdal_rasterize",
        "--quiet",
        "-at",
    ]
    for layer in GEOMETRY_LAYERS:
        rasterize_command.extend(["-l", layer])
    rasterize_command.extend(
        [
            "-where",
            spec.where,
            "-burn",
            "1",
            "-add",
            "-init",
            "0",
            "-ot",
            "UInt16",
            "-a_nodata",
            "0",
            "-te",
            *extent_args,
            "-tr",
            format(resolution, ".10g"),
            format(resolution, ".10g"),
            "-a_srs",
            "EPSG:3857",
            "-of",
            "GTiff",
            "-co",
            "TILED=YES",
            "-co",
            "BLOCKXSIZE=256",
            "-co",
            "BLOCKYSIZE=256",
            "-co",
            "COMPRESS=DEFLATE",
            str(gpkg),
            str(raw_path),
        ]
    )
    LOGGER.debug("rendering %s: %s", spec.name, spec.where)
    run_command(rasterize_command, verbose=verbose)
    if not raster_has_data(raw_path):
        LOGGER.warning("skipping empty layer %s", spec.name)
        raw_path.unlink(missing_ok=True)
        cog_path.unlink(missing_ok=True)
        return False

    run_command(
        [
            "gdal_translate",
            "-q",
            "-of",
            "COG",
            "-co",
            "COMPRESS=DEFLATE",
            "-co",
            "PREDICTOR=2",
            "-co",
            "BLOCKSIZE=256",
            "-co",
            "OVERVIEWS=AUTO",
            "-co",
            "OVERVIEW_RESAMPLING=AVERAGE",
            "-co",
            "NUM_THREADS=ALL_CPUS",
            "-co",
            "SPARSE_OK=TRUE",
            str(raw_path),
            str(cog_path),
        ],
        verbose=verbose,
    )
    os.replace(cog_path, target_path)
    raw_path.unlink(missing_ok=True)
    LOGGER.info("rendered %s (%d bytes)", target_path.name, target_path.stat().st_size)
    return True


def build_argument_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description=(
            "Render high-detail single-band OSM count COGs in EPSG:3857 "
            "with internal overviews for geotiff_server."
        )
    )
    parser.add_argument("osm_input", type=Path, help="Input .pbf or .osm extract")
    parser.add_argument("output_dir", type=Path, help="Directory for output COGs")
    parser.add_argument(
        "--bbox",
        required=True,
        type=parse_bbox,
        help="WGS84 min_lon,min_lat,max_lon,max_lat to render",
    )
    parser.add_argument(
        "--resolution",
        type=positive_float,
        default=10.0,
        help="Web Mercator pixel size in metres (default: 10)",
    )
    parser.add_argument(
        "--layers",
        help="Comma-separated layer names (default: all layers)",
    )
    parser.add_argument(
        "--jobs",
        type=positive_int,
        default=min(4, os.cpu_count() or 1),
        help="Parallel rasterization processes (default: min(4, CPUs))",
    )
    parser.add_argument(
        "--work-dir",
        type=Path,
        help="Parent directory for the temporary working files",
    )
    parser.add_argument(
        "--keep-work",
        action="store_true",
        help="Keep the temporary working directory",
    )
    parser.add_argument(
        "-v",
        "--verbose",
        action="count",
        default=0,
        help="Increase logging verbosity (repeat for subprocess output)",
    )
    return parser


def select_layers(value: str | None) -> tuple[LayerSpec, ...]:
    if value is None:
        return LAYER_SPECS
    names = [name.strip() for name in value.split(",") if name.strip()]
    if not names:
        raise ValueError("no layer names selected")
    unknown = [name for name in names if name not in LAYER_SPEC_BY_NAME]
    if unknown:
        raise ValueError(f"unknown layer(s): {', '.join(unknown)}")
    return tuple(LAYER_SPEC_BY_NAME[name] for name in dict.fromkeys(names))


def configure_logging(verbose: int) -> None:
    if verbose >= 1:
        level = logging.DEBUG
    else:
        level = logging.INFO
    logging.basicConfig(
        level=level,
        format="%(levelname)s: %(message)s",
        stream=sys.stderr,
    )


def run(args: argparse.Namespace) -> int:
    try:
        specs = select_layers(args.layers)
    except ValueError as error:
        LOGGER.error("%s", error)
        return 2
    if not args.osm_input.is_file():
        LOGGER.error("OSM input does not exist: %s", args.osm_input)
        return 2
    check_tools()
    args.output_dir.mkdir(parents=True, exist_ok=True)
    if args.work_dir is not None:
        args.work_dir.mkdir(parents=True, exist_ok=True)

    bbox_text = ",".join(format(value, ".10g") for value in args.bbox)
    projected = project_bbox(args.bbox)
    extent = snap_extent(projected, args.resolution)
    width = round((extent[2] - extent[0]) / args.resolution)
    height = round((extent[3] - extent[1]) / args.resolution)
    if width <= 0 or height <= 0:
        LOGGER.error("computed raster extent is empty")
        return 2
    LOGGER.info(
        "rendering %d layer(s) over %dx%d pixels at %.3gm (%s)",
        len(specs),
        width,
        height,
        args.resolution,
        bbox_text,
    )

    work_path = Path(
        tempfile.mkdtemp(
            prefix="geotiff-cogs-",
            dir=str(args.work_dir) if args.work_dir is not None else None,
        )
    )
    try:
        clipped_pbf = work_path / "clipped.osm.pbf"
        LOGGER.info("extracting bbox with osmium")
        run_command(
            [
                "osmium",
                "extract",
                "-O",
                "-b",
                bbox_text,
                "-s",
                "complete_ways",
                "-o",
                str(clipped_pbf),
                str(args.osm_input),
            ],
            verbose=args.verbose,
        )

        osmconf = work_path / "osmconf.ini"
        write_osmconf(osmconf)
        gpkg = work_path / "osm.gpkg"
        LOGGER.info("projecting OSM extract to EPSG:3857")
        run_command(
            [
                "ogr2ogr",
                "-f",
                "GPKG",
                "-t_srs",
                "EPSG:3857",
                "--config",
                "OSM_CONFIG_FILE",
                str(osmconf),
                "-lco",
                "SPATIAL_INDEX=NO",
                "-oo",
                "INTERLEAVED_READING=YES",
                str(gpkg),
                str(clipped_pbf),
            ],
            verbose=args.verbose,
        )

        rendered = 0
        with concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs) as executor:
            futures = [
                executor.submit(
                    render_layer,
                    spec,
                    gpkg=gpkg,
                    output_dir=args.output_dir,
                    work_dir=work_path,
                    extent=extent,
                    resolution=args.resolution,
                    verbose=args.verbose,
                )
                for spec in specs
            ]
            for future in futures:
                if future.result():
                    rendered += 1
        if rendered == 0:
            LOGGER.error("No datasets were rendered")
            return 1
        LOGGER.info("finished: %d dataset(s) in %s", rendered, args.output_dir)
        return 0
    finally:
        if args.keep_work:
            LOGGER.info("keeping working directory %s", work_path)
        else:
            shutil.rmtree(work_path, ignore_errors=True)


def main() -> int:
    parser = build_argument_parser()
    args = parser.parse_args()
    configure_logging(args.verbose)
    try:
        return run(args)
    except (RuntimeError, OSError) as error:
        LOGGER.error("%s", error)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
