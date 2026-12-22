#!/usr/bin/env python3
"""Manage the planet-scale OSM GeoTIFF pipeline.

Stages:
  download  Download planet-latest.osm.pbf (resumable, verified when .md5 exists)
  prepare   Add node locations to ways for the streaming renderer
  plan      Compute the aligned spatial tile manifest
  render    Single-pass tiled render with one-cell halos in each tile
  mosaic    Reassemble cropped tile rasters into one COG per layer
  all       Run download, prepare, plan, render, and mosaic

The renderer reads the located PBF once, routes pixel marks to tile spools,
and renders tiles in parallel. Relation metadata is cached once by the
osm-relations helper and reused by subsequent renders.
"""

from __future__ import annotations

import argparse
import collections
import concurrent.futures
import hashlib
import json
import logging
import math
import os
import shlex
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any

LOGGER = logging.getLogger("planet-geotiff")

EARTH_RADIUS = 6_378_137.0
MAX_MERCATOR_LAT = 85.051_128_779_806_59
DEFAULT_BBOX = (-180.0, -MAX_MERCATOR_LAT, 180.0, MAX_MERCATOR_LAT)
DEFAULT_PLANET_URL = "https://planet.openstreetmap.org/pbf/planet-latest.osm.pbf"
DEFAULT_RESOLUTION = 200.0
DEFAULT_TILE_SIZE = 8192
DEFAULT_HALO_CELLS = 1
ZSTD_LEVEL = 9
REPO_ROOT = Path(__file__).resolve().parents[1]
DEFAULT_RENDERER = (
    REPO_ROOT / "apps" / "osm-renderer" / "target" / "release" / "osm-renderer"
)
RENDERER_MANIFEST = REPO_ROOT / "apps" / "osm-renderer" / "Cargo.toml"
VALID_MODES = ("score", "raw", "both")


class UsageError(ValueError):
    """Invalid CLI or pipeline configuration."""


def parse_bbox(value: str) -> tuple[float, float, float, float]:
    try:
        parts = tuple(float(part.strip()) for part in value.split(","))
    except ValueError as error:
        raise UsageError("bbox must be min_lon,min_lat,max_lon,max_lat") from error
    if len(parts) != 4:
        raise UsageError("bbox must be min_lon,min_lat,max_lon,max_lat")
    min_lon, min_lat, max_lon, max_lat = parts
    if (
        not all(math.isfinite(part) for part in parts)
        or not (-180.0 <= min_lon < max_lon <= 180.0)
        or not (-MAX_MERCATOR_LAT <= min_lat < max_lat <= MAX_MERCATOR_LAT)
    ):
        raise UsageError(
            "bbox must be ordered and within Web Mercator bounds "
            f"(-180..180, {-MAX_MERCATOR_LAT}..{MAX_MERCATOR_LAT})"
        )
    return min_lon, min_lat, max_lon, max_lat  # type: ignore[return-value]


def format_bbox(bbox: tuple[float, float, float, float]) -> str:
    return ",".join(format(value, ".17g") for value in bbox)


def project(lon: float, lat: float) -> tuple[float, float]:
    x = math.radians(lon) * EARTH_RADIUS
    y = math.log(math.tan(math.pi / 4.0 + math.radians(lat) / 2.0)) * EARTH_RADIUS
    return x, y


def unproject_x(x: float) -> float:
    return math.degrees(x / EARTH_RADIUS)


def unproject_y(y: float) -> float:
    return math.degrees(2.0 * math.atan(math.exp(y / EARTH_RADIUS)) - math.pi / 2.0)


def snapped_region(
    bbox: tuple[float, float, float, float], resolution: float
) -> dict[str, Any]:
    min_lon, min_lat, max_lon, max_lat = bbox
    min_x, min_y = project(min_lon, min_lat)
    max_x, max_y = project(max_lon, max_lat)
    left = math.floor(min_x / resolution)
    bottom = math.floor(min_y / resolution)
    right = math.ceil(max_x / resolution)
    top = math.ceil(max_y / resolution)
    width = right - left
    height = top - bottom
    if width <= 0 or height <= 0:
        raise UsageError("computed raster extent is empty")
    return {
        "left": left,
        "bottom": bottom,
        "right": right,
        "top": top,
        "width": width,
        "height": height,
        "min_x": left * resolution,
        "max_x": right * resolution,
        "min_y": bottom * resolution,
        "max_y": top * resolution,
    }


def snap_bbox_to_pixels(
    bbox: tuple[float, float, float, float], resolution: float
) -> tuple[int, int, int, int]:
    min_lon, min_lat, max_lon, max_lat = bbox
    min_x, min_y = project(min_lon, min_lat)
    max_x, max_y = project(max_lon, max_lat)
    return (
        math.floor(min_x / resolution),
        math.floor(min_y / resolution),
        math.ceil(max_x / resolution),
        math.ceil(max_y / resolution),
    )


