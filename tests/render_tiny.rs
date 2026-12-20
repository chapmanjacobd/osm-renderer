use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;

const TINY_OSM: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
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
"#;

fn osmium_build_located_pbf(osm: &Path, dir: &Path) -> PathBuf {
    let plain = dir.join("tiny.osm.pbf");
    let located = dir.join("tiny-located.osm.pbf");
    let cat = Command::new("osmium")
        .arg("cat")
        .arg("-O")
        .arg("-o")
        .arg(&plain)
        .arg(osm)
        .output()
        .unwrap();
    assert!(cat.status.success(), "{:?}", cat);
    let add = Command::new("osmium")
        .arg("add-locations-to-ways")
        .arg("-O")
        .arg("-i")
        .arg("flex_mem")
        .arg("-o")
        .arg(&located)
        .arg(&plain)
        .output()
        .unwrap();
    assert!(add.status.success(), "{:?}", add);
    located
}

#[test]
fn streaming_pipeline_matches_in_memory_for_locations_on_ways() {
    let temp = TempDir::new().unwrap();
    let osm = tiny_osm(temp.path());
    let located = osmium_build_located_pbf(&osm, temp.path());
    let output_dir = temp.path().join("streaming");
    let result = Command::new(env!("CARGO_BIN_EXE_osm-renderer"))
        .arg("--pipeline")
        .arg("streaming")
        .arg("--bbox")
        .arg("-87.75,41.80,-87.55,42.00")
        .arg("--resolution")
        .arg("20")
        .arg("--jobs")
        .arg("1")
        .arg("--layers")
        .arg("osm_cafes,osm_ambiguous_buildings,osm_residential")
        .arg(&located)
        .arg(&output_dir)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        band_value(&output_dir.join("osm_cafes.tif"), "-87.650", "41.880"),
        1
    );
    assert_eq!(
        band_value(
            &output_dir.join("osm_ambiguous_buildings.tif"),
            "-87.650",
            "41.883"
        ),
        1
    );
    assert_eq!(
        band_value(&output_dir.join("osm_residential.tif"), "-87.640", "41.883"),
        1
    );
}

#[test]
fn streaming_pipeline_rejects_ways_without_locations() {
    let temp = TempDir::new().unwrap();
    let osm = tiny_osm(temp.path());
    let plain = temp.path().join("plain.pbf");
    let cat = Command::new("osmium")
        .arg("cat")
        .arg("-O")
        .arg("-o")
        .arg(&plain)
        .arg(&osm)
        .output()
        .unwrap();
    assert!(cat.status.success());
    let result = Command::new(env!("CARGO_BIN_EXE_osm-renderer"))
        .arg("--pipeline")
        .arg("streaming")
        .arg("--bbox")
        .arg("-87.75,41.80,-87.55,42.00")
        .arg("--resolution")
        .arg("20")
        .args(["--layers", "osm_residential"])
        .arg(&plain)
        .arg(temp.path().join("out"))
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&result.stderr).contains("LocationsOnWays"));
}

