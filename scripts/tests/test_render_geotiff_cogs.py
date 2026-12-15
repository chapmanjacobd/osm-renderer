"""End-to-end checks for the OSM to COG renderer."""

from __future__ import annotations

import subprocess
from pathlib import Path

import pytest
from osgeo import gdal, osr

gdal.UseExceptions()
osr.UseExceptions()

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT = REPO_ROOT / "scripts" / "render-geotiff-cogs.py"

TINY_OSM = """<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6" generator="test">
  <node id="1" lat="41.880" lon="-87.650"><tag k="amenity" v="cafe"/></node>
  <node id="2" lat="41.882" lon="-87.652"/>
  <node id="3" lat="41.882" lon="-87.648"/>
  <node id="4" lat="41.884" lon="-87.648"/>
  <node id="5" lat="41.884" lon="-87.652"/>
  <node id="6" lat="41.886" lon="-87.650"/>
  <node id="7" lat="41.886" lon="-87.646"/>
  <node id="8" lat="41.878" lon="-87.660"><tag k="shop" v="bakery"/></node>
  <node id="9" lat="41.878" lon="-87.655"><tag k="shop" v="yes"/></node>
  <node id="12" lat="41.882" lon="-87.642"/><node id="13" lat="41.882" lon="-87.638"/>
  <node id="14" lat="41.884" lon="-87.638"/><node id="15" lat="41.884" lon="-87.642"/>
  <node id="16" lat="41.882" lon="-87.632"/><node id="17" lat="41.882" lon="-87.628"/>
  <node id="18" lat="41.884" lon="-87.628"/><node id="19" lat="41.884" lon="-87.632"/>
  <node id="20" lat="41.882" lon="-87.622"/><node id="21" lat="41.882" lon="-87.618"/>
  <node id="22" lat="41.884" lon="-87.618"/><node id="23" lat="41.884" lon="-87.622"/>
  <way id="10">
    <nd ref="2"/><nd ref="3"/><nd ref="4"/><nd ref="5"/><nd ref="2"/>
    <tag k="building" v="yes"/>
  </way>
  <way id="11">
    <nd ref="6"/><nd ref="7"/>
    <tag k="highway" v="primary"/>
  </way>
  <way id="12">
    <nd ref="12"/><nd ref="13"/><nd ref="14"/><nd ref="15"/><nd ref="12"/>
    <tag k="building" v="house"/>
  </way>
  <way id="13">
    <nd ref="16"/><nd ref="17"/><nd ref="18"/><nd ref="19"/><nd ref="16"/>
    <tag k="building" v="office"/>
  </way>
  <way id="14">
    <nd ref="20"/><nd ref="21"/><nd ref="22"/><nd ref="23"/><nd ref="20"/>
    <tag k="building" v="yes"/><tag k="shop" v="bakery"/>
  </way>
</osm>
"""


@pytest.fixture
def tiny_osm(tmp_path: Path) -> Path:
    path = tmp_path / "tiny.osm"
    path.write_text(TINY_OSM, encoding="utf-8")
    return path


def run_renderer(
    osm_path: Path,
    output_dir: Path,
    *,
    layers: str | None = None,
) -> subprocess.CompletedProcess[str]:
    command = [
        "python3",
        str(SCRIPT),
        "--bbox",
        "-87.75,41.80,-87.55,42.00",
        "--resolution",
        "20",
        "--jobs",
        "1",
    ]
    if layers is not None:
        command.extend(["--layers", layers])
    command.extend([str(osm_path), str(output_dir)])
    return subprocess.run(command, capture_output=True, text=True, check=False)


def project_to_3857(lon: float, lat: float) -> tuple[float, float]:
    source = osr.SpatialReference()
    source.ImportFromEPSG(4326)
    source.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
    target = osr.SpatialReference()
    target.ImportFromEPSG(3857)
    target.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
    transform = osr.CoordinateTransformation(source, target)
    x, y, _ = transform.TransformPoint(lon, lat)
    return x, y


def pixel_at(dataset: gdal.Dataset, lon: float, lat: float) -> tuple[int, int]:
    x, y = project_to_3857(lon, lat)
    transform = dataset.GetGeoTransform()
    col = int((x - transform[0]) / transform[1])
    row = int((y - transform[3]) / transform[5])
    return col, row


