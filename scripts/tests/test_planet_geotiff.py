#!/usr/bin/env python3
"""Tests for the planet-scale GeoTIFF pipeline manager."""

from __future__ import annotations

import importlib.util
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT = REPO_ROOT / "scripts" / "planet-geotiff.py"


def load_script():
    spec = importlib.util.spec_from_file_location("planet_geotiff", SCRIPT)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class PlanetGeoTiffUnitTests(unittest.TestCase):
    def setUp(self) -> None:
        self.script = load_script()

    def test_global_plan_uses_full_web_mercator_and_one_cell_halos(self) -> None:
        manifest = self.script.plan_tiles(
            self.script.parse_bbox(self.script.format_bbox(self.script.DEFAULT_BBOX)),
            resolution=200.0,
            tile_size=8192,
            halo_cells=1,
        )

        self.assertEqual(manifest["width"], 200_376)
        self.assertEqual(manifest["height"], 200_376)
        self.assertEqual(manifest["columns"], 25)
        self.assertEqual(manifest["rows"], 25)
        self.assertEqual(len(manifest["tiles"]), 625)

        interior_cells = 0
        for tile in manifest["tiles"]:
            self.assertLessEqual(tile["x0"], tile["x1"])
            self.assertLessEqual(tile["y0"], tile["y1"])
            interior_cells += (tile["x1"] - tile["x0"]) * (tile["y1"] - tile["y0"])
            self.assertLessEqual(tile["render_x0"], tile["x0"])
            self.assertLessEqual(tile["x0"] - tile["render_x0"], 1)
            self.assertLessEqual(tile["render_x1"], tile["x1"] + 1)
            self.assertLessEqual(tile["x1"], tile["render_x1"])
            self.assertLessEqual(tile["render_y0"], tile["y0"])
            self.assertLessEqual(tile["y0"] - tile["render_y0"], 1)
            self.assertLessEqual(tile["render_y1"], tile["y1"] + 1)
            self.assertLessEqual(tile["y1"], tile["render_y1"])
        self.assertEqual(interior_cells, 200_376 * 200_376)

        # Every rendered bbox must snap back to the exact planned pixel window.
        sample = [
            manifest["tiles"][0],
            manifest["tiles"][12],
            manifest["tiles"][312],
            manifest["tiles"][-1],
        ]
        for tile in sample:
            bounds = self.script.render_bbox(tile, manifest["resolution"])
            snapped = self.script.snap_bbox_to_pixels(bounds, manifest["resolution"])
            self.assertEqual(
                snapped,
                (
                    tile["render_x0"],
                    tile["render_y0"],
                    tile["render_x1"],
                    tile["render_y1"],
                ),
            )

    def test_crop_window_removes_only_halo_pixels(self) -> None:
        manifest = self.script.plan_tiles(
            self.script.parse_bbox("-87.75,41.80,-87.55,42.00"),
            resolution=100.0,
            tile_size=128,
            halo_cells=1,
        )
        for tile in manifest["tiles"]:
            window = self.script.crop_window(tile)
            expected_x = tile["x0"] - tile["render_x0"]
            expected_y = tile["render_y1"] - tile["y1"]
            self.assertEqual(
                window,
                [
                    expected_x,
                    expected_y,
                    tile["x1"] - tile["x0"],
                    tile["y1"] - tile["y0"],
                ],
            )
            self.assertGreaterEqual(window[0], 0)
            self.assertGreaterEqual(window[1], 0)
            self.assertLessEqual(
                window[0] + window[2], tile["render_x1"] - tile["render_x0"]
            )
            self.assertLessEqual(
                window[1] + window[3], tile["render_y1"] - tile["render_y0"]
            )

    def test_parse_md5_supports_planet_and_plain_formats(self) -> None:
        digest = "0123456789abcdef0123456789abcdef"
        self.assertEqual(
            self.script.parse_md5(f"MD5(planet-latest.osm.pbf)= {digest}\n"), digest
        )
        self.assertEqual(self.script.parse_md5(f"{digest}  planet.osm.pbf\n"), digest)
        with self.assertRaises(ValueError):
            self.script.parse_md5("not a checksum")

    def test_prepare_partial_path_keeps_pbf_extension(self) -> None:
        self.assertEqual(
            self.script.partial_pbf_path(Path("/tmp/planet-located.osm.pbf")),
            Path("/tmp/.planet-located.osm.partial.pbf"),
        )
        self.assertEqual(
            self.script.partial_pbf_path(Path("/tmp/output")),
            Path("/tmp/.output.partial.pbf"),
        )

    def test_auto_index_uses_disk_backed_dense_for_planet(self) -> None:
        self.assertEqual(
            self.script.default_osmium_index(90 * 1024**3),
            "dense_file_array",
        )
        self.assertEqual(
            self.script.default_osmium_index(100 * 1024**2),
            "sparse_mmap_array",
        )

    def test_score_mosaic_rejects_zero_halo(self) -> None:
        with self.assertRaises(self.script.UsageError):
            self.script.validate_render_config(
                mode="score", halo_cells=0, tile_size=128, resolution=200.0
            )


