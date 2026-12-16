use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use rayon::prelude::*;

use crate::catalog::Catalog;
use crate::geo::{Extent, project};
use crate::osm::{OsmHandler, TagPairs, read_elements};
use crate::pipeline::{
    Geometry, RenderOptions, RenderSummary, WayData, emit_relation_geometries, finish_layer,
    is_closed_way, is_polygon_way,
};
use crate::raster::{FeatureMarks, SparseRaster, mark_line, mark_point, mark_polygon};
use crate::relations::RelationMetadata;

const SPOOL_FLUSH_BYTES: usize = 256 * 1024 * 1024;
const COPY_BUFFER_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy)]
struct Tile {
    index: u32,
    column: u32,
    row: u32,
    render: Extent,
}

impl Tile {
    fn id(&self) -> String {
        format!("x{:04}_y{:04}", self.column, self.row)
    }
}

struct TileGrid {
    region: Extent,
    tile_size: u32,
    halo: u32,
    cols: u32,
    rows: u32,
    tiles: Vec<Tile>,
}

impl TileGrid {
    fn new(region: Extent, tile_size: u32, halo: u32) -> Result<Self> {
        if tile_size == 0 {
            bail!("tile size must be positive");
        }
        let max_dim = tile_size
            .checked_add(halo.saturating_mul(2))
            .context("tile size overflow")?;
        if max_dim > u32::from(u16::MAX) {
            bail!(
                "tile size plus halo must be at most {} pixels",
                u16::MAX
            );
        }
        let cols = region.width.div_ceil(tile_size);
        let rows = region.height.div_ceil(tile_size);
        let mut tiles = Vec::with_capacity((cols as usize) * (rows as usize));
        let mut index = 0u32;
        for row in 0..rows {
            let y0 = row * tile_size;
            let y1 = (y0 + tile_size).min(region.height);
            for column in 0..cols {
                let x0 = column * tile_size;
                let x1 = (x0 + tile_size).min(region.width);
                let render_x0 = x0.saturating_sub(halo);
                let render_y0 = y0.saturating_sub(halo);
                let render_x1 = (x1.saturating_add(halo)).min(region.width);
                let render_y1 = (y1.saturating_add(halo)).min(region.height);
                let render = extent_from_pixels(
                    &region,
                    render_x0,
                    render_y0,
                    render_x1,
                    render_y1,
                );
                tiles.push(Tile {
                    index,
                    column,
                    row,
                    render,
                });
                index += 1;
            }
        }
        Ok(Self {
            region,
            tile_size,
            halo,
            cols,
            rows,
            tiles,
        })
    }
}

fn extent_from_pixels(
    region: &Extent,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
) -> Extent {
    let resolution = region.resolution;
    Extent {
        min_x: region.min_x + f64::from(x0) * resolution,
        max_x: region.min_x + f64::from(x1) * resolution,
        min_y: region.min_y + f64::from(y0) * resolution,
        max_y: region.min_y + f64::from(y1) * resolution,
        resolution,
        width: x1 - x0,
        height: y1 - y0,
    }
}

struct Spooler {
    root: PathBuf,
    buffers: HashMap<u32, Vec<u8>>,
    buffered: usize,
    touched: BTreeSet<u32>,
}

impl Spooler {
    fn new(root: &Path) -> Result<Self> {
        fs::create_dir_all(root).with_context(|| format!("create {}", root.display()))?;
        Ok(Self {
            root: root.to_path_buf(),
            buffers: HashMap::new(),
            buffered: 0,
            touched: BTreeSet::new(),
        })
    }

    fn tile_path(&self, tile_index: u32) -> PathBuf {
        self.root.join(format!("tile-{tile_index:06}.marks"))
    }

