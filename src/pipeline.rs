use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{anyhow, bail, Context, Result};
use rayon::prelude::*;

use crate::catalog::Catalog;
use crate::geo::{extent_for, project, Extent};
use crate::osm::{read_elements, MemberType, OsmHandler, RelationMember, TagPairs};
use crate::raster::{
    mark_line, mark_point, mark_polygon, FeatureMarks, SparseRaster,
};
use crate::tiff_writer::write_cog_source;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum PipelineMode {
    /// All node coordinates in memory, single-extract spool (legacy path)
    InMemory,
    /// Use LocationsOnWays from a preprocessed PBF and skip the node index
    Streaming,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum PreRenderStrategy {
    /// Rasterize the original geometry
    Exact,
    /// Replace each line or polygon with its full axis-aligned bounding box
    Bbox,
}

pub struct RenderOptions {
    pub osm_input: PathBuf,
    pub output_dir: PathBuf,
    pub bbox: (f64, f64, f64, f64),
    pub resolution: f64,
    pub layers: Option<String>,
    pub jobs: usize,
    pub work_dir: Option<PathBuf>,
    pub keep_work: bool,
    pub verbose: u8,
    pub pipeline: PipelineMode,
    pub pre_render: PreRenderStrategy,
    pub buffer_m: Option<f64>,
    pub buffer_pixels: Option<u32>,
    pub max_area_m2: Option<f64>,
    pub max_length_m: Option<f64>,
}

#[derive(Debug, Default)]
pub struct RenderSummary {
    pub rendered: usize,
    pub skipped: usize,
}

#[derive(Debug, Clone)]
enum Geometry {
    Point((f64, f64)),
    Line(Vec<(f64, f64)>),
    Polygon(Vec<Vec<(f64, f64)>>),
}

impl Geometry {
    fn area(&self) -> f64 {
        let Geometry::Polygon(rings) = self else {
            return 0.0;
        };
        rings
            .iter()
            .filter(|ring| ring.len() >= 3)
            .map(|ring| {
                let mut twice_area = 0.0f64;
                for index in 0..ring.len() {
                    let (x1, y1) = ring[index];
                    let (x2, y2) = ring[(index + 1) % ring.len()];
                    twice_area += x1 * y2 - x2 * y1;
                }
                twice_area.abs() * 0.5
            })
            .sum()
    }

    fn length(&self) -> f64 {
        let Geometry::Line(points) = self else {
            return 0.0;
        };
        points
            .windows(2)
            .map(|pair| {
                let dx = pair[1].0 - pair[0].0;
                let dy = pair[1].1 - pair[0].1;
                (dx * dx + dy * dy).sqrt()
            })
            .sum()
    }

    fn to_bbox(&self) -> Geometry {
        let points: Vec<(f64, f64)> = match self {
            Geometry::Point(point) => return Geometry::Point(*point),
            Geometry::Line(points) => points.clone(),
            Geometry::Polygon(rings) => rings.iter().flatten().copied().collect(),
        };
        let Some(&first) = points.first() else {
            return self.clone();
        };
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (first.0, first.1, first.0, first.1);
        for &(x, y) in &points[1..] {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        if min_x == max_x && min_y == max_y {
            Geometry::Point((min_x, min_y))
        } else if min_x == max_x || min_y == max_y {
            Geometry::Line(vec![(min_x, min_y), (max_x, max_y)])
        } else {
            Geometry::Polygon(vec![vec![
                (min_x, min_y),
                (max_x, min_y),
                (max_x, max_y),
                (min_x, max_y),
                (min_x, min_y),
            ]])
        }
    }

    fn write_to<W: Write>(&self, writer: &mut W) -> std::io::Result<()> {
        match self {
            Geometry::Point((x, y)) => {
                writer.write_all(&[0u8])?;
                writer.write_all(&x.to_le_bytes())?;
                writer.write_all(&y.to_le_bytes())?;
            }
            Geometry::Line(points) => {
                writer.write_all(&[1u8])?;
                writer.write_all(&(points.len() as u32).to_le_bytes())?;
                for &(x, y) in points {
                    writer.write_all(&x.to_le_bytes())?;
                    writer.write_all(&y.to_le_bytes())?;
                }
            }
            Geometry::Polygon(rings) => {
                writer.write_all(&[2u8])?;
                writer.write_all(&(rings.len() as u32).to_le_bytes())?;
                for ring in rings {
                    writer.write_all(&(ring.len() as u32).to_le_bytes())?;
                    for &(x, y) in ring {
                        writer.write_all(&x.to_le_bytes())?;
                        writer.write_all(&y.to_le_bytes())?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn read_geometry<R: Read>(reader: &mut R) -> std::io::Result<Option<Geometry>> {
    let mut kind = [0u8; 1];
    match reader.read_exact(&mut kind) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let read_f64 = |reader: &mut R| -> std::io::Result<f64> {
        let mut bytes = [0u8; 8];
        reader.read_exact(&mut bytes)?;
        Ok(f64::from_le_bytes(bytes))
    };
    let read_u32 = |reader: &mut R| -> std::io::Result<u32> {
        let mut bytes = [0u8; 4];
        reader.read_exact(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    };
    let geometry = match kind[0] {
        0 => Geometry::Point((read_f64(reader)?, read_f64(reader)?)),
        1 => {
            let count = read_u32(reader)? as usize;
            let mut points = Vec::with_capacity(count);
            for _ in 0..count {
                points.push((read_f64(reader)?, read_f64(reader)?));
            }
            Geometry::Line(points)
        }
        2 => {
            let ring_count = read_u32(reader)? as usize;
            let mut rings = Vec::with_capacity(ring_count);
            for _ in 0..ring_count {
                let count = read_u32(reader)? as usize;
                let mut ring = Vec::with_capacity(count);
                for _ in 0..count {
                    ring.push((read_f64(reader)?, read_f64(reader)?));
                }
                rings.push(ring);
            }
            Geometry::Polygon(rings)
        }
        other => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("invalid geometry kind {other}"),
            ));
        }
    };
    Ok(Some(geometry))
}

#[derive(Debug, Clone)]
struct WayData {
    refs: Vec<i64>,
    points: Vec<(f64, f64)>,
    polygon: bool,
}

#[derive(Debug, Clone)]
struct RelationRecord {
    members: Vec<RelationMember>,
    layers: Vec<usize>,
    is_multipolygon: bool,
}

struct RelationCollector<'a> {
    catalog: &'a Catalog,
    selected: &'a [bool],
    relations: Vec<RelationRecord>,
    needed_way_ids: HashSet<i64>,
    multipolygon_way_ids: HashSet<i64>,
    needed_node_ids: HashSet<i64>,
}

impl<'a> OsmHandler for RelationCollector<'a> {
    fn on_node(&mut self, _id: i64, _lon: f64, _lat: f64, _tags: TagPairs) -> Result<()> {
        Ok(())
    }

    fn on_way(
        &mut self,
        _id: i64,
        _refs: Vec<i64>,
        _locations: Option<Vec<(f64, f64)>>,
        _tags: TagPairs,
    ) -> Result<()> {
        Ok(())
    }

    fn on_relation(
        &mut self,
        _id: i64,
        members: Vec<RelationMember>,
        tags: TagPairs,
    ) -> Result<()> {
        if tags.is_empty() || members.is_empty() {
            return Ok(());
        }
        let normalized = self
            .catalog
            .normalize_tags(tags.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        if normalized.is_empty() {
            return Ok(());
        }
        let layers: Vec<usize> = self
            .catalog
            .matching_layers(&normalized)
            .into_iter()
            .filter(|&index| self.selected[index])
            .collect();
        if layers.is_empty() {
            return Ok(());
        }
        let relation_type = tags
            .iter()
            .find(|(key, _)| key == "type")
            .map(|(_, value)| value.as_str())
            .unwrap_or("");
        let is_multipolygon = relation_type == "multipolygon" || relation_type == "boundary";
        for member in &members {
            if member.member_type == MemberType::Way {
                self.needed_way_ids.insert(member.id);
                if is_multipolygon {
                    self.multipolygon_way_ids.insert(member.id);
                }
            } else if member.member_type == MemberType::Node {
                self.needed_node_ids.insert(member.id);
            }
        }
        self.relations.push(RelationRecord {
            members,
            layers,
            is_multipolygon,
        });
        Ok(())
    }
}

struct Spooler {
    writers: HashMap<usize, BufWriter<File>>,
}

impl Spooler {
    fn new(layer_indices: &[usize], dir: &Path) -> Result<Self> {
        let mut writers = HashMap::new();
        for &index in layer_indices {
            let path = dir.join(format!("{index}.geom"));
            let file = File::create(&path).with_context(|| format!("create {}", path.display()))?;
            writers.insert(index, BufWriter::new(file));
        }
        Ok(Self { writers })
    }

    fn write(&mut self, layer_index: usize, geometry: &Geometry) -> Result<()> {
        if let Some(writer) = self.writers.get_mut(&layer_index) {
            geometry.write_to(writer)?;
        }
        Ok(())
    }

    fn flush(mut self) -> Result<()> {
        for writer in self.writers.values_mut() {
            writer.flush()?;
        }
        Ok(())
    }
}

struct SpoolHandler<'a> {
    catalog: &'a Catalog,
    selected: &'a [bool],
    extent: Extent,
    node_coords: HashMap<i64, (f64, f64)>,
    spooler: Spooler,
    verbose: u8,
    needed_way_ids: &'a HashSet<i64>,
    multipolygon_way_ids: &'a HashSet<i64>,
    needed_node_ids: &'a HashSet<i64>,
    relation_ways: HashMap<i64, WayData>,
    relations: &'a [RelationRecord],
    streaming: bool,
    located_ways: usize,
    pre_render: PreRenderStrategy,
    max_area_m2: Option<f64>,
    max_length_m: Option<f64>,
}

impl<'a> OsmHandler for SpoolHandler<'a> {
    fn on_node(
        &mut self,
        id: i64,
        lon: f64,
        lat: f64,
        tags: TagPairs,
    ) -> Result<()> {
        let projected = project(lon, lat);
        if !self.streaming || self.needed_node_ids.contains(&id) {
            self.node_coords.insert(id, projected);
        }
        if tags.is_empty() {
            return Ok(());
        }
        if !self.extent_contains(projected) {
            return Ok(());
        }
        let normalized = self
            .catalog
            .normalize_tags(tags.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        if normalized.is_empty() {
            return Ok(());
        }
        let geometry = Geometry::Point(projected);
        let Some(geometry) = self.prepare_geometry(geometry) else {
            return Ok(());
        };
        for indices in self.catalog.matching_layers(&normalized) {
            if self.selected[indices] {
                self.spooler.write(indices, &geometry)?;
            }
        }
        Ok(())
    }

    fn on_way(
        &mut self,
        id: i64,
        refs: Vec<i64>,
        locations: Option<Vec<(f64, f64)>>,
        tags: TagPairs,
    ) -> Result<()> {
        if refs.is_empty() {
            return Ok(());
        }
        let normalized = if tags.is_empty() {
            crate::catalog::Tags::default()
        } else {
            self.catalog
                .normalize_tags(tags.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        };
        let matches = if normalized.is_empty() {
            Vec::new()
        } else {
            self.catalog.matching_layers(&normalized)
        };
        let needed_for_relation = self.needed_way_ids.contains(&id);
        let needed_for_layer = matches.iter().any(|&index| self.selected[index]);
        if !needed_for_relation && !needed_for_layer {
            return Ok(());
        }
        let points: Vec<(f64, f64)> = if self.streaming {
            let Some(locations) = locations else {
                bail!(
                    "streaming pipeline requires LocationsOnWays; run osmium add-locations-to-ways first"
                );
            };
            self.located_ways += 1;
            locations
                .into_iter()
                .map(|(lon, lat)| project(lon, lat))
                .collect()
        } else {
            let mut points = Vec::with_capacity(refs.len());
            for reference in &refs {
                if let Some(&coordinate) = self.node_coords.get(reference) {
                    points.push(coordinate);
                }
            }
            points
        };
        if points.len() < 2 {
            if self.verbose > 1 {
                eprintln!("DEBUG: skipping way {} with unresolved nodes", id);
            }
            return Ok(());
        }
        let polygon = is_closed_way(&refs) && is_polygon_way(&normalized);
        if needed_for_relation {
            self.relation_ways.insert(
                id,
                WayData {
                    refs: refs.clone(),
                    points: points.clone(),
                    polygon,
                },
            );
        }
        if !needed_for_layer || self.multipolygon_way_ids.contains(&id) {
            return Ok(());
        }
        let geometry = if polygon {
            Geometry::Polygon(vec![points])
        } else {
            Geometry::Line(points)
        };
        let Some(geometry) = self.prepare_geometry(geometry) else {
            return Ok(());
        };
        for indices in matches {
            if self.selected[indices] {
                self.spooler.write(indices, &geometry)?;
            }
        }
        Ok(())
    }

    fn on_relation(
        &mut self,
        _id: i64,
        _members: Vec<RelationMember>,
        _tags: TagPairs,
    ) -> Result<()> {
        Ok(())
    }
}

impl<'a> SpoolHandler<'a> {
    fn prepare_geometry(&self, geometry: Geometry) -> Option<Geometry> {
        match &geometry {
            Geometry::Polygon(_) => {
                if self
                    .max_area_m2
                    .is_some_and(|max_area| geometry.area() >= max_area)
                {
                    return None;
                }
            }
            Geometry::Line(_) => {
                if self
                    .max_length_m
                    .is_some_and(|max_length| geometry.length() >= max_length)
                {
                    return None;
                }
            }
            Geometry::Point(_) => {}
        }
        Some(match self.pre_render {
            PreRenderStrategy::Exact => geometry,
            PreRenderStrategy::Bbox => geometry.to_bbox(),
        })
    }

    fn extent_contains(&self, point: (f64, f64)) -> bool {
        point.0 >= self.extent.min_x
            && point.0 <= self.extent.max_x
            && point.1 >= self.extent.min_y
            && point.1 <= self.extent.max_y
    }

    fn spool_relations(&mut self) -> Result<()> {
        for relation in self.relations {
            if relation.is_multipolygon {
                let rings = assemble_rings(&relation.members, &self.relation_ways);
                if !rings.is_empty() {
                    let geometry = Geometry::Polygon(rings);
                    if let Some(geometry) = self.prepare_geometry(geometry) {
                        for &layer_index in &relation.layers {
                            self.spooler.write(layer_index, &geometry)?;
                        }
                    }
                } else if self.verbose > 1 {
                    eprintln!("DEBUG: skipping multipolygon relation without closed rings");
                }
                continue;
            }
            for member in &relation.members {
                let geometry = match member.member_type {
                    MemberType::Node => self
                        .node_coords
                        .get(&member.id)
                        .map(|&point| Geometry::Point(point)),
                    MemberType::Way => self.relation_ways.get(&member.id).map(|way| {
                        if way.polygon {
                            Geometry::Polygon(vec![way.points.clone()])
                        } else {
                            Geometry::Line(way.points.clone())
                        }
                    }),
                    MemberType::Relation => None,
                };
                if let Some(geometry) = geometry.and_then(|geometry| self.prepare_geometry(geometry))
                {
                    for &layer_index in &relation.layers {
                        self.spooler.write(layer_index, &geometry)?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn assemble_rings(
    members: &[RelationMember],
    ways: &HashMap<i64, WayData>,
) -> Vec<Vec<(f64, f64)>> {
    let mut remaining: Vec<WayData> = members
        .iter()
        .filter(|member| member.member_type == MemberType::Way)
        .filter_map(|member| ways.get(&member.id).cloned())
        .collect();
    let mut rings = Vec::new();
    while let Some(mut current) = remaining.pop() {
        loop {
            if current.refs.len() >= 2 && current.refs.first() == current.refs.last() {
                break;
            }
            let Some(tail) = current.refs.last().copied() else {
                break;
            };
            let position = remaining.iter().position(|candidate| {
                candidate.refs.first() == Some(&tail) || candidate.refs.last() == Some(&tail)
            });
            let Some(index) = position else {
                break;
            };
            let mut candidate = remaining.swap_remove(index);
            if candidate.refs.last() == Some(&tail) {
                candidate.refs.reverse();
                candidate.points.reverse();
            }
            current.refs.extend(candidate.refs.into_iter().skip(1));
            current.points.extend(candidate.points.into_iter().skip(1));
        }
        if current.refs.len() >= 4 && current.refs.first() == current.refs.last() {
            rings.push(current.points);
        }
    }
    rings
}

fn is_closed_way(refs: &[i64]) -> bool {
    refs.len() >= 2 && refs.first() == refs.last()
}

const POLYGON_KEYS: &[&str] = &[
    "aeroway",
    "amenity",
    "boundary",
    "building",
    "craft",
    "geological",
    "historic",
    "landuse",
    "leisure",
    "military",
    "natural",
    "office",
    "place",
    "shop",
    "sport",
    "tourism",
];

fn is_polygon_way(tags: &crate::catalog::Tags) -> bool {
    if POLYGON_KEYS
        .iter()
        .any(|key| tags.get(key).is_some_and(|value| !value.is_empty()))
    {
        return true;
    }
    tags.get("highway") == Some("platform") || tags.get("public_transport") == Some("platform")
}

fn rasterize_file(path: &Path, extent: &Extent, buffer_pixels: u32) -> Result<SparseRaster> {
    let mut raster = SparseRaster::new(extent.width, extent.height);
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut reader = BufReader::new(file);
    let mut count = 0usize;
    let mut marks = FeatureMarks::new();
    while let Some(geometry) = read_geometry(&mut reader)? {
        count += 1;
        marks.clear();
        match geometry {
            Geometry::Point(point) => mark_point(&mut marks, extent, point),
            Geometry::Line(line) => mark_line(&mut marks, extent, &line),
            Geometry::Polygon(rings) => mark_polygon(&mut marks, extent, &rings),
        }
        marks.expand(extent, buffer_pixels);
        marks.burn_into(&mut raster);
    }
    if count == 0 {
        bail!("empty spool file");
    }
    Ok(raster)
}

fn select_layers(catalog: &Catalog, value: Option<&str>) -> Result<Vec<usize>> {
    match value {
        None => Ok((0..catalog.layers.len()).collect()),
        Some(value) => {
            let names: Vec<&str> = value
                .split(',')
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .collect();
            if names.is_empty() {
                bail!("no layer names selected");
            }
            let mut selected = Vec::new();
            let mut unknown = Vec::new();
            for name in names {
                match catalog.layer_index(name) {
                    Some(index) => {
                        if !selected.contains(&index) {
                            selected.push(index);
                        }
                    }
                    None => unknown.push(name),
                }
            }
            if !unknown.is_empty() {
                bail!("unknown layer(s): {}", unknown.join(", "));
            }
            Ok(selected)
        }
    }
}

pub fn run(options: &RenderOptions) -> Result<RenderSummary> {
    let catalog = Catalog::load_embedded()?;
    let selected_layers = select_layers(&catalog, options.layers.as_deref())?;
    if !options.osm_input.is_file() {
        bail!("OSM input does not exist: {}", options.osm_input.display());
    }
    let extent = extent_for(options.bbox, options.resolution)?;
    fs::create_dir_all(&options.output_dir)
        .with_context(|| format!("create {}", options.output_dir.display()))?;
    if let Some(work_dir) = &options.work_dir {
        fs::create_dir_all(work_dir)?;
    }
    eprintln!(
        "INFO: rendering {} layer(s) over {}x{} pixels at {}m",
        selected_layers.len(),
        extent.width,
        extent.height,
        options.resolution
    );
    let work_dir = if let Some(parent) = &options.work_dir {
        tempfile::Builder::new()
            .prefix("geotiff-cogs-")
            .tempdir_in(parent)?
            .keep()
    } else {
        tempfile::Builder::new()
            .prefix("geotiff-cogs-")
            .tempdir()?
            .keep()
    };
    let result = render_in_work_dir(
        options,
        &catalog,
        &selected_layers,
        extent,
        &work_dir,
    );
    if options.keep_work {
        eprintln!("INFO: keeping working directory {}", work_dir.display());
    } else {
        let _ = fs::remove_dir_all(&work_dir);
    }
    result
}

fn render_in_work_dir(
    options: &RenderOptions,
    catalog: &Catalog,
    selected_layers: &[usize],
    extent: Extent,
    work_dir: &Path,
) -> Result<RenderSummary> {
    let spool_dir = work_dir.join("spool");
    fs::create_dir_all(&spool_dir)?;
    let mut selected = vec![false; catalog.layers.len()];
    for &index in selected_layers {
        selected[index] = true;
    }
    eprintln!("INFO: reading OSM extract and classifying features");
    let mut collector = RelationCollector {
        catalog,
        selected: &selected,
        relations: Vec::new(),
        needed_way_ids: HashSet::new(),
        multipolygon_way_ids: HashSet::new(),
        needed_node_ids: HashSet::new(),
    };
    read_elements(&options.osm_input, &mut collector)?;
    let relations = collector.relations;
    let needed_way_ids = collector.needed_way_ids;
    let multipolygon_way_ids = collector.multipolygon_way_ids;
    let needed_node_ids = collector.needed_node_ids;
    let streaming = options.pipeline == PipelineMode::Streaming;
    let buffer_pixels = match (options.buffer_pixels, options.buffer_m) {
        (Some(pixels), None) => pixels,
        (None, Some(meters)) => (meters / options.resolution).ceil().max(0.0) as u32,
        _ => 0,
    };
    let spooler = Spooler::new(selected_layers, &spool_dir)?;
    let mut handler = SpoolHandler {
        catalog,
        selected: &selected,
        extent,
        node_coords: HashMap::new(),
        spooler,
        verbose: options.verbose,
        needed_way_ids: &needed_way_ids,
        multipolygon_way_ids: &multipolygon_way_ids,
        needed_node_ids: &needed_node_ids,
        relation_ways: HashMap::new(),
        relations: &relations,
        streaming,
        located_ways: 0,
        pre_render: options.pre_render,
        max_area_m2: options.max_area_m2,
        max_length_m: options.max_length_m,
    };
    read_elements(&options.osm_input, &mut handler)?;
    if streaming && handler.located_ways == 0 {
        bail!(
            "streaming pipeline requires LocationsOnWays; run osmium add-locations-to-ways first"
        );
    }
    handler.spool_relations()?;
    handler.spooler.flush()?;
    drop(handler.node_coords);
    drop(handler.relation_ways);

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(options.jobs.max(1))
        .build()?;
    let results: Vec<Result<Option<u64>>> = pool.install(|| {
        selected_layers
            .par_iter()
            .map(|&index| {
                let layer = &catalog.layers[index];
                let spool_path = spool_dir.join(format!("{index}.geom"));
                let file = File::open(&spool_path)?;
                let length = file.metadata()?.len();
                if length == 0 {
                    eprintln!("WARNING: skipping empty layer {}", layer.name);
                    return Ok(None);
                }
                let raster = rasterize_file(&spool_path, &extent, buffer_pixels)?;
                if raster.is_empty() {
                    eprintln!("WARNING: skipping empty layer {}", layer.name);
                    return Ok(None);
                }
                let source_path = work_dir.join(format!("{}.multi.tif", layer.name));
                write_cog_source(&source_path, &extent, raster)?;
                let cog_temp = work_dir.join(format!("{}.cog.tif", layer.name));
                let target_path = options.output_dir.join(format!("{}.tif", layer.name));
                let output = Command::new("gdal_translate")
                    .args([
                        "-q",
                        "-of",
                        "COG",
                        "-co",
                        "COMPRESS=DEFLATE",
                        "-co",
                        "PREDICTOR=2",
                        "-co",
                        "BLOCKSIZE=512",
                        "-co",
                        "OVERVIEWS=AUTO",
                        "-co",
                        "NUM_THREADS=ALL_CPUS",
                        "-co",
                        "SPARSE_OK=TRUE",
                    ])
                    .arg(&source_path)
                    .arg(&cog_temp)
                    .output()
                    .context("run gdal_translate")?;
                if !output.status.success() {
                    bail!(
                        "gdal_translate failed: {}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                }
                fs::rename(&cog_temp, &target_path)?;
                let _ = fs::remove_file(&source_path);
                let size = fs::metadata(&target_path)?.len();
                eprintln!(
                    "INFO: rendered {}.tif ({}, {} bytes)",
                    layer.name, layer.label, size
                );
                Ok(Some(size))
            })
            .collect()
    });
    let mut summary = RenderSummary::default();
    for result in results {
        match result? {
            Some(_) => summary.rendered += 1,
            None => summary.skipped += 1,
        }
    }
    if summary.rendered == 0 {
        return Err(anyhow!("No datasets were rendered"));
    }
    eprintln!(
        "INFO: finished: {} dataset(s) in {}",
        summary.rendered,
        options.output_dir.display()
    );
    Ok(summary)
}