def render_bbox(
    tile: dict[str, Any], resolution: float
) -> tuple[float, float, float, float]:
    """Bounding box that the renderer snaps back to the tile's render pixels.

    The inward epsilon keeps the floating-point round trip from expanding the
    snapped extent by an extra pixel on any edge.
    """
    epsilon = resolution * 1e-6
    min_x = tile["render_x0"] * resolution + epsilon
    max_x = tile["render_x1"] * resolution - epsilon
    min_y = tile["render_y0"] * resolution + epsilon
    max_y = tile["render_y1"] * resolution - epsilon
    return (
        unproject_x(min_x),
        unproject_y(min_y),
        unproject_x(max_x),
        unproject_y(max_y),
    )


def crop_window(tile: dict[str, Any]) -> list[int]:
    """Pixel window of the tile interior inside the rendered halo extent."""
    x_offset = tile["x0"] - tile["render_x0"]
    y_offset = tile["render_y1"] - tile["y1"]
    return [
        x_offset,
        y_offset,
        tile["x1"] - tile["x0"],
        tile["y1"] - tile["y0"],
    ]


def validate_render_config(
    *, mode: str, halo_cells: int, tile_size: int, resolution: float
) -> None:
    if mode not in VALID_MODES:
        raise UsageError(f"mode must be one of {', '.join(VALID_MODES)}")
    if resolution <= 0.0 or not math.isfinite(resolution):
        raise UsageError("resolution must be positive")
    if tile_size <= 0:
        raise UsageError("tile-size must be positive")
    if halo_cells < 0:
        raise UsageError("halo-cells must be non-negative")
    if mode in ("score", "both") and halo_cells < 1:
        raise UsageError(
            "score rendering needs at least a 1-cell halo for the 8-connected neighborhood"
        )


def plan_tiles(
    bbox: tuple[float, float, float, float],
    *,
    resolution: float,
    tile_size: int,
    halo_cells: int,
) -> dict[str, Any]:
    region = snapped_region(bbox, resolution)
    left = region["left"]
    bottom = region["bottom"]
    right = region["right"]
    top = region["top"]
    columns = math.ceil(region["width"] / tile_size)
    rows = math.ceil(region["height"] / tile_size)
    tiles: list[dict[str, Any]] = []
    for row in range(rows):
        tile_y0 = bottom + row * tile_size
        tile_y1 = min(tile_y0 + tile_size, top)
        for column in range(columns):
            tile_x0 = left + column * tile_size
            tile_x1 = min(tile_x0 + tile_size, right)
            render_x0 = max(left, tile_x0 - halo_cells)
            render_y0 = max(bottom, tile_y0 - halo_cells)
            render_x1 = min(right, tile_x1 + halo_cells)
            render_y1 = min(top, tile_y1 + halo_cells)
            tiles.append(
                {
                    "id": f"x{column:04d}_y{row:04d}",
                    "column": column,
                    "row": row,
                    "x0": tile_x0,
                    "y0": tile_y0,
                    "x1": tile_x1,
                    "y1": tile_y1,
                    "render_x0": render_x0,
                    "render_y0": render_y0,
                    "render_x1": render_x1,
                    "render_y1": render_y1,
                }
            )
    manifest = {
        "bbox": list(bbox),
        "resolution": resolution,
        "tile_size": tile_size,
        "halo_cells": halo_cells,
        "columns": columns,
        "rows": rows,
        **region,
        "tiles": tiles,
    }
    manifest["fingerprint"] = manifest_fingerprint(manifest)
    return manifest


def manifest_fingerprint(manifest: dict[str, Any]) -> str:
    payload = {
        "bbox": manifest["bbox"],
        "resolution": manifest["resolution"],
        "tile_size": manifest["tile_size"],
        "halo_cells": manifest["halo_cells"],
    }
    encoded = json.dumps(payload, sort_keys=True, separators=(",", ":")).encode()
    return hashlib.sha256(encoded).hexdigest()[:16]


def parse_md5(text: str) -> str:
    tokens = text.split()
    for token in reversed(tokens):
        candidate = token.strip().lower()
        if len(candidate) == 32 and all(
            character in "0123456789abcdef" for character in candidate
        ):
            return candidate
    raise ValueError("no MD5 digest found")


def file_md5(path: Path) -> str:
    digest = hashlib.md5()
    with path.open("rb") as source:
        while chunk := source.read(8 * 1024 * 1024):
            digest.update(chunk)
    return digest.hexdigest()


def split_modes(mode: str) -> list[str]:
    return ["score", "raw"] if mode == "both" else [mode]