#[test]
fn tiled_streaming_matches_single_extent_across_tile_seams() {
    let temp = TempDir::new().unwrap();
    let osm = tiny_osm(temp.path());
    let located = osmium_build_located_pbf(&osm, temp.path());
    let layers = "osm_cafes,osm_ambiguous_buildings,osm_residential";
    let direct_dir = temp.path().join("direct");
    let direct = Command::new(env!("CARGO_BIN_EXE_osm-renderer"))
        .arg("--pipeline")
        .arg("streaming")
        .arg("--bbox")
        .arg("-87.75,41.80,-87.55,42.00")
        .arg("--resolution")
        .arg("20")
        .arg("--jobs")
        .arg("2")
        .arg("--score")
        .arg("--score-connectivity")
        .arg("8")
        .arg("--layers")
        .arg(layers)
        .arg(&located)
        .arg(&direct_dir)
        .output()
        .unwrap();
    assert!(
        direct.status.success(),
        "{}",
        String::from_utf8_lossy(&direct.stderr)
    );
    let tiled_dir = temp.path().join("tiled");
    let tiled = Command::new(env!("CARGO_BIN_EXE_osm-renderer"))
        .arg("--pipeline")
        .arg("streaming")
        .arg("--bbox")
        .arg("-87.75,41.80,-87.55,42.00")
        .arg("--resolution")
        .arg("20")
        .arg("--jobs")
        .arg("2")
        .arg("--tile-size")
        .arg("512")
        .arg("--halo-cells")
        .arg("1")
        .arg("--score")
        .arg("--score-connectivity")
        .arg("8")
        .arg("--layers")
        .arg(layers)
        .arg(&located)
        .arg(&tiled_dir)
        .output()
        .unwrap();
    assert!(
        tiled.status.success(),
        "{}",
        String::from_utf8_lossy(&tiled.stderr)
    );
    let compare = Command::new("python3")
        .arg("-c")
        .arg(
            r#"
import sys
from pathlib import Path
from osgeo import gdal
import numpy as np
gdal.UseExceptions()
direct_dir, tiled_dir = Path(sys.argv[1]), Path(sys.argv[2])
tile_size, halo = 512, 1
for direct_path in sorted(direct_dir.glob("*.tif")):
    layer = direct_path.stem
    with gdal.Open(str(direct_path)) as source:
        expected = source.ReadAsArray()
        width, height = source.RasterXSize, source.RasterYSize
    actual = np.zeros((height, width), dtype=expected.dtype)
    columns = (width + tile_size - 1) // tile_size
    rows = (height + tile_size - 1) // tile_size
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
            tile_path = tiled_dir / f"x{column:04d}_y{row:04d}" / f"{layer}.tif"
            if not tile_path.is_file():
                continue
            with gdal.Open(str(tile_path)) as tile:
                data = tile.ReadAsArray(x0 - rx0, ry1 - y1, x1 - x0, y1 - y0)
            actual[height - y1:height - y0, x0:x1] = data
    if not np.array_equal(actual, expected):
        raise SystemExit(f"tile mosaics differ for {layer}")
"#,
        )
        .arg(&direct_dir)
        .arg(&tiled_dir)
        .output()
        .unwrap();
    assert!(
        compare.status.success(),
        "{}",
        String::from_utf8_lossy(&compare.stderr)
    );
}

#[test]
fn streaming_pipeline_accepts_point_only_layer_with_locations_on_ways() {
    let temp = TempDir::new().unwrap();
    let osm = tiny_osm(temp.path());
    let located = osmium_build_located_pbf(&osm, temp.path());
    let output_dir = temp.path().join("point-only");
    let result = Command::new(env!("CARGO_BIN_EXE_osm-renderer"))
        .arg("--pipeline")
        .arg("streaming")
        .arg("--bbox")
        .arg("-87.75,41.80,-87.55,42.00")
        .arg("--resolution")
        .arg("20")
        .arg("--jobs")
        .arg("1")
        .args(["--layers", "osm_cafes"])
        .arg(&located)
        .arg(&output_dir)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        band_value(&output_dir.join("osm_cafes.tif"), "-87.650", "41.880"),
        1
    );
}

const RELATION_OSM: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6" generator="test">
  <node id="101" lat="41.870" lon="-87.640"/>
  <node id="102" lat="41.870" lon="-87.620"/>
  <node id="103" lat="41.880" lon="-87.620"/>
  <node id="104" lat="41.880" lon="-87.640"/>
  <way id="201">
    <nd ref="101"/><nd ref="102"/><nd ref="103"/>
  </way>
  <way id="202">
    <nd ref="103"/><nd ref="104"/><nd ref="101"/>
  </way>
  <relation id="301">
    <member type="way" ref="201" role="outer"/>
    <member type="way" ref="202" role="outer"/>
    <tag k="type" v="multipolygon"/>
    <tag k="landuse" v="residential"/>
  </relation>
</osm>
"#;