def band_value(dataset: gdal.Dataset, lon: float, lat: float) -> int:
    col, row = pixel_at(dataset, lon, lat)
    band = dataset.GetRasterBand(1)
    value = band.ReadAsArray(col, row, 1, 1)
    assert value is not None
    return int(value[0][0])


def test_renders_projected_cogs_preserving_feature_pixels(
    tiny_osm: Path, tmp_path: Path
) -> None:
    output_dir = tmp_path / "out"
    result = run_renderer(
        tiny_osm,
        output_dir,
        layers="osm_cafes,osm_ambiguous_buildings,osm_residential",
    )

    assert result.returncode == 0, result.stderr
    assert sorted(path.name for path in output_dir.glob("*.tif")) == [
        "osm_ambiguous_buildings.tif",
        "osm_cafes.tif",
        "osm_residential.tif",
    ]

    cafe_path = output_dir / "osm_cafes.tif"
    building_path = output_dir / "osm_ambiguous_buildings.tif"
    residential_path = output_dir / "osm_residential.tif"

    with gdal.Open(str(cafe_path)) as cafe:
        assert cafe.GetMetadataItem("LAYOUT", "IMAGE_STRUCTURE") == "COG"
        assert cafe.GetRasterBand(1).GetOverviewCount() > 0
        assert cafe.GetSpatialRef().GetAuthorityCode(None) == "3857"
        transform = cafe.GetGeoTransform()
        assert (transform[1], transform[2], transform[4], transform[5]) == (
            20.0,
            0.0,
            0.0,
            -20.0,
        )
        assert cafe.GetRasterBand(1).GetNoDataValue() == 0
        assert cafe.GetRasterBand(1).DataType == gdal.GDT_Byte
        assert cafe.GetRasterBand(1).GetBlockSize() == [512, 512]
        assert band_value(cafe, -87.650, 41.880) == 1
        col, row = pixel_at(cafe, -87.650, 41.880)
        overview = cafe.GetRasterBand(1).GetOverview(0)
        overview_value = overview.ReadAsArray(col // 2, row // 2, 1, 1)
        assert overview_value is not None
        assert int(overview_value[0][0]) == 1

    with gdal.Open(str(building_path)) as building:
        assert band_value(building, -87.650, 41.883) == 1

    with gdal.Open(str(residential_path)) as residential:
        assert band_value(residential, -87.640, 41.883) == 1


def test_specific_layers_exclude_ambiguous_buildings_and_shops(
    tiny_osm: Path, tmp_path: Path
) -> None:
    output_dir = tmp_path / "overlap"
    result = run_renderer(
        tiny_osm,
        output_dir,
        layers=(
            "osm_ambiguous_buildings,osm_ambiguous_shops,"
            "osm_bakeries,osm_offices,osm_residential"
        ),
    )
    assert result.returncode == 0, result.stderr

    with gdal.Open(str(output_dir / "osm_ambiguous_buildings.tif")) as ambiguous:
        # Only the untagged building=yes polygon is ambiguous.
        assert band_value(ambiguous, -87.650, 41.883) == 1
        assert band_value(ambiguous, -87.640, 41.883) == 0
        assert band_value(ambiguous, -87.630, 41.883) == 0
        assert band_value(ambiguous, -87.620, 41.883) == 0

    with gdal.Open(str(output_dir / "osm_ambiguous_shops.tif")) as shops:
        assert band_value(shops, -87.655, 41.878) == 1
        assert band_value(shops, -87.660, 41.878) == 0

    with gdal.Open(str(output_dir / "osm_bakeries.tif")) as bakeries:
        assert band_value(bakeries, -87.660, 41.878) == 1
        assert band_value(bakeries, -87.620, 41.883) == 1

    with gdal.Open(str(output_dir / "osm_offices.tif")) as offices:
        assert band_value(offices, -87.630, 41.883) == 1

    with gdal.Open(str(output_dir / "osm_residential.tif")) as residential:
        assert band_value(residential, -87.640, 41.883) == 1


def test_skips_empty_layers_and_rejects_unknown_layers(
    tiny_osm: Path, tmp_path: Path
) -> None:
    output_dir = tmp_path / "empty"
    result = run_renderer(tiny_osm, output_dir, layers="osm_water")

    assert result.returncode == 1
    assert "No datasets were rendered" in result.stderr
    assert list(output_dir.glob("*.tif")) == []

    unknown = run_renderer(tiny_osm, tmp_path / "unknown", layers="no_such_layer")
    assert unknown.returncode == 2
    assert "unknown layer" in unknown.stderr