def run_command(
    command: list[str],
    *,
    verbose: int,
    capture: bool = True,
    log_prefix: str | None = None,
) -> subprocess.CompletedProcess[str]:
    LOGGER.debug("run: %s", shlex.join(command))
    if capture:
        result = subprocess.run(
            command,
            capture_output=True,
            text=True,
            check=False,
        )
    else:
        result = subprocess.run(command, check=False, text=True)
    if result.returncode != 0:
        details = ""
        if capture:
            details = (result.stderr or result.stdout or "").strip()
        prefix = f"{log_prefix}: " if log_prefix else ""
        raise RuntimeError(
            f"{prefix}command failed ({result.returncode}): {shlex.join(command)}"
            + (f"\n{details}" if details else "")
        )
    if capture and verbose >= 2:
        if result.stdout.strip():
            LOGGER.debug("%s", result.stdout.strip())
        if result.stderr.strip():
            LOGGER.debug("%s", result.stderr.strip())
    return result


def run_streamed(command: list[str], *, verbose: int) -> str:
    LOGGER.debug("run: %s", shlex.join(command))
    process = subprocess.Popen(
        command,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    tail: collections.deque[str] = collections.deque(maxlen=40)
    assert process.stdout is not None
    for line in process.stdout:
        tail.append(line)
        sys.stderr.write(line)
    returncode = process.wait()
    output = "".join(tail)
    if returncode == 0:
        return "ok"
    if returncode == 1 and "No datasets were rendered" in output:
        return "empty"
    raise RuntimeError(
        f"command failed ({returncode}): {shlex.join(command)}\n{output.strip()}"
    )


def require_tool(name: str) -> None:
    if shutil.which(name) is None:
        raise RuntimeError(f"missing required tool: {name}")


def resolve_planet_paths(args: argparse.Namespace) -> tuple[Path, Path, Path]:
    work_dir = args.work_dir
    planet_pbf = args.planet_pbf or (work_dir / "planet-latest.osm.pbf")
    located_pbf = args.located_pbf or (work_dir / "planet-located.osm.pbf")
    return work_dir, planet_pbf, located_pbf


def download_stage(args: argparse.Namespace) -> Path:
    work_dir, planet_pbf, _ = resolve_planet_paths(args)
    work_dir.mkdir(parents=True, exist_ok=True)
    if planet_pbf.is_file() and planet_pbf.stat().st_size > 0 and not args.force:
        LOGGER.info("planet PBF already present: %s", planet_pbf)
        return planet_pbf
    require_tool("curl")

    expected_md5 = download_md5(args)

    partial = planet_pbf.with_name(planet_pbf.name + ".partial")
    partial.parent.mkdir(parents=True, exist_ok=True)
    LOGGER.info("downloading %s to %s", args.planet_url, partial)
    run_command(
        [
            "curl",
            "--fail",
            "--location",
            "--retry",
            "3",
            "--retry-delay",
            "5",
            "--continue-at",
            "-",
            "--output",
            str(partial),
            args.planet_url,
        ],
        verbose=args.verbose,
        capture=False,
    )
    if expected_md5 is not None:
        LOGGER.info("verifying MD5 of %s", partial)
        actual_md5 = file_md5(partial)
        if actual_md5 != expected_md5:
            raise RuntimeError(
                f"MD5 mismatch for {partial}: expected {expected_md5}, got {actual_md5}"
            )
    os.replace(partial, planet_pbf)
    LOGGER.info("downloaded planet PBF: %s", planet_pbf)
    return planet_pbf


def download_md5(args: argparse.Namespace) -> str | None:
    if args.md5:
        return parse_md5(args.md5)

    md5_url = args.md5_url or f"{args.planet_url}.md5"
    try:
        result = run_command(
            [
                "curl",
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--max-time",
                "60",
                md5_url,
            ],
            verbose=args.verbose,
        )
        return parse_md5(result.stdout)
    except (RuntimeError, ValueError) as error:
        LOGGER.warning("could not fetch MD5 for %s: %s", args.planet_url, error)
        return None


def partial_pbf_path(path: Path) -> Path:
    name = path.name
    if name.lower().endswith(".pbf"):
        return path.with_name(f".{name[: -len('.pbf')]}.partial.pbf")
    return path.with_name(f".{name}.partial.pbf")


def default_osmium_index(input_size: int) -> str:
    if input_size >= 10 * 1024**3:
        return "dense_file_array"
    return "sparse_mmap_array"


def prepare_stage(args: argparse.Namespace) -> Path:
    _, planet_pbf, located_pbf = resolve_planet_paths(args)
    if not planet_pbf.is_file():
        raise RuntimeError(f"planet PBF does not exist: {planet_pbf}")
    if located_pbf.is_file() and located_pbf.stat().st_size > 0 and not args.force:
        LOGGER.info("located PBF already present: %s", located_pbf)
        return located_pbf
    require_tool("osmium")
    located_pbf.parent.mkdir(parents=True, exist_ok=True)
    partial = partial_pbf_path(located_pbf)
    index_type = args.osmium_index or default_osmium_index(planet_pbf.stat().st_size)
    index_path = args.work_dir / "planet-index.dat"
    partial.unlink(missing_ok=True)
    index_path.unlink(missing_ok=True)
    LOGGER.info(
        "adding LocationsOnWays to %s (%s index at %s)",
        planet_pbf,
        index_type,
        index_path,
    )
    try:
        run_command(
            [
                "osmium",
                "add-locations-to-ways",
                "-i",
                f"{index_type},{index_path}",
                "-O",
                "-o",
                str(partial),
                str(planet_pbf),
            ],
            verbose=args.verbose,
            capture=False,
        )
        os.replace(partial, located_pbf)
    finally:
        index_path.unlink(missing_ok=True)
        if partial.exists():
            partial.unlink(missing_ok=True)
    LOGGER.info("prepared located PBF: %s", located_pbf)
    return located_pbf


def plan_stage(args: argparse.Namespace) -> dict[str, Any]:
    manifest = create_manifest(args)
    write_manifest(args, manifest)
    LOGGER.info(
        "planned %d tile(s) (%d x %d) over %d x %d pixels at %gm: %s",
        len(manifest["tiles"]),
        manifest["columns"],
        manifest["rows"],
        manifest["width"],
        manifest["height"],
        manifest["resolution"],
        args.work_dir / "tiles.json",
    )
    return manifest


def create_manifest(args: argparse.Namespace) -> dict[str, Any]:
    validate_render_config(
        mode=args.mode,
        halo_cells=args.halo_cells,
        tile_size=args.tile_size,
        resolution=args.resolution,
    )
    bbox = parse_bbox(args.bbox)
    manifest = plan_tiles(
        bbox,
        resolution=args.resolution,
        tile_size=args.tile_size,
        halo_cells=args.halo_cells,
    )
    return manifest


def write_manifest(args: argparse.Namespace, manifest: dict[str, Any]) -> None:
    args.work_dir.mkdir(parents=True, exist_ok=True)
    manifest_path = args.work_dir / "tiles.json"
    manifest_path.write_text(
        json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )


def load_or_plan(args: argparse.Namespace) -> dict[str, Any]:
    manifest = create_manifest(args)
    write_manifest(args, manifest)
    return manifest


def build_renderer(args: argparse.Namespace) -> Path:
    renderer = args.renderer
    if args.skip_build:
        if not renderer.is_file():
            raise RuntimeError(f"renderer not found: {renderer}")
        return renderer
    if not RENDERER_MANIFEST.is_file():
        if renderer.is_file():
            return renderer
        raise RuntimeError(f"renderer manifest not found: {RENDERER_MANIFEST}")
    LOGGER.info("building osm-renderer")
    run_command(
        [
            "cargo",
            "build",
            "--release",
            "--manifest-path",
            str(RENDERER_MANIFEST),
        ],
        verbose=args.verbose,
        capture=False,
    )
    if not renderer.is_file():
        raise RuntimeError(f"renderer not found after build: {renderer}")
    return renderer


def tile_marker_path(tile_dir: Path) -> Path:
    return tile_dir / ".complete"


def render_config_key(
    args: argparse.Namespace, manifest: dict[str, Any], mode: str
) -> dict[str, Any]:
    return {
        "fingerprint": manifest["fingerprint"],
        "mode": mode,
        "layers": args.layers or "",
        "resolution": manifest["resolution"],
        "halo_cells": manifest["halo_cells"],
    }


def tile_is_complete(tile_dir: Path, expected: dict[str, Any]) -> bool:
    marker = tile_marker_path(tile_dir)
    if not marker.is_file():
        return False
    try:
        recorded = json.loads(marker.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return False
    if recorded.get("config") != expected:
        return False
    for layer_file in recorded.get("layers", []):
        if not (tile_dir / layer_file).is_file():
            return False
    return True


def crop_tile_rasters(
    tile: dict[str, Any], tile_dir: Path, resolution: float
) -> list[str]:
    from osgeo import gdal

    gdal.UseExceptions()
    window = crop_window(tile)
    expected_x = tile["render_x1"] - tile["render_x0"]
    expected_y = tile["render_y1"] - tile["render_y0"]
    layers: list[str] = []
    for source_path in sorted(tile_dir.glob("*.tif")):
        if source_path.name.startswith("."):
            continue
        with gdal.Open(str(source_path)) as source:
            if source is None:
                raise RuntimeError(f"unable to open rendered tile: {source_path}")
            if (source.RasterXSize, source.RasterYSize) != (expected_x, expected_y):
                raise RuntimeError(
                    f"unexpected rendered size for {source_path}: "
                    f"{source.RasterXSize}x{source.RasterYSize}, expected {expected_x}x{expected_y}"
                )
            transform = source.GetGeoTransform()
            expected_min_x = tile["render_x0"] * resolution
            expected_max_y = tile["render_y1"] * resolution
            tolerance = resolution * 1e-6
            if (
                abs(transform[0] - expected_min_x) > tolerance
                or abs(transform[3] - expected_max_y) > tolerance
            ):
                raise RuntimeError(
                    f"rendered extent for {source_path} does not match planned tile"
                )
        temp_path = source_path.with_name("." + source_path.name + ".crop.tif")
        options = gdal.TranslateOptions(
            format="GTiff",
            srcWin=window,
            creationOptions=[
                "TILED=YES",
                "BLOCKXSIZE=512",
                "BLOCKYSIZE=512",
                "COMPRESS=ZSTD",
                f"ZSTD_LEVEL={ZSTD_LEVEL}",
                "PREDICTOR=2",
                "BIGTIFF=YES",
                "NUM_THREADS=ALL_CPUS",
                "SPARSE_OK=TRUE",
            ],
        )
        translated = gdal.Translate(str(temp_path), str(source_path), options=options)
        if translated is None:
            raise RuntimeError(f"failed to crop {source_path}")
        translated.FlushCache()
        translated = None
        os.replace(temp_path, source_path)
        layers.append(source_path.name)
    return layers


def all_tiles_complete(
    manifest: dict[str, Any], tile_root: Path, expected: dict[str, Any]
) -> bool:
    return all(
        tile_is_complete(tile_root / tile["id"], expected) for tile in manifest["tiles"]
    )


def rendered_tile_files(tile_dir: Path) -> list[Path]:
    if not tile_dir.is_dir():
        return []
    return sorted(
        path for path in tile_dir.glob("*.tif") if not path.name.startswith(".")
    )


def write_tile_marker(
    tile_dir: Path, tile_id: str, expected: dict[str, Any], layers: list[str]
) -> None:
    tile_dir.mkdir(parents=True, exist_ok=True)
    marker = {
        "config": expected,
        "tile_id": tile_id,
        "layers": layers,
    }
    marker_temp = tile_marker_path(tile_dir).with_name(".complete.tmp")
    marker_temp.write_text(
        json.dumps(marker, sort_keys=True) + "\n", encoding="utf-8"
    )
    os.replace(marker_temp, tile_marker_path(tile_dir))


def finish_rendered_tile(
    tile: dict[str, Any],
    tile_root: Path,
    expected: dict[str, Any],
    resolution: float,
) -> bool:
    tile_dir = tile_root / tile["id"]
    files = rendered_tile_files(tile_dir)
    layers = crop_tile_rasters(tile, tile_dir, resolution) if files else []
    write_tile_marker(tile_dir, tile["id"], expected, layers)
    return bool(layers)


def renderer_command(
    args: argparse.Namespace,
    renderer: Path,
    located_pbf: Path,
    tile_root: Path,
    manifest: dict[str, Any],
    mode: str,
    region_bbox: tuple[float, float, float, float],
    render_work: Path,
    relation_cache: Path | None,
) -> list[str]:
    command = [
        str(renderer),
        f"--bbox={format_bbox(region_bbox)}",
        "--resolution",
        format(manifest["resolution"], ".17g"),
        "--pipeline",
        "streaming",
        "--jobs",
        str(args.jobs),
        "--work-dir",
        str(render_work),
        "--tile-size",
        str(args.tile_size),
        "--halo-cells",
        str(args.halo_cells),
    ]
    if args.layers:
        command.extend(["--layers", args.layers])
    if mode == "score":
        command.extend(["--score", "--score-connectivity", "8"])
    if relation_cache is not None:
        command.extend(["--relations-cache", str(relation_cache)])
    command.extend([str(located_pbf), str(tile_root)])
    return command


def render_mode(
    args: argparse.Namespace,
    manifest: dict[str, Any],
    located_pbf: Path,
    renderer: Path,
    relation_cache: Path | None,
    region_bbox: tuple[float, float, float, float],
    mode: str,
) -> None:
    expected = render_config_key(args, manifest, mode)
    tile_root = args.work_dir / "tiles" / mode
    if (
        not args.force
        and tile_root.is_dir()
        and all_tiles_complete(manifest, tile_root, expected)
    ):
        LOGGER.info(
            "skipping %s render: all %d tile(s) are complete",
            mode,
            len(manifest["tiles"]),
        )
        return

    shutil.rmtree(tile_root, ignore_errors=True)
    tile_root.mkdir(parents=True, exist_ok=True)
    render_work = args.work_dir / "render-tmp"
    command = renderer_command(
        args,
        renderer,
        located_pbf,
        tile_root,
        manifest,
        mode,
        region_bbox,
        render_work,
        relation_cache,
    )
    LOGGER.info(
        "rendering %s single-pass over %d tile(s) (%dx%d)",
        mode,
        len(manifest["tiles"]),
        manifest["columns"],
        manifest["rows"],
    )
    status = run_streamed(command, verbose=args.verbose)
    if status == "empty":
        LOGGER.info("renderer produced no tile data for %s", mode)

    rendered = sum(
        finish_rendered_tile(
            tile, tile_root, expected, manifest["resolution"]
        )
        for tile in manifest["tiles"]
    )
    LOGGER.info("finished %s rendering: %d tile(s) with data", mode, rendered)


def ensure_relation_cache(
    args: argparse.Namespace, renderer: Path, located_pbf: Path
) -> Path | None:
    cache = args.relations_cache or (args.work_dir / "relations.bin")
    relations_binary = args.relations_binary or renderer.with_name("osm-relations")
    if not relations_binary.is_file():
        if args.skip_build:
            LOGGER.warning(
                "osm-relations helper not found next to %s; renderer will build "
                "relation metadata internally",
                renderer,
            )
            return cache if cache.is_file() else None
        raise RuntimeError(f"relation cache helper not found: {relations_binary}")
    _, planet_pbf, _ = resolve_planet_paths(args)
    source = planet_pbf if planet_pbf.is_file() else located_pbf
    command = [
        str(relations_binary),
        str(source),
        str(cache),
    ]
    if not args.force:
        command.append("--reuse")
    if args.layers:
        command.extend(["--layers", args.layers])
    LOGGER.info("ensuring relation cache %s", cache)
    run_command(command, verbose=args.verbose, capture=False)
    return cache if cache.is_file() else None


def render_stage(args: argparse.Namespace) -> None:
    manifest = load_or_plan(args)
    _, _, located_pbf = resolve_planet_paths(args)
    if not located_pbf.is_file():
        raise RuntimeError(f"located PBF does not exist: {located_pbf}")
    renderer = build_renderer(args)
    modes = split_modes(args.mode)
    if "score" in modes and args.halo_cells < 1:
        raise UsageError("score rendering needs at least a 1-cell halo")
    if args.tile_jobs != 1:
        LOGGER.warning(
            "--tile-jobs is ignored: single-pass tiled rendering parallelizes "
            "with --jobs"
        )
    relation_cache = ensure_relation_cache(args, renderer, located_pbf)
    region_bbox = parse_bbox(args.bbox)
    render_work = args.work_dir / "render-tmp"
    render_work.mkdir(parents=True, exist_ok=True)
    for mode in modes:
        render_mode(
            args,
            manifest,
            located_pbf,
            renderer,
            relation_cache,
            region_bbox,
            mode,
        )


def completed_tiles(
    manifest: dict[str, Any],
    tile_root: Path,
    mode: str,
    expected_config: dict[str, Any],
) -> dict[str, dict[str, Any]]:
    completed: dict[str, dict[str, Any]] = {}
    missing: list[str] = []
    for tile in manifest["tiles"]:
        tile_dir = tile_root / tile["id"]
        if not tile_is_complete(tile_dir, expected_config):
            missing.append(tile["id"])
            continue
        marker = json.loads(tile_marker_path(tile_dir).read_text(encoding="utf-8"))
        completed[tile["id"]] = marker
    if missing:
        preview = ", ".join(missing[:5])
        raise RuntimeError(
            f"{len(missing)} {mode} tile(s) are not complete (for example {preview}); "
            "run the render stage first"
        )
    return completed


def mosaic_layer(
    *,
    layer: str,
    sources: list[Path],
    output_path: Path,
    manifest: dict[str, Any],
    vrt_path: Path,
    threads: int,
    verbose: int,
) -> None:
    list_path = vrt_path.with_suffix(".inputs.txt")
    list_path.write_text("".join(f"{path}\n" for path in sources), encoding="utf-8")
    resolution = format(manifest["resolution"], ".17g")
    try:
        run_command(
            [
                "gdalbuildvrt",
                "-q",
                "-overwrite",
                "-resolution",
                "user",
                "-tr",
                resolution,
                resolution,
                "-te",
                format(manifest["min_x"], ".17g"),
                format(manifest["min_y"], ".17g"),
                format(manifest["max_x"], ".17g"),
                format(manifest["max_y"], ".17g"),
                "-r",
                "nearest",
                "-srcnodata",
                "0",
                "-vrtnodata",
                "0",
                "-a_srs",
                "EPSG:3857",
                "-write_absolute_path",
                "-input_file_list",
                str(list_path),
                str(vrt_path),
            ],
            verbose=verbose,
            log_prefix=f"gdalbuildvrt {layer}",
        )
        temp_path = output_path.with_name("." + output_path.name + ".tmp")
        temp_path.unlink(missing_ok=True)
        run_command(
            [
                "gdal_translate",
                "-q",
                "-of",
                "COG",
                "-co",
                "COMPRESS=ZSTD",
                "-co",
                "PREDICTOR=2",
                "-co",
                "BLOCKSIZE=512",
                "-co",
                "OVERVIEWS=AUTO",
                "-co",
                "OVERVIEW_RESAMPLING=AVERAGE",
                "-co",
                f"NUM_THREADS={threads}",
                "-co",
                "SPARSE_OK=TRUE",
                "-co",
                "BIGTIFF=YES",
                str(vrt_path),
                str(temp_path),
            ],
            verbose=verbose,
            log_prefix=f"gdal_translate {layer}",
        )
        os.replace(temp_path, output_path)
    finally:
        vrt_path.unlink(missing_ok=True)
        list_path.unlink(missing_ok=True)


def collect_mosaic_layers(
    manifest: dict[str, Any],
    tile_root: Path,
    markers: dict[str, dict[str, Any]],
) -> dict[str, list[Path]]:
    layers: dict[str, list[Path]] = {}
    for tile in manifest["tiles"]:
        tile_dir = tile_root / tile["id"]
        for layer_file in markers[tile["id"]].get("layers", []):
            if layer_file.endswith(".tif"):
                layers.setdefault(layer_file.removesuffix(".tif"), []).append(
                    tile_dir / layer_file
                )
    return layers


def mosaic_mode(
    args: argparse.Namespace,
    manifest: dict[str, Any],
    expected: dict[str, Any],
    mode: str,
) -> None:
    tile_root = args.work_dir / "tiles" / mode
    expected_mode = dict(expected)
    expected_mode["mode"] = mode
    markers = completed_tiles(manifest, tile_root, mode, expected_mode)
    layers = collect_mosaic_layers(manifest, tile_root, markers)
    if not layers:
        raise RuntimeError(f"no rendered layers found for mode {mode}")

    output_dir = args.output_dir / mode
    output_dir.mkdir(parents=True, exist_ok=True)
    vrt_root = args.work_dir / "mosaic"
    vrt_root.mkdir(parents=True, exist_ok=True)
    threads = max(1, (os.cpu_count() or 1) // max(1, args.mosaic_jobs))
    LOGGER.info(
        "mosaicking %d layer(s) for %s into %s",
        len(layers),
        mode,
        output_dir,
    )
    with concurrent.futures.ThreadPoolExecutor(
        max_workers=args.mosaic_jobs
    ) as executor:
        futures = []
        for layer in sorted(layers):
            output_path = output_dir / f"{layer}.tif"
            if output_path.is_file() and not args.force:
                LOGGER.info("skipping existing mosaic %s", output_path)
                continue
            futures.append(
                executor.submit(
                    mosaic_layer,
                    layer=layer,
                    sources=sorted(layers[layer]),
                    output_path=output_path,
                    manifest=manifest,
                    vrt_path=vrt_root / f"{mode}-{layer}.vrt",
                    threads=threads,
                    verbose=args.verbose,
                )
            )
        for future in concurrent.futures.as_completed(futures):
            future.result()
    LOGGER.info("finished %s mosaic in %s", mode, output_dir)


def mosaic_stage(args: argparse.Namespace) -> None:
    manifest = load_or_plan(args)
    expected = render_config_key(args, manifest, "")
    require_tool("gdalbuildvrt")
    require_tool("gdal_translate")
    modes = split_modes(args.mode)
    for mode in modes:
        mosaic_mode(args, manifest, expected, mode)


def positive_float(value: str) -> float:
    try:
        parsed = float(value)
    except ValueError as error:
        raise argparse.ArgumentTypeError("must be a number") from error
    if parsed <= 0.0 or not math.isfinite(parsed):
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


def non_negative_int(value: str) -> int:
    try:
        parsed = int(value)
    except ValueError as error:
        raise argparse.ArgumentTypeError("must be an integer") from error
    if parsed < 0:
        raise argparse.ArgumentTypeError("must be non-negative")
    return parsed


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument(
        "stage",
        nargs="?",
        default="all",
        choices=("all", "download", "prepare", "plan", "render", "mosaic"),
        help="pipeline stage to run (default: all)",
    )
    parser.add_argument(
        "--work-dir",
        type=Path,
        default=Path.home() / "planet-geotiff",
        help="Working directory for downloads, tiles, and logs (default: ~/planet-geotiff)",
    )
    parser.add_argument(
        "--output-dir",
        type=Path,
        default=None,
        help="Directory for final per-mode mosaics (default: WORK_DIR/output)",
    )
    parser.add_argument(
        "--planet-pbf",
        type=Path,
        default=None,
        help="Planet PBF path (default: WORK_DIR/planet-latest.osm.pbf)",
    )
    parser.add_argument(
        "--planet-url",
        default=DEFAULT_PLANET_URL,
        help=f"Planet PBF download URL (default: {DEFAULT_PLANET_URL})",
    )
    parser.add_argument(
        "--md5",
        default=None,
        help="Expected MD5 digest for the downloaded planet PBF",
    )
    parser.add_argument(
        "--md5-url",
        default=None,
        help="Checksum URL (default: PLANET_URL.md5)",
    )
    parser.add_argument(
        "--located-pbf",
        type=Path,
        default=None,
        help="LocationsOnWays PBF path (default: WORK_DIR/planet-located.osm.pbf)",
    )
    parser.add_argument(
        "--osmium-index",
        default=None,
        help=(
            "osmium node-location index type, e.g. sparse_mmap_array or "
            "dense_file_array (default: auto)"
        ),
    )
    parser.add_argument(
        "--renderer",
        type=Path,
        default=DEFAULT_RENDERER,
        help=f"Path to osm-renderer binary (default: {DEFAULT_RENDERER})",
    )
    parser.add_argument(
        "--skip-build",
        action="store_true",
        help="Do not run cargo build before rendering",
    )
    parser.add_argument(
        "--bbox",
        default=format_bbox(DEFAULT_BBOX),
        help="WGS84 min_lon,min_lat,max_lon,max_lat to render (default: world)",
    )
    parser.add_argument(
        "--resolution",
        type=positive_float,
        default=DEFAULT_RESOLUTION,
        help=f"Web Mercator pixel size in metres (default: {DEFAULT_RESOLUTION:g})",
    )
    parser.add_argument(
        "--tile-size",
        type=positive_int,
        default=DEFAULT_TILE_SIZE,
        help=f"Interior tile edge in pixels (default: {DEFAULT_TILE_SIZE})",
    )
    parser.add_argument(
        "--halo-cells",
        type=non_negative_int,
        default=DEFAULT_HALO_CELLS,
        help=f"Tile overlap halo in cells (default: {DEFAULT_HALO_CELLS})",
    )
    parser.add_argument(
        "--mode",
        choices=VALID_MODES,
        default="score",
        help="Render weighted Byte score, raw counts, or both (default: score)",
    )
    parser.add_argument(
        "--layers",
        default=None,
        help="Comma-separated renderer layer names (default: all layers)",
    )
    parser.add_argument(
        "--jobs",
        type=positive_int,
        default=min(4, os.cpu_count() or 1),
        help="Parallel layer workers inside each renderer process",
    )
    parser.add_argument(
        "--tile-jobs",
        type=positive_int,
        default=1,
        help="Deprecated; tile rendering uses a single streaming pass and --jobs",
    )
    parser.add_argument(
        "--relations-cache",
        type=Path,
        default=None,
        help="Relation metadata cache path (default: WORK_DIR/relations.bin)",
    )
    parser.add_argument(
        "--relations-binary",
        type=Path,
        default=None,
        help="Path to osm-relations helper (default: next to --renderer)",
    )
    parser.add_argument(
        "--mosaic-jobs",
        type=positive_int,
        default=1,
        help="Concurrent per-layer mosaic processes (default: 1)",
    )
    parser.add_argument(
        "--force",
        action="store_true",
        help="Redo the requested stage even when outputs already exist",
    )
    parser.add_argument(
        "-v",
        "--verbose",
        action="count",
        default=0,
        help="Increase logging verbosity (repeat for subprocess output)",
    )
    return parser


def configure_logging(verbose: int) -> None:
    logging.basicConfig(
        level=logging.DEBUG if verbose >= 1 else logging.INFO,
        format="%(levelname)s: %(message)s",
        stream=sys.stderr,
    )


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    configure_logging(args.verbose)
    if args.output_dir is None:
        args.output_dir = args.work_dir / "output"
    try:
        if args.stage in ("download", "all"):
            download_stage(args)
        if args.stage in ("prepare", "all"):
            prepare_stage(args)
        if args.stage in ("plan", "all"):
            plan_stage(args)
        if args.stage in ("render", "all"):
            render_stage(args)
        if args.stage in ("mosaic", "all"):
            mosaic_stage(args)
        return 0
    except (UsageError, RuntimeError, OSError) as error:
        LOGGER.error("%s", error)
        return 2 if isinstance(error, UsageError) else 1


if __name__ == "__main__":
    raise SystemExit(main())