FAKE_RENDERER = """#!/usr/bin/env python3
from __future__ import annotations

import argparse
import math
import sys
from pathlib import Path

from osgeo import gdal, osr

gdal.UseExceptions()
osr.UseExceptions()

parser = argparse.ArgumentParser()
parser.add_argument("osm_input")
parser.add_argument("output_dir")
parser.add_argument("--bbox", required=True)
parser.add_argument("--resolution", type=float, required=True)
parser.add_argument("--layers")
parser.add_argument("--jobs", type=int)
parser.add_argument("--work-dir")
parser.add_argument("--pipeline")
parser.add_argument("--score", action="store_true")
parser.add_argument("--score-connectivity")
parser.add_argument("--tile-size", type=int, required=True)
parser.add_argument("--halo-cells", type=int, default=1)
parser.add_argument("--relations-cache")
args = parser.parse_args()

parts = [float(part) for part in args.bbox.split(",")]
min_lon, min_lat, max_lon, max_lat = parts
radius = 6_378_137.0


def project(lon: float, lat: float) -> tuple[float, float]:
    return (
        math.radians(lon) * radius,
        math.log(math.tan(math.pi / 4.0 + math.radians(lat) / 2.0)) * radius,
    )


left = math.floor(project(min_lon, min_lat)[0] / args.resolution)
bottom = math.floor(project(min_lon, min_lat)[1] / args.resolution)
right = math.ceil(project(max_lon, max_lat)[0] / args.resolution)
top = math.ceil(project(max_lon, max_lat)[1] / args.resolution)
width = right - left
height = top - bottom
tile_size = args.tile_size
halo = args.halo_cells
columns = math.ceil(width / tile_size)
rows = math.ceil(height / tile_size)
layers = (args.layers or "osm_cafes").split(",")
output_dir = Path(args.output_dir)
output_dir.mkdir(parents=True, exist_ok=True)
srs = osr.SpatialReference()
srs.ImportFromEPSG(3857)
for row in range(rows):
    y0 = row * tile_size
    y1 = min(y0 + tile_size, height)
    ry0 = max(0, y0 - halo)
    ry1 = min(height, y1 + halo)
    for column in range(columns):
        x0 = column * tile_size
        x1 = min(x0 + tile_size, width)
        rx0 = max(0, x0 - halo)
        rx1 = min(width, x1 + halo)
        tile_dir = output_dir / f"x{column:04d}_y{row:04d}"
        tile_dir.mkdir(parents=True, exist_ok=True)
        tile_min_x = (left + rx0) * args.resolution
        tile_max_y = (bottom + ry1) * args.resolution
        for layer in layers:
            driver = gdal.GetDriverByName("GTiff")
            dataset = driver.Create(
                str(tile_dir / f"{layer}.tif"),
                rx1 - rx0,
                ry1 - ry0,
                1,
                gdal.GDT_Byte,
                options=[
                    "TILED=YES",
                    "BLOCKXSIZE=512",
                    "BLOCKYSIZE=512",
                    "COMPRESS=DEFLATE",
                ],
            )
            dataset.SetGeoTransform(
                [tile_min_x, args.resolution, 0.0, tile_max_y, 0.0, -args.resolution]
            )
            dataset.SetProjection(srs.ExportToWkt())
            band = dataset.GetRasterBand(1)
            band.SetNoDataValue(0)
            band.Fill(7.0)
            band.FlushCache()
            dataset.FlushCache()
            dataset = None

# Keep pylint/ruff quiet about the unused sys import.
_ = sys
"""