#[test]
fn relation_multipolygons_render_through_in_memory_and_tiled_streaming() {
    let temp = TempDir::new().unwrap();
    let osm = temp.path().join("relation.osm");
    fs::write(&osm, RELATION_OSM).unwrap();
    let located = osmium_build_located_pbf(&osm, temp.path());

    let in_memory_dir = temp.path().join("in-memory");
    let in_memory = Command::new(env!("CARGO_BIN_EXE_osm-renderer"))
        .arg("--bbox")
        .arg("-87.75,41.80,-87.55,42.00")
        .arg("--resolution")
        .arg("20")
        .arg("--jobs")
        .arg("1")
        .arg("--layers")
        .arg("osm_residential")
        .arg(&osm)
        .arg(&in_memory_dir)
        .output()
        .unwrap();
    assert!(
        in_memory.status.success(),
        "{}",
        String::from_utf8_lossy(&in_memory.stderr)
    );
    assert!(
        band_value(
            &in_memory_dir.join("osm_residential.tif"),
            "-87.630",
            "41.875"
        ) > 0
    );

    let tiled_dir = temp.path().join("tiled-streaming");
    let tiled = Command::new(env!("CARGO_BIN_EXE_osm-renderer"))
        .arg("--pipeline")
        .arg("streaming")
        .arg("--bbox")
        .arg("-87.75,41.80,-87.55,42.00")
        .arg("--resolution")
        .arg("20")
        .arg("--jobs")
        .arg("1")
        .arg("--tile-size")
        .arg("2048")
        .arg("--layers")
        .arg("osm_residential")
        .arg(&located)
        .arg(&tiled_dir)
        .output()
        .unwrap();
    assert!(
        tiled.status.success(),
        "{}",
        String::from_utf8_lossy(&tiled.stderr)
    );
    let tile = tiled_dir.join("x0000_y0000").join("osm_residential.tif");
    assert!(
        band_value(&tile, "-87.630", "41.875") > 0,
        "{}",
        String::from_utf8_lossy(&tiled.stderr)
    );
}

fn tiny_osm(dir: &Path) -> PathBuf {
    let path = dir.join("tiny.osm");
    fs::write(&path, TINY_OSM).unwrap();
    path
}

fn run_renderer(osm: &Path, output_dir: &Path, layers: Option<&str>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_osm-renderer"));
    command
        .arg("--bbox")
        .arg("-87.75,41.80,-87.55,42.00")
        .arg("--resolution")
        .arg("20")
        .arg("--jobs")
        .arg("1")
        .arg(osm)
        .arg(output_dir);
    if let Some(layers) = layers {
        command.arg("--layers").arg(layers);
    }
    command.output().unwrap()
}

fn band_value(path: &Path, lon: &str, lat: &str) -> i32 {
    let output = Command::new("gdallocationinfo")
        .arg("-valonly")
        .arg("-wgs84")
        .arg(path)
        .arg(lon)
        .arg(lat)
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output);
    String::from_utf8_lossy(&output.stdout).trim().parse().unwrap()
}

fn band_value_f64(path: &Path, lon: &str, lat: &str) -> f64 {
    let output = Command::new("gdallocationinfo")
        .arg("-valonly")
        .arg("-wgs84")
        .arg(path)
        .arg(lon)
        .arg(lat)
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output);
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .unwrap()
}

fn file_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    names
}