    fn append(&mut self, tile_index: u32, record: &[u8]) -> Result<()> {
        if record.is_empty() {
            return Ok(());
        }
        if self.buffered.saturating_add(record.len()) > SPOOL_FLUSH_BYTES {
            self.flush()?;
        }
        let buffer = self.buffers.entry(tile_index).or_default();
        buffer.extend_from_slice(record);
        self.buffered += record.len();
        self.touched.insert(tile_index);
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        if self.buffers.is_empty() {
            return Ok(());
        }
        let buffers = std::mem::take(&mut self.buffers);
        self.buffered = 0;
        for (tile_index, data) in buffers {
            if data.is_empty() {
                continue;
            }
            let path = self.tile_path(tile_index);
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .with_context(|| format!("open {}", path.display()))?;
            file.write_all(&data)
                .with_context(|| format!("append {}", path.display()))?;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<BTreeSet<u32>> {
        self.flush()?;
        Ok(self.touched)
    }
}

struct Router<'a> {
    grid: &'a TileGrid,
    spooler: Spooler,
}

impl<'a> Router<'a> {
    fn new(grid: &'a TileGrid, spool_dir: &Path) -> Result<Self> {
        Ok(Self {
            grid,
            spooler: Spooler::new(spool_dir)?,
        })
    }

    fn route(&mut self, geometry: &Geometry, layers: &[usize]) -> Result<()> {
        if layers.is_empty() {
            return Ok(());
        }
        let Some((min_x, min_y, max_x, max_y)) = geometry.bounds() else {
            return Ok(());
        };
        let region = &self.grid.region;
        if max_x < region.min_x
            || min_x > region.max_x
            || max_y < region.min_y
            || min_y > region.max_y
        {
            return Ok(());
        }
        let resolution = region.resolution;
        let tile_size = i64::from(self.grid.tile_size);
        let halo = i64::from(self.grid.halo);
        let gx0 = ((min_x - region.min_x) / resolution).floor() as i64;
        let gx1 = ((max_x - region.min_x) / resolution).ceil() as i64;
        let gy0 = ((min_y - region.min_y) / resolution).floor() as i64;
        let gy1 = ((max_y - region.min_y) / resolution).ceil() as i64;
        let last_col = i64::from(self.grid.cols - 1);
        let last_row = i64::from(self.grid.rows - 1);
        let col_start = (gx0 - halo).div_euclid(tile_size).clamp(0, last_col) as u32;
        let col_end = (gx1 + halo).div_euclid(tile_size).clamp(0, last_col) as u32;
        let row_start = (gy0 - halo).div_euclid(tile_size).clamp(0, last_row) as u32;
        let row_end = (gy1 + halo).div_euclid(tile_size).clamp(0, last_row) as u32;
        let mut marks = FeatureMarks::new();
        for row in row_start..=row_end {
            for column in col_start..=col_end {
                let tile = self.grid.tiles
                    [(row * self.grid.cols + column) as usize];
                let render = &tile.render;
                if max_x < render.min_x
                    || min_x > render.max_x
                    || max_y < render.min_y
                    || min_y > render.max_y
                {
                    continue;
                }
                marks.clear();
                match geometry {
                    Geometry::Point(point) => mark_point(&mut marks, render, *point),
                    Geometry::Line(points) => mark_line(&mut marks, render, points),
                    Geometry::Polygon(rings) => mark_polygon(&mut marks, render, rings),
                }
                let pixels = marks.encoded_pixels();
                if pixels.is_empty() {
                    continue;
                }
                let record = encode_record(layers, pixels)?;
                self.spooler.append(tile.index, &record)?;
            }
        }
        Ok(())
    }
}

fn encode_record(layers: &[usize], pixels: &[u64]) -> Result<Vec<u8>> {
    if layers.len() > usize::from(u16::MAX) {
        bail!("too many layers matched one feature");
    }
    let mut record =
        Vec::with_capacity(2 + layers.len() * 2 + 4 + pixels.len() * 4);
    record.extend_from_slice(&(layers.len() as u16).to_le_bytes());
    for &layer in layers {
        if layer > usize::from(u16::MAX) {
            bail!("layer index {layer} does not fit in the tile spool");
        }
        record.extend_from_slice(&(layer as u16).to_le_bytes());
    }
    let pixel_count = u32::try_from(pixels.len()).context("tile pixel mark count overflow")?;
    record.extend_from_slice(&pixel_count.to_le_bytes());
    for &code in pixels {
        let x = code & 0xffff_ffff;
        let y = code >> 32;
        if x > u64::from(u16::MAX) || y > u64::from(u16::MAX) {
            bail!("tile pixel coordinate exceeds u16 range");
        }
        record.extend_from_slice(&(x as u16).to_le_bytes());
        record.extend_from_slice(&(y as u16).to_le_bytes());
    }
    Ok(record)
}

struct TiledSpoolHandler<'a> {
    catalog: &'a Catalog,
    selected: &'a [bool],
    region: Extent,
    router: Router<'a>,
    node_coords: HashMap<i64, (f64, f64)>,
    needed_way_ids: &'a std::collections::HashSet<i64>,
    multipolygon_way_ids: &'a std::collections::HashSet<i64>,
    needed_node_ids: &'a std::collections::HashSet<i64>,
    relation_ways: HashMap<i64, WayData>,
    relations: &'a [crate::relations::RelationRecord],
    verbose: u8,
    located_ways: usize,
}