class PlanetGeoTiffPipelineTests(unittest.TestCase):
    def test_render_crops_halos_and_mosaic_reassembles_extent(self) -> None:
        from osgeo import gdal

        gdal.UseExceptions()
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            fake_renderer = root / "fake-renderer.py"
            fake_renderer.write_text(FAKE_RENDERER, encoding="utf-8")
            fake_renderer.chmod(0o755)
            located = root / "located.osm.pbf"
            located.write_bytes(b"placeholder")

            bbox = "-87.75,41.80,-87.55,42.00"
            common = [
                sys.executable,
                str(SCRIPT),
                "--work-dir",
                str(root / "work"),
                "--output-dir",
                str(root / "out"),
                "--located-pbf",
                str(located),
                "--renderer",
                str(fake_renderer),
                "--skip-build",
                "--bbox",
                bbox,
                "--resolution",
                "100",
                "--tile-size",
                "128",
                "--halo-cells",
                "1",
                "--mode",
                "score",
                "--layers",
                "osm_cafes",
                "--jobs",
                "1",
                "--mosaic-jobs",
                "1",
            ]
            for stage in ("plan", "render", "mosaic"):
                result = subprocess.run(
                    [*common, stage], capture_output=True, text=True, check=False
                )
                self.assertEqual(result.returncode, 0, result.stderr)

            manifest = json.loads((root / "work" / "tiles.json").read_text())
            self.assertGreaterEqual(len(manifest["tiles"]), 2)
            tile_root = root / "work" / "tiles" / "score"
            rendered = list(tile_root.glob("*/.complete"))
            self.assertEqual(len(rendered), len(manifest["tiles"]))

            for tile in manifest["tiles"]:
                tile_path = tile_root / tile["id"] / "osm_cafes.tif"
                self.assertTrue(tile_path.is_file())
                with gdal.Open(str(tile_path)) as dataset:
                    self.assertEqual(
                        (dataset.RasterXSize, dataset.RasterYSize),
                        (tile["x1"] - tile["x0"], tile["y1"] - tile["y0"]),
                    )
                    transform = dataset.GetGeoTransform()
                    self.assertAlmostEqual(
                        transform[0], tile["x0"] * manifest["resolution"]
                    )
                    self.assertAlmostEqual(
                        transform[3], tile["y1"] * manifest["resolution"]
                    )
                    self.assertEqual(int(dataset.ReadAsArray()[0][0]), 7)

            mosaic = root / "out" / "score" / "osm_cafes.tif"
            self.assertTrue(mosaic.is_file())
            with gdal.Open(str(mosaic)) as dataset:
                self.assertEqual(
                    (dataset.RasterXSize, dataset.RasterYSize),
                    (manifest["width"], manifest["height"]),
                )
                self.assertEqual(
                    dataset.GetMetadataItem("LAYOUT", "IMAGE_STRUCTURE"), "COG"
                )
                self.assertEqual(
                    int(dataset.ReadAsArray(0, 0, 1, 1)[0][0]),
                    7,
                )


if __name__ == "__main__":
    unittest.main()