#[test]
fn renders_projected_cogs_preserving_feature_pixels() {
    let temp = TempDir::new().unwrap();
    let osm = tiny_osm(temp.path());
    let output_dir = temp.path().join("out");
    let result = run_renderer(
        &osm,
        &output_dir,
        Some("osm_cafes,osm_ambiguous_buildings,osm_residential"),
    );
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        file_names(&output_dir),
        vec![
            "osm_ambiguous_buildings.tif",
            "osm_cafes.tif",
            "osm_residential.tif"
        ]
    );
    let cafe = output_dir.join("osm_cafes.tif");
    let info = Command::new("gdalinfo")
        .arg("-json")
        .arg(&cafe)
        .output()
        .unwrap();
    assert!(info.status.success());
    let info_json: serde_json::Value =
        serde_json::from_slice(&info.stdout).expect("parse gdalinfo json");
    assert_eq!(info_json["metadata"]["IMAGE_STRUCTURE"]["LAYOUT"], "COG");
    assert!(info_json["coordinateSystem"]["wkt"]
        .as_str()
        .unwrap()
        .contains("EPSG\",3857"));
    assert_eq!(info_json["bands"][0]["block"], serde_json::json!([512, 512]));
    assert!(info_json["bands"][0]["overviews"]
        .as_array()
        .is_some_and(|overviews| !overviews.is_empty()));
    assert_eq!(info_json["bands"][0]["noDataValue"], 0);
    assert_eq!(band_value(&cafe, "-87.650", "41.880"), 1);
    assert_eq!(
        band_value(&output_dir.join("osm_ambiguous_buildings.tif"), "-87.650", "41.883"),
        1
    );
    assert_eq!(
        band_value(&output_dir.join("osm_residential.tif"), "-87.640", "41.883"),
        1
    );
}

#[test]
fn specific_layers_exclude_ambiguous_buildings_and_shops() {
    let temp = TempDir::new().unwrap();
    let osm = tiny_osm(temp.path());
    let output_dir = temp.path().join("overlap");
    let result = run_renderer(
        &osm,
        &output_dir,
        Some(
            "osm_ambiguous_buildings,osm_ambiguous_shops,\
             osm_bakeries,osm_offices,osm_residential",
        ),
    );
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let ambiguous = output_dir.join("osm_ambiguous_buildings.tif");
    assert_eq!(band_value(&ambiguous, "-87.650", "41.883"), 1);
    assert_eq!(band_value(&ambiguous, "-87.640", "41.883"), 0);
    assert_eq!(band_value(&ambiguous, "-87.630", "41.883"), 0);
    assert_eq!(band_value(&ambiguous, "-87.620", "41.883"), 0);
    let shops = output_dir.join("osm_ambiguous_shops.tif");
    assert_eq!(band_value(&shops, "-87.655", "41.878"), 1);
    assert_eq!(band_value(&shops, "-87.660", "41.878"), 0);
    let bakeries = output_dir.join("osm_bakeries.tif");
    assert_eq!(band_value(&bakeries, "-87.660", "41.878"), 1);
    assert_eq!(band_value(&bakeries, "-87.620", "41.883"), 1);
    assert_eq!(
        band_value(&output_dir.join("osm_offices.tif"), "-87.630", "41.883"),
        1
    );
    assert_eq!(
        band_value(&output_dir.join("osm_residential.tif"), "-87.640", "41.883"),
        1
    );
}

#[test]
fn density_float_mode_smooths_counts_into_float_cog() {
    let temp = TempDir::new().unwrap();
    let osm = tiny_osm(temp.path());
    let raw_dir = temp.path().join("raw");
    let result = run_renderer(&osm, &raw_dir, Some("osm_cafes"));
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );

    let density_dir = temp.path().join("density");
    let result = Command::new(env!("CARGO_BIN_EXE_osm-renderer"))
        .arg("--bbox")
        .arg("-87.75,41.80,-87.55,42.00")
        .arg("--resolution")
        .arg("20")
        .arg("--jobs")
        .arg("1")
        .arg("--layers")
        .arg("osm_cafes")
        .arg("--density")
        .arg("--density-float")
        .arg(&osm)
        .arg(&density_dir)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );

    let raw = raw_dir.join("osm_cafes.tif");
    let density = density_dir.join("osm_cafes.tif");
    assert_eq!(band_value(&raw, "-87.650", "41.880"), 1);
    let center = band_value_f64(&density, "-87.650", "41.880");
    assert!((center - 0.159_154_9).abs() < 1e-4, "{center}");

    let info = Command::new("gdalinfo")
        .arg("-json")
        .arg(&density)
        .output()
        .unwrap();
    assert!(info.status.success());
    let info_json: serde_json::Value =
        serde_json::from_slice(&info.stdout).expect("parse gdalinfo json");
    assert_eq!(info_json["metadata"]["IMAGE_STRUCTURE"]["LAYOUT"], "COG");
    assert_eq!(info_json["bands"][0]["type"], "Float32");
    assert_eq!(info_json["bands"][0]["noDataValue"].as_f64(), Some(0.0));
    assert!(info_json["bands"][0]["overviews"]
        .as_array()
        .is_some_and(|overviews| !overviews.is_empty()));
}