impl TiledSpoolHandler<'_> {
    fn point_in_region(&self, point: (f64, f64)) -> bool {
        point.0 >= self.region.min_x
            && point.0 <= self.region.max_x
            && point.1 >= self.region.min_y
            && point.1 <= self.region.max_y
    }

    fn spool_relations(&mut self) -> Result<()> {
        let relations = self.relations;
        let relation_ways = &self.relation_ways;
        let node_coords = &self.node_coords;
        let verbose = self.verbose;
        let router = &mut self.router;
        emit_relation_geometries(
            relations,
            relation_ways,
            node_coords,
            verbose,
            |geometry, layers| router.route(geometry, layers),
        )
    }
}

impl OsmHandler for TiledSpoolHandler<'_> {
    fn on_node(
        &mut self,
        id: i64,
        lon: f64,
        lat: f64,
        tags: TagPairs,
    ) -> Result<()> {
        let needed_coords = self.needed_node_ids.contains(&id);
        if !needed_coords && tags.is_empty() {
            return Ok(());
        }
        let projected = project(lon, lat);
        if needed_coords {
            self.node_coords.insert(id, projected);
        }
        if tags.is_empty() || !self.point_in_region(projected) {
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
        let geometry = Geometry::Point(projected);
        self.router.route(&geometry, &layers)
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
        if locations.is_some() {
            self.located_ways += 1;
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
        let selected_matches: Vec<usize> = matches
            .into_iter()
            .filter(|&index| self.selected[index])
            .collect();
        let needed_for_layer = !selected_matches.is_empty();
        if !needed_for_relation && !needed_for_layer {
            return Ok(());
        }
        let Some(locations) = locations else {
            bail!(
                "streaming pipeline requires LocationsOnWays; run osmium add-locations-to-ways first"
            );
        };
        let points: Vec<(f64, f64)> = locations
            .into_iter()
            .map(|(lon, lat)| project(lon, lat))
            .collect();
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
        if !geometry.intersects_extent(&self.region) {
            return Ok(());
        }
        self.router.route(&geometry, &selected_matches)
    }

    fn on_relation(
        &mut self,
        _id: i64,
        _members: Vec<crate::osm::RelationMember>,
        _tags: TagPairs,
    ) -> Result<()> {
        Ok(())
    }

    fn wants_way_geometry(&self, id: i64, tags: &TagPairs) -> bool {
        !tags.is_empty() || self.needed_way_ids.contains(&id)
    }

    fn on_way_skipped(&mut self, has_locations: bool) {
        if has_locations {
            self.located_ways += 1;
        }
    }
}

fn read_marks_into(path: &Path, raster: &mut SparseRaster) -> Result<()> {
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut reader = BufReader::with_capacity(1 << 20, file);
    let mut pair = [0u8; 4];
    loop {
        match reader.read_exact(&mut pair) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(error) => return Err(error.into()),
        }
        let x = u16::from_le_bytes([pair[0], pair[1]]) as i64;
        let y = u16::from_le_bytes([pair[2], pair[3]]) as i64;
        raster.burn(x, y);
    }
    Ok(())
}

