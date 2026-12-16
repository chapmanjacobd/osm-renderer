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


const OPTION_TEST_OSM: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6" generator="test">
  <node id="1" lat="41.880" lon="-87.650"><tag k="amenity" v="cafe"/></node>
  <node id="2" lat="41.882" lon="-87.640"/>
  <node id="3" lat="41.882" lon="-87.638"/>
  <node id="4" lat="41.884" lon="-87.640"/>
  <way id="10">
    <nd ref="2"/><nd ref="3"/><nd ref="4"/><nd ref="2"/>
    <tag k="building" v="house"/>
  </way>
  <node id="5" lat="41.860" lon="-87.680"/>
  <node id="6" lat="41.860" lon="-87.6797"/>
  <node id="7" lat="41.8602" lon="-87.6797"/>
  <node id="8" lat="41.8602" lon="-87.680"/>
  <way id="11">
    <nd ref="5"/><nd ref="6"/><nd ref="7"/><nd ref="8"/><nd ref="5"/>
    <tag k="building" v="house"/>
  </way>
  <node id="9" lat="41.840" lon="-87.680"/>
  <node id="10" lat="41.840" lon="-87.676"/>
  <node id="11" lat="41.844" lon="-87.676"/>
  <node id="12" lat="41.844" lon="-87.680"/>
  <way id="12">
    <nd ref="9"/><nd ref="10"/><nd ref="11"/><nd ref="12"/><nd ref="9"/>
    <tag k="building" v="house"/>
  </way>
  <node id="13" lat="41.820" lon="-87.660"/>
  <node id="14" lat="41.820" lon="-87.659"/>
  <way id="13">
    <nd ref="13"/><nd ref="14"/>
    <tag k="railway" v="rail"/>
  </way>
  <node id="15" lat="41.810" lon="-87.660"/>
  <node id="16" lat="41.810" lon="-87.640"/>
  <way id="14">
    <nd ref="15"/><nd ref="16"/>
    <tag k="railway" v="rail"/>
  </way>
</osm>
"#;

fn option_osm(dir: &Path) -> PathBuf {
    let path = dir.join("options.osm");
    fs::write(&path, OPTION_TEST_OSM).unwrap();
    path
}

fn tiny_osm(dir: &Path) -> PathBuf {
    let path = dir.join("tiny.osm");
    fs::write(&path, TINY_OSM).unwrap();
    path
}

fn run_renderer(osm: &Path, output_dir: &Path, layers: Option<&str>) -> Output {
    run_renderer_with_args(osm, output_dir, layers, &[])
}

fn run_renderer_with_args(
    osm: &Path,
    output_dir: &Path,
    layers: Option<&str>,
    extra: &[&str],
) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_osm-renderer"));
    command
        .arg("--bbox")
        .arg("-87.75,41.80,-87.55,42.00")
        .arg("--resolution")
        .arg("20")
        .arg("--jobs")
        .arg("1");
    if let Some(layers) = layers {
        command.arg("--layers").arg(layers);
    }
    command.args(extra);
    command.arg(osm).arg(output_dir);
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

#[test]
fn bbox_prerender_replaces_geometry_with_full_bounding_box() {
    let temp = TempDir::new().unwrap();
    let osm = option_osm(temp.path());
    let exact_dir = temp.path().join("exact");
    let exact = run_renderer(&osm, &exact_dir, Some("osm_residential"));
    assert!(
        exact.status.success(),
        "{}",
        String::from_utf8_lossy(&exact.stderr)
    );
    let exact_path = exact_dir.join("osm_residential.tif");
    assert_eq!(band_value(&exact_path, "-87.63933", "41.88267"), 1);
    assert_eq!(band_value(&exact_path, "-87.63848", "41.88364"), 0);

    let bbox_dir = temp.path().join("bbox");
    let bbox = run_renderer_with_args(
        &osm,
        &bbox_dir,
        Some("osm_residential"),
        &["--pre-render", "bbox"],
    );
    assert!(
        bbox.status.success(),
        "{}",
        String::from_utf8_lossy(&bbox.stderr)
    );
    let bbox_path = bbox_dir.join("osm_residential.tif");
    assert_eq!(band_value(&bbox_path, "-87.63933", "41.88267"), 1);
    assert_eq!(band_value(&bbox_path, "-87.63848", "41.88364"), 1);
}

#[test]
fn filters_out_features_above_area_and_length_thresholds() {
    let temp = TempDir::new().unwrap();
    let osm = option_osm(temp.path());
    let output_dir = temp.path().join("filtered");
    let result = run_renderer_with_args(
        &osm,
        &output_dir,
        Some("osm_residential,osm_trains"),
        &[
            "--max-area-m2",
            "10000",
            "--max-length-m",
            "500",
        ],
    );
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let residential = output_dir.join("osm_residential.tif");
    assert_eq!(band_value(&residential, "-87.67985", "41.8601"), 1);
    assert_eq!(band_value(&residential, "-87.678", "41.842"), 0);
    let trains = output_dir.join("osm_trains.tif");
    assert_eq!(band_value(&trains, "-87.6595", "41.820"), 1);
    assert_eq!(band_value(&trains, "-87.650", "41.810"), 0);
}

#[test]
fn buffers_feature_footprints_in_metres_or_pixels() {
    let temp = TempDir::new().unwrap();
    let osm = option_osm(temp.path());
    let plain_dir = temp.path().join("plain");
    let plain = run_renderer(&osm, &plain_dir, Some("osm_cafes"));
    assert!(
        plain.status.success(),
        "{}",
        String::from_utf8_lossy(&plain.stderr)
    );
    assert_eq!(
        band_value(&plain_dir.join("osm_cafes.tif"), "-87.6504", "41.880"),
        0
    );

    let metres_dir = temp.path().join("buffer-metres");
    let metres = run_renderer_with_args(
        &osm,
        &metres_dir,
        Some("osm_cafes"),
        &["--buffer-m", "25"],
    );
    assert!(
        metres.status.success(),
        "{}",
        String::from_utf8_lossy(&metres.stderr)
    );
    let metres_path = metres_dir.join("osm_cafes.tif");
    assert_eq!(band_value(&metres_path, "-87.6504", "41.880"), 1);
    assert_eq!(band_value(&metres_path, "-87.660", "41.880"), 0);

    let pixels_dir = temp.path().join("buffer-pixels");
    let pixels = run_renderer_with_args(
        &osm,
        &pixels_dir,
        Some("osm_cafes"),
        &["--buffer-pixels", "2"],
    );
    assert!(
        pixels.status.success(),
        "{}",
        String::from_utf8_lossy(&pixels.stderr)
    );
    assert_eq!(
        band_value(&pixels_dir.join("osm_cafes.tif"), "-87.6504", "41.880"),
        1
    );
}