#[test]
fn score_float_mode_keeps_source_score_and_halo() {
    let temp = TempDir::new().unwrap();
    let osm = tiny_osm(temp.path());
    let score_dir = temp.path().join("score");
    let result = Command::new(env!("CARGO_BIN_EXE_osm-renderer"))
        .arg("--bbox")
        .arg("-87.75,41.80,-87.55,42.00")
        .arg("--resolution")
        .arg("20")
        .arg("--jobs")
        .arg("1")
        .arg("--layers")
        .arg("osm_cafes")
        .arg("--score")
        .arg("--score-float")
        .arg(&osm)
        .arg(&score_dir)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );

    let score = score_dir.join("osm_cafes.tif");
    let center = band_value_f64(&score, "-87.650", "41.880");
    assert!((center - 1.0).abs() < 1e-4, "{center}");
    let info = Command::new("gdalinfo")
        .arg("-json")
        .arg(&score)
        .output()
        .unwrap();
    assert!(info.status.success());
    let info_json: serde_json::Value =
        serde_json::from_slice(&info.stdout).expect("parse gdalinfo json");
    assert_eq!(info_json["metadata"]["IMAGE_STRUCTURE"]["LAYOUT"], "COG");
    assert_eq!(info_json["bands"][0]["type"], "Float32");
}

#[test]
fn score_connectivity_mode_uses_connected_neighbors() {
    let temp = TempDir::new().unwrap();
    let osm = tiny_osm(temp.path());
    let score_dir = temp.path().join("score8");
    let result = Command::new(env!("CARGO_BIN_EXE_osm-renderer"))
        .arg("--bbox")
        .arg("-87.75,41.80,-87.55,42.00")
        .arg("--resolution")
        .arg("20")
        .arg("--jobs")
        .arg("1")
        .arg("--layers")
        .arg("osm_cafes")
        .arg("--score")
        .arg("--score-float")
        .arg("--score-connectivity")
        .arg("8")
        .arg(&osm)
        .arg(&score_dir)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let score = score_dir.join("osm_cafes.tif");
    assert!((band_value_f64(&score, "-87.650", "41.880") - 1.0).abs() < 1e-4);
}

#[test]
fn score_connectivity_16_is_rejected() {
    let temp = TempDir::new().unwrap();
    let osm = tiny_osm(temp.path());
    let result = Command::new(env!("CARGO_BIN_EXE_osm-renderer"))
        .arg("--bbox")
        .arg("-87.75,41.80,-87.55,42.00")
        .arg("--resolution")
        .arg("20")
        .arg("--score")
        .arg("--score-connectivity")
        .arg("16")
        .arg(&osm)
        .arg(temp.path().join("out"))
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
}

#[test]
fn density_sigma_requires_density_mode() {
    let temp = TempDir::new().unwrap();
    let osm = tiny_osm(temp.path());
    let result = Command::new(env!("CARGO_BIN_EXE_osm-renderer"))
        .arg("--bbox")
        .arg("-87.75,41.80,-87.55,42.00")
        .arg("--resolution")
        .arg("20")
        .arg("--density-sigma-m")
        .arg("40")
        .arg(&osm)
        .arg(temp.path().join("out"))
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("require --density"));
}

#[test]
fn skips_empty_layers_and_rejects_unknown_layers() {
    let temp = TempDir::new().unwrap();
    let osm = tiny_osm(temp.path());
    let output_dir = temp.path().join("empty");
    let result = run_renderer(&osm, &output_dir, Some("osm_water"));
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&result.stderr).contains("No datasets were rendered"));
    assert!(file_names(&output_dir).is_empty());

    let unknown = run_renderer(&osm, &temp.path().join("unknown"), Some("no_such_layer"));
    assert_eq!(unknown.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("unknown layer"));
}