fn render_tile(
    options: &RenderOptions,
    catalog: &Catalog,
    grid: &TileGrid,
    tile_index: u32,
    work_dir: &Path,
    spool_dir: &Path,
) -> Result<Vec<(usize, u64)>> {
    let tile = grid.tiles[tile_index as usize];
    let raw_path = spool_dir.join(format!("tile-{tile_index:06}.marks"));
    let tile_temp = work_dir.join(format!("tile-work-{tile_index:06}"));
    fs::create_dir_all(&tile_temp)?;
    let result = (|| -> Result<Vec<(usize, u64)>> {
        let mut writers: HashMap<usize, BufWriter<File>> = HashMap::new();
        {
            let file = File::open(&raw_path)
                .with_context(|| format!("open {}", raw_path.display()))?;
            let mut reader = BufReader::with_capacity(1 << 20, file);
            let mut buffer = vec![0u8; COPY_BUFFER_BYTES];
            loop {
                let mut header = [0u8; 2];
                match reader.read_exact(&mut header) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => break,
                    Err(error) => return Err(error.into()),
                }
                let layer_count = u16::from_le_bytes(header) as usize;
                let mut layers = Vec::with_capacity(layer_count);
                for _ in 0..layer_count {
                    let mut bytes = [0u8; 2];
                    reader.read_exact(&mut bytes)?;
                    let layer_index = u16::from_le_bytes(bytes) as usize;
                    if layer_index >= catalog.layers.len() {
                        bail!("tile spool references unknown layer {layer_index}");
                    }
                    layers.push(layer_index);
                    if !writers.contains_key(&layer_index) {
                        let path = tile_temp.join(format!("{layer_index}.marks"));
                        let file = File::create(&path)
                            .with_context(|| format!("create {}", path.display()))?;
                        writers.insert(layer_index, BufWriter::new(file));
                    }
                }
                let mut pixel_count_bytes = [0u8; 4];
                reader.read_exact(&mut pixel_count_bytes)?;
                let byte_len = (u32::from_le_bytes(pixel_count_bytes) as usize)
                    .checked_mul(4)
                    .context("tile spool record overflow")?;
                let mut remaining = byte_len;
                while remaining > 0 {
                    let count = remaining.min(buffer.len());
                    reader.read_exact(&mut buffer[..count])?;
                    for &layer_index in &layers {
                        writers
                            .get_mut(&layer_index)
                            .expect("layer writer exists")
                            .write_all(&buffer[..count])?;
                    }
                    remaining -= count;
                }
            }
        }
        let mut layer_indices: Vec<usize> = writers.keys().copied().collect();
        layer_indices.sort_unstable();
        for writer in writers.values_mut() {
            writer.flush()?;
        }
        drop(writers);

        let tile_dir = options.output_dir.join(tile.id());
        fs::create_dir_all(&tile_dir)
            .with_context(|| format!("create {}", tile_dir.display()))?;
        let mut outputs = Vec::new();
        for layer_index in layer_indices {
            let layer = &catalog.layers[layer_index];
            let marks_path = tile_temp.join(format!("{layer_index}.marks"));
            let mut raster = SparseRaster::new(tile.render.width, tile.render.height);
            read_marks_into(&marks_path, &mut raster)?;
            if raster.is_empty() {
                continue;
            }
            let source_path =
                work_dir.join(format!("tile-{tile_index:06}-{layer_index}.multi.tif"));
            let cog_temp =
                work_dir.join(format!("tile-{tile_index:06}-{layer_index}.cog.tif"));
            let target_path = tile_dir.join(format!("{}.tif", layer.name));
            if let Some(size) = finish_layer(
                options,
                &layer.name,
                &tile.render,
                raster,
                &source_path,
                &cog_temp,
                &target_path,
            )? {
                outputs.push((layer_index, size));
            }
            let _ = fs::remove_file(&marks_path);
        }
        Ok(outputs)
    })();
    let _ = fs::remove_dir_all(&tile_temp);
    if result.is_ok() && !options.keep_work {
        let _ = fs::remove_file(&raw_path);
    }
    result
}

pub(crate) fn run_tiled(
    options: &RenderOptions,
    catalog: &Catalog,
    selected_layers: &[usize],
    region: Extent,
    tile_size: u32,
    work_dir: &Path,
) -> Result<RenderSummary> {
    let grid = TileGrid::new(region, tile_size, options.halo_cells)?;
    eprintln!(
        "INFO: single-pass tiled render: {}x{} pixels in {}x{} tiles of {}px ({} halo cell(s))",
        region.width,
        region.height,
        grid.cols,
        grid.rows,
        tile_size,
        options.halo_cells
    );
    let metadata = RelationMetadata::load_or_build(
        &options.osm_input,
        options.relations_cache.as_deref(),
        catalog,
        selected_layers,
    )?;
    let mut selected = vec![false; catalog.layers.len()];
    for &index in selected_layers {
        selected[index] = true;
    }
    let spool_dir = work_dir.join("tile-spool");
    let router = Router::new(&grid, &spool_dir)?;
    let mut handler = TiledSpoolHandler {
        catalog,
        selected: &selected,
        region,
        router,
        node_coords: HashMap::new(),
        needed_way_ids: &metadata.needed_way_ids,
        multipolygon_way_ids: &metadata.multipolygon_way_ids,
        needed_node_ids: &metadata.needed_node_ids,
        relation_ways: HashMap::new(),
        relations: &metadata.relations,
        verbose: options.verbose,
        located_ways: 0,
    };
    eprintln!("INFO: reading OSM extract once and routing tile marks");
    read_elements(&options.osm_input, &mut handler)?;
    if handler.located_ways == 0 {
        bail!(
            "streaming pipeline requires LocationsOnWays; run osmium add-locations-to-ways first"
        );
    }
    handler.spool_relations()?;
    let TiledSpoolHandler {
        router,
        node_coords,
        relation_ways,
        ..
    } = handler;
    drop(node_coords);
    drop(relation_ways);
    let touched = router.spooler.finish()?;
    if touched.is_empty() {
        bail!("No datasets were rendered");
    }
    eprintln!(
        "INFO: routed {} tile(s); rendering {} layer output(s) with {} worker(s)",
        touched.len(),
        touched.len(),
        options.jobs.max(1)
    );
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(options.jobs.max(1))
        .build()?;
    let results: Vec<Result<Vec<(usize, u64)>>> = pool.install(|| {
        touched
            .par_iter()
            .map(|&tile_index| {
                render_tile(
                    options,
                    catalog,
                    &grid,
                    tile_index,
                    work_dir,
                    &spool_dir,
                )
            })
            .collect()
    });
    let mut per_layer: HashMap<usize, (usize, u64)> = HashMap::new();
    for result in results {
        for (layer_index, size) in result? {
            let entry = per_layer.entry(layer_index).or_insert((0, 0));
            entry.0 += 1;
            entry.1 += size;
        }
    }
    let mut summary = RenderSummary::default();
    for &layer_index in selected_layers {
        let layer = &catalog.layers[layer_index];
        if let Some(&(count, bytes)) = per_layer.get(&layer_index) {
            eprintln!(
                "INFO: rendered {}.tif across {} tile(s) ({} bytes total)",
                layer.name, count, bytes
            );
            summary.rendered += 1;
        } else {
            eprintln!("WARNING: skipping empty layer {}", layer.name);
            summary.skipped += 1;
        }
    }
    if summary.rendered == 0 {
        bail!("No datasets were rendered");
    }
    eprintln!(
        "INFO: finished: {} layer(s) in {}",
        summary.rendered,
        options.output_dir.display()
    );
    Ok(summary)
}
