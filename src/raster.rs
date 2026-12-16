use std::collections::HashMap;

use crate::geo::Extent;

pub const BLOCK_SIZE: usize = 512;
pub const MAX_PIXEL_VALUE: u8 = 255;
pub const TILE_PIXELS: usize = BLOCK_SIZE * BLOCK_SIZE;
const DENSITY_TRUNCATE_SIGMAS: f64 = 4.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownsampleMode {
    Sum,
    Average,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum ScoreConnectivity {
    #[value(name = "4")]
    Four,
    #[value(name = "8")]
    Eight,
    #[value(name = "24")]
    TwentyFour,
}

impl ScoreConnectivity {
    pub fn label(self) -> &'static str {
        match self {
            Self::Four => "4",
            Self::Eight => "8",
            Self::TwentyFour => "24",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum ScoreVariant {
    #[value(name = "box")]
    Box,
    #[value(name = "max-plus")]
    MaxPlus,
    #[value(name = "damp")]
    Damp,
    #[value(name = "weighted")]
    Weighted,
}

#[derive(Debug, Clone)]
pub struct SparseRaster {
    pub width: u32,
    pub height: u32,
    pub tiles: HashMap<(u32, u32), Vec<u8>>,
}

impl SparseRaster {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            tiles: HashMap::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    pub fn burn(&mut self, x: i64, y: i64) {
        if x < 0 || y < 0 || x >= i64::from(self.width) || y >= i64::from(self.height) {
            return;
        }
        let x = x as u32;
        let y = y as u32;
        let key = (x / BLOCK_SIZE as u32, y / BLOCK_SIZE as u32);
        let tile = self
            .tiles
            .entry(key)
            .or_insert_with(|| vec![0u8; TILE_PIXELS]);
        let index = (y as usize % BLOCK_SIZE) * BLOCK_SIZE + (x as usize % BLOCK_SIZE);
        let cell = &mut tile[index];
        if *cell < MAX_PIXEL_VALUE {
            *cell += 1;
        }
    }

    pub fn set(&mut self, x: i64, y: i64, value: u8) {
        if value == 0
            || x < 0
            || y < 0
            || x >= i64::from(self.width)
            || y >= i64::from(self.height)
        {
            return;
        }
        let x = x as u32;
        let y = y as u32;
        let key = (x / BLOCK_SIZE as u32, y / BLOCK_SIZE as u32);
        let tile = self
            .tiles
            .entry(key)
            .or_insert_with(|| vec![0u8; TILE_PIXELS]);
        let index = (y as usize % BLOCK_SIZE) * BLOCK_SIZE + (x as usize % BLOCK_SIZE);
        tile[index] = value;
    }

    pub fn get(&self, x: i64, y: i64) -> u8 {
        if x < 0 || y < 0 || x >= i64::from(self.width) || y >= i64::from(self.height) {
            return 0;
        }
        let x = x as u32;
        let y = y as u32;
        self.tiles
            .get(&(x / BLOCK_SIZE as u32, y / BLOCK_SIZE as u32))
            .map_or(0, |tile| {
                tile[(y as usize % BLOCK_SIZE) * BLOCK_SIZE + (x as usize % BLOCK_SIZE)]
            })
    }

    pub fn downsample(&self) -> SparseRaster {
        self.downsample_with(DownsampleMode::Sum)
    }

    pub fn downsample_average(&self) -> SparseRaster {
        self.downsample_with(DownsampleMode::Average)
    }

    fn downsample_with(&self, mode: DownsampleMode) -> SparseRaster {
        let next_width = self.width.div_ceil(2);
        let next_height = self.height.div_ceil(2);
        let mut next = SparseRaster::new(next_width, next_height);
        let mut accumulators: HashMap<(u32, u32), (Vec<u16>, Vec<u8>)> = HashMap::new();
        for (&(tx, ty), tile) in &self.tiles {
            let tile_x0 = tx as usize * BLOCK_SIZE;
            let tile_y0 = ty as usize * BLOCK_SIZE;
            for local_y in 0..BLOCK_SIZE {
                let y = tile_y0 + local_y;
                if y >= self.height as usize {
                    break;
                }
                let ny = y / 2;
                let next_ty = (ny / BLOCK_SIZE) as u32;
                let next_local_y = ny % BLOCK_SIZE;
                let row = &tile[local_y * BLOCK_SIZE..(local_y + 1) * BLOCK_SIZE];
                for (local_x, &value) in row.iter().enumerate() {
                    if value == 0 {
                        continue;
                    }
                    let x = tile_x0 + local_x;
                    if x >= self.width as usize {
                        break;
                    }
                    let nx = x / 2;
                    let next_tx = (nx / BLOCK_SIZE) as u32;
                    let next_local_x = nx % BLOCK_SIZE;
                    let (sums, counts) = accumulators
                        .entry((next_tx, next_ty))
                        .or_insert_with(|| {
                            (vec![0u16; TILE_PIXELS], vec![0u8; TILE_PIXELS])
                        });
                    let index = next_local_y * BLOCK_SIZE + next_local_x;
                    sums[index] += u16::from(value);
                    counts[index] += 1;
                }
            }
        }
        for (key, (sums, counts)) in accumulators {
            let mut data = vec![0u8; TILE_PIXELS];
            for index in 0..TILE_PIXELS {
                let count = counts[index];
                if count == 0 {
                    continue;
                }
                let value = match mode {
                    DownsampleMode::Sum => u32::from(sums[index]),
                    DownsampleMode::Average => {
                        (u32::from(sums[index]) + u32::from(count) / 2) / u32::from(count)
                    }
                };
                data[index] = value.min(u32::from(MAX_PIXEL_VALUE)) as u8;
            }
            next.tiles.insert(key, data);
        }
        next
    }
}

#[derive(Debug, Clone)]
pub struct SparseFloatRaster {
    pub width: u32,
    pub height: u32,
    pub tiles: HashMap<(u32, u32), Vec<f32>>,
}

impl SparseFloatRaster {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            tiles: HashMap::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    pub fn set(&mut self, x: i64, y: i64, value: f32) {
        if !value.is_finite()
            || value <= 0.0
            || x < 0
            || y < 0
            || x >= i64::from(self.width)
            || y >= i64::from(self.height)
        {
            return;
        }
        let x = x as u32;
        let y = y as u32;
        let key = (x / BLOCK_SIZE as u32, y / BLOCK_SIZE as u32);
        let tile = self
            .tiles
            .entry(key)
            .or_insert_with(|| vec![0.0f32; TILE_PIXELS]);
        let index = (y as usize % BLOCK_SIZE) * BLOCK_SIZE + (x as usize % BLOCK_SIZE);
        tile[index] = value;
    }

    pub fn add(&mut self, x: i64, y: i64, value: f32) {
        if !value.is_finite()
            || value == 0.0
            || x < 0
            || y < 0
            || x >= i64::from(self.width)
            || y >= i64::from(self.height)
        {
            return;
        }
        let x = x as u32;
        let y = y as u32;
        let key = (x / BLOCK_SIZE as u32, y / BLOCK_SIZE as u32);
        let tile = self
            .tiles
            .entry(key)
            .or_insert_with(|| vec![0.0f32; TILE_PIXELS]);
        let index = (y as usize % BLOCK_SIZE) * BLOCK_SIZE + (x as usize % BLOCK_SIZE);
        tile[index] += value;
    }

    pub fn downsample_average(&self) -> SparseFloatRaster {
        let next_width = self.width.div_ceil(2);
        let next_height = self.height.div_ceil(2);
        let mut next = SparseFloatRaster::new(next_width, next_height);
        let mut accumulators: HashMap<(u32, u32), (Vec<f32>, Vec<u8>)> = HashMap::new();
        for (&(tx, ty), tile) in &self.tiles {
            let tile_x0 = tx as usize * BLOCK_SIZE;
            let tile_y0 = ty as usize * BLOCK_SIZE;
            for local_y in 0..BLOCK_SIZE {
                let y = tile_y0 + local_y;
                if y >= self.height as usize {
                    break;
                }
                let ny = y / 2;
                let next_ty = (ny / BLOCK_SIZE) as u32;
                let next_local_y = ny % BLOCK_SIZE;
                let row = &tile[local_y * BLOCK_SIZE..(local_y + 1) * BLOCK_SIZE];
                for (local_x, &value) in row.iter().enumerate() {
                    if value == 0.0 {
                        continue;
                    }
                    let x = tile_x0 + local_x;
                    if x >= self.width as usize {
                        break;
                    }
                    let nx = x / 2;
                    let next_tx = (nx / BLOCK_SIZE) as u32;
                    let next_local_x = nx % BLOCK_SIZE;
                    let (sums, counts) = accumulators
                        .entry((next_tx, next_ty))
                        .or_insert_with(|| {
                            (vec![0.0f32; TILE_PIXELS], vec![0u8; TILE_PIXELS])
                        });
                    let index = next_local_y * BLOCK_SIZE + next_local_x;
                    sums[index] += value;
                    counts[index] += 1;
                }
            }
        }
        for (key, (sums, counts)) in accumulators {
            let mut data = vec![0.0f32; TILE_PIXELS];
            let mut any = false;
            for index in 0..TILE_PIXELS {
                let count = counts[index];
                if count == 0 {
                    continue;
                }
                let value = sums[index] / f32::from(count);
                if value > 0.0 {
                    data[index] = value;
                    any = true;
                }
            }
            if any {
                next.tiles.insert(key, data);
            }
        }
        next
    }
}

fn nonzero_bounds(raster: &SparseRaster) -> Option<(i64, i64, i64, i64)> {
    if raster.is_empty() {
        return None;
    }
    let mut min_x = i64::MAX;
    let mut min_y = i64::MAX;
    let mut max_x = i64::MIN;
    let mut max_y = i64::MIN;
    for (&(tx, ty), tile) in &raster.tiles {
        let tile_x0 = i64::from(tx) * BLOCK_SIZE as i64;
        let tile_y0 = i64::from(ty) * BLOCK_SIZE as i64;
        for local_y in 0..BLOCK_SIZE {
            let y = tile_y0 + local_y as i64;
            if y >= i64::from(raster.height) {
                break;
            }
            let row = &tile[local_y * BLOCK_SIZE..(local_y + 1) * BLOCK_SIZE];
            for (local_x, &value) in row.iter().enumerate() {
                if value == 0 {
                    continue;
                }
                let x = tile_x0 + local_x as i64;
                if x >= i64::from(raster.width) {
                    break;
                }
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    (min_x <= max_x && min_y <= max_y).then_some((min_x, min_y, max_x, max_y))
}

fn gaussian_kernel(sigma_px: f64, radius: usize, normalized: bool) -> Vec<f32> {
    let mut raw = Vec::with_capacity(radius * 2 + 1);
    let mut sum = 0.0f64;
    for offset in -(radius as isize)..=(radius as isize) {
        let distance = offset as f64;
        let value = (-(distance * distance) / (2.0 * sigma_px * sigma_px)).exp();
        raw.push(value);
        sum += value;
    }
    let factor = if normalized { 1.0 / sum } else { 1.0 };
    raw.into_iter().map(|value| (value * factor) as f32).collect()
}

fn convolve_kernel<F>(
    raster: &SparseRaster,
    extent: &Extent,
    sigma_m: f64,
    normalized: bool,
    mut emit: F,
) where
    F: FnMut(i64, i64, f32),
{
    let Some((min_x, min_y, max_x, max_y)) = nonzero_bounds(raster) else {
        return;
    };
    let sigma_px = sigma_m / extent.resolution;
    let radius = (sigma_px * DENSITY_TRUNCATE_SIGMAS).ceil() as i64;
    let kernel = gaussian_kernel(sigma_px, radius as usize, normalized);
    let x0 = (min_x - radius).max(0) as u32;
    let y0 = (min_y - radius).max(0) as u32;
    let x1 = (max_x + radius).min(i64::from(raster.width) - 1) as u32;
    let y1 = (max_y + radius).min(i64::from(raster.height) - 1) as u32;
    let width = (x1 - x0 + 1) as usize;
    let height = (y1 - y0 + 1) as usize;

    // Horizontal pass: scatter each nonzero count pixel through the 1D kernel.
    let mut horizontal = vec![0.0f32; width * height];
    let mut row_counts = vec![0u8; width];
    for y in min_y..=max_y {
        row_counts.fill(0);
        let ty = (y / BLOCK_SIZE as i64) as u32;
        let local_y = (y % BLOCK_SIZE as i64) as usize;
        let first_tx = x0 / BLOCK_SIZE as u32;
        let last_tx = x1 / BLOCK_SIZE as u32;
        for tx in first_tx..=last_tx {
            let Some(tile) = raster.tiles.get(&(tx, ty)) else {
                continue;
            };
            let tile_x0 = i64::from(tx) * BLOCK_SIZE as i64;
            let start_x = i64::from(x0).max(tile_x0);
            let end_x = i64::from(x1).min(tile_x0 + BLOCK_SIZE as i64 - 1);
            if start_x > end_x {
                continue;
            }
            let src_start = (start_x - tile_x0) as usize;
            let dst_start = (start_x - i64::from(x0)) as usize;
            let len = (end_x - start_x + 1) as usize;
            let src_row =
                &tile[local_y * BLOCK_SIZE + src_start..local_y * BLOCK_SIZE + src_start + len];
            row_counts[dst_start..dst_start + len].copy_from_slice(src_row);
        }
        let output_row = &mut horizontal
            [(y - i64::from(y0)) as usize * width..(y - i64::from(y0) + 1) as usize * width];
        for (index, &value) in row_counts.iter().enumerate() {
            if value == 0 {
                continue;
            }
            let value = f32::from(value);
            for (kernel_index, &weight) in kernel.iter().enumerate() {
                let target = index as isize + kernel_index as isize - radius as isize;
                if target >= 0 && (target as usize) < width {
                    output_row[target as usize] += value * weight;
                }
            }
        }
    }

    // Vertical pass: convolve the dense temporary rows and emit nonzero values.
    let mut column = vec![0.0f32; height];
    for x in 0..width {
        column.fill(0.0);
        for y in 0..height {
            let value = horizontal[y * width + x];
            if value == 0.0 {
                continue;
            }
            for (kernel_index, &weight) in kernel.iter().enumerate() {
                let target = y as isize + kernel_index as isize - radius as isize;
                if target >= 0 && (target as usize) < height {
                    column[target as usize] += value * weight;
                }
            }
        }
        for (y, &value) in column.iter().enumerate() {
            if value > 0.0 {
                emit(
                    i64::from(x0) + x as i64,
                    i64::from(y0) + y as i64,
                    value,
                );
            }
        }
    }
}

fn quantized_kernel(
    raster: &SparseRaster,
    extent: &Extent,
    sigma_m: f64,
    normalized: bool,
) -> SparseRaster {
    let mut output = SparseRaster::new(raster.width, raster.height);
    convolve_kernel(raster, extent, sigma_m, normalized, |x, y, value| {
        let quantized = value.round();
        if quantized >= 1.0 {
            output.set(x, y, quantized.min(f32::from(MAX_PIXEL_VALUE)) as u8);
        }
    });
    output
}

fn float_kernel(
    raster: &SparseRaster,
    extent: &Extent,
    sigma_m: f64,
    normalized: bool,
) -> SparseFloatRaster {
    let mut output = SparseFloatRaster::new(raster.width, raster.height);
    convolve_kernel(raster, extent, sigma_m, normalized, |x, y, value| {
        output.set(x, y, value);
    });
    output
}

pub fn kernel_density(raster: &SparseRaster, extent: &Extent, sigma_m: f64) -> SparseRaster {
    quantized_kernel(raster, extent, sigma_m, true)
}

pub fn kernel_density_float(
    raster: &SparseRaster,
    extent: &Extent,
    sigma_m: f64,
) -> SparseFloatRaster {
    float_kernel(raster, extent, sigma_m, true)
}

pub fn kernel_score(raster: &SparseRaster, extent: &Extent, sigma_m: f64) -> SparseRaster {
    quantized_kernel(raster, extent, sigma_m, false)
}

pub fn kernel_score_float(
    raster: &SparseRaster,
    extent: &Extent,
    sigma_m: f64,
) -> SparseFloatRaster {
    float_kernel(raster, extent, sigma_m, false)
}

fn score_connectivity_offsets(connectivity: ScoreConnectivity) -> Vec<(i32, i32)> {
    match connectivity {
        ScoreConnectivity::Four => vec![(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)],
        ScoreConnectivity::Eight => {
            let mut offsets = Vec::with_capacity(9);
            for dy in -1..=1 {
                for dx in -1..=1 {
                    offsets.push((dx, dy));
                }
            }
            offsets
        }
        ScoreConnectivity::TwentyFour => {
            let mut offsets = Vec::with_capacity(25);
            for dy in -2..=2 {
                for dx in -2..=2 {
                    offsets.push((dx, dy));
                }
            }
            offsets
        }
    }
}

fn convolve_score_neighborhood(
    raster: &SparseRaster,
    connectivity: ScoreConnectivity,
    variant: ScoreVariant,
) -> SparseFloatRaster {
    let mut output = SparseFloatRaster::new(raster.width, raster.height);
    let Some((min_x, min_y, max_x, max_y)) = nonzero_bounds(raster) else {
        return output;
    };
    let offsets = score_connectivity_offsets(connectivity);
    let max_offset = offsets
        .iter()
        .map(|&(dx, dy)| dx.abs().max(dy.abs()))
        .max()
        .unwrap_or(0);
    let x0 = (min_x - i64::from(max_offset)).max(0);
    let y0 = (min_y - i64::from(max_offset)).max(0);
    let x1 = (max_x + i64::from(max_offset)).min(i64::from(raster.width) - 1);
    let y1 = (max_y + i64::from(max_offset)).min(i64::from(raster.height) - 1);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let raw_self = raster.get(x, y);
            let mut sum = 0.0f32;
            let mut max_count = 0u8;
            for &(dx, dy) in &offsets {
                let raw = raster.get(x + i64::from(dx), y + i64::from(dy));
                max_count = max_count.max(raw);
                let weight = if matches!(variant, ScoreVariant::Weighted) && (dx != 0 || dy != 0) {
                    0.5
                } else {
                    1.0
                };
                sum += f32::from(raw) * weight;
            }
            if max_count == 0 {
                continue;
            }
            let value = match variant {
                ScoreVariant::Box | ScoreVariant::Weighted => sum,
                ScoreVariant::MaxPlus => {
                    if raw_self > 0 {
                        sum
                    } else {
                        f32::from(max_count)
                    }
                }
                ScoreVariant::Damp => {
                    if raw_self > 0 {
                        sum
                    } else {
                        sum * 0.5
                    }
                }
            };
            output.set(x, y, value);
        }
    }
    output
}

fn quantize_float_raster(source: &SparseFloatRaster) -> SparseRaster {
    let mut output = SparseRaster::new(source.width, source.height);
    for (&(tx, ty), tile) in &source.tiles {
        let tile_x0 = tx as i64 * BLOCK_SIZE as i64;
        let tile_y0 = ty as i64 * BLOCK_SIZE as i64;
        for local_y in 0..BLOCK_SIZE {
            let y = tile_y0 + local_y as i64;
            if y >= i64::from(source.height) {
                break;
            }
            let row = &tile[local_y * BLOCK_SIZE..(local_y + 1) * BLOCK_SIZE];
            for (local_x, &value) in row.iter().enumerate() {
                let quantized = value.round();
                if quantized < 1.0 {
                    continue;
                }
                let x = tile_x0 + local_x as i64;
                if x >= i64::from(source.width) {
                    break;
                }
                output.set(x, y, quantized.min(f32::from(MAX_PIXEL_VALUE)) as u8);
            }
        }
    }
    output
}

pub fn kernel_score_connectivity(
    raster: &SparseRaster,
    connectivity: ScoreConnectivity,
    variant: ScoreVariant,
) -> SparseRaster {
    let values = convolve_score_neighborhood(raster, connectivity, variant);
    quantize_float_raster(&values)
}

pub fn kernel_score_connectivity_float(
    raster: &SparseRaster,
    connectivity: ScoreConnectivity,
    variant: ScoreVariant,
) -> SparseFloatRaster {
    convolve_score_neighborhood(raster, connectivity, variant)
}

fn pixel_to_world(extent: &Extent, x: f64, y: f64) -> (f64, f64) {
    (
        (x - extent.min_x) / extent.resolution,
        (extent.max_y - y) / extent.resolution,
    )
}

pub struct FeatureMarks {
    pixels: Vec<u64>,
}

impl FeatureMarks {
    pub fn new() -> Self {
        Self { pixels: Vec::new() }
    }

    pub fn clear(&mut self) {
        self.pixels.clear();
    }

    fn mark(&mut self, width: u32, height: u32, x: i64, y: i64) {
        if x < 0 || y < 0 || x >= i64::from(width) || y >= i64::from(height) {
            return;
        }
        self.pixels
            .push(((y as u64) << 32) | (x as u64 & 0xffff_ffff));
    }

    pub fn burn_into(&mut self, raster: &mut SparseRaster) {
        self.pixels.sort_unstable();
        self.pixels.dedup();
        for code in &self.pixels {
            let x = (code & 0xffff_ffff) as i64;
            let y = (code >> 32) as i64;
            raster.burn(x, y);
        }
    }
}

impl Default for FeatureMarks {
    fn default() -> Self {
        Self::new()
    }
}

pub fn mark_point(marks: &mut FeatureMarks, extent: &Extent, point: (f64, f64)) {
    if point.0 < extent.min_x
        || point.0 > extent.max_x
        || point.1 < extent.min_y
        || point.1 > extent.max_y
    {
        return;
    }
    let (px, py) = pixel_to_world(extent, point.0, point.1);
    marks.mark(
        extent.width,
        extent.height,
        px.floor() as i64,
        py.floor() as i64,
    );
}

pub fn rasterize_point(raster: &mut SparseRaster, extent: &Extent, point: (f64, f64)) {
    let mut marks = FeatureMarks::new();
    mark_point(&mut marks, extent, point);
    marks.burn_into(raster);
}

fn clip_segment(
    extent: &Extent,
    a: (f64, f64),
    b: (f64, f64),
) -> Option<((f64, f64), (f64, f64))> {
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    let mut t0 = 0.0f64;
    let mut t1 = 1.0f64;
    for (p, q) in [
        (-dx, a.0 - extent.min_x),
        (dx, extent.max_x - a.0),
        (-dy, a.1 - extent.min_y),
        (dy, extent.max_y - a.1),
    ] {
        if p.abs() < f64::EPSILON {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                if r > t0 {
                    t0 = r;
                }
            } else {
                if r < t0 {
                    return None;
                }
                if r < t1 {
                    t1 = r;
                }
            }
        }
    }
    Some((
        (a.0 + t0 * dx, a.1 + t0 * dy),
        (a.0 + t1 * dx, a.1 + t1 * dy),
    ))
}

fn mark_segment(
    marks: &mut FeatureMarks,
    extent: &Extent,
    a: (f64, f64),
    b: (f64, f64),
) {
    let Some((a, b)) = clip_segment(extent, a, b) else {
        return;
    };
    let (px, py) = pixel_to_world(extent, a.0, a.1);
    let (end_x, end_y) = pixel_to_world(extent, b.0, b.1);
    let mut ix = px.floor() as i64;
    let mut iy = py.floor() as i64;
    let end_ix = end_x.floor() as i64;
    let end_iy = end_y.floor() as i64;
    let dx = end_x - px;
    let dy = end_y - py;
    let step_x = if dx > 0.0 { 1 } else if dx < 0.0 { -1 } else { 0 };
    let step_y = if dy > 0.0 { 1 } else if dy < 0.0 { -1 } else { 0 };
    let next_x = if step_x > 0 {
        (ix + 1) as f64
    } else if step_x < 0 {
        ix as f64
    } else {
        f64::INFINITY
    };
    let next_y = if step_y > 0 {
        (iy + 1) as f64
    } else if step_y < 0 {
        iy as f64
    } else {
        f64::INFINITY
    };
    let mut t_max_x = if step_x != 0 {
        (next_x - px) / dx
    } else {
        f64::INFINITY
    };
    let mut t_max_y = if step_y != 0 {
        (next_y - py) / dy
    } else {
        f64::INFINITY
    };
    let t_delta_x = if step_x != 0 {
        1.0 / dx.abs()
    } else {
        f64::INFINITY
    };
    let t_delta_y = if step_y != 0 {
        1.0 / dy.abs()
    } else {
        f64::INFINITY
    };
    marks.mark(extent.width, extent.height, ix, iy);
    for _ in 0..10_000_000 {
        if ix == end_ix && iy == end_iy {
            break;
        }
        let eps = 1e-12;
        if (t_max_x - t_max_y).abs() <= eps && step_x != 0 && step_y != 0 {
            marks.mark(extent.width, extent.height, ix + step_x, iy);
            marks.mark(extent.width, extent.height, ix, iy + step_y);
            ix += step_x;
            iy += step_y;
            t_max_x += t_delta_x;
            t_max_y += t_delta_y;
        } else if t_max_x < t_max_y {
            ix += step_x;
            t_max_x += t_delta_x;
        } else {
            iy += step_y;
            t_max_y += t_delta_y;
        }
        marks.mark(extent.width, extent.height, ix, iy);
    }
}

pub fn mark_line(marks: &mut FeatureMarks, extent: &Extent, line: &[(f64, f64)]) {
    for pair in line.windows(2) {
        mark_segment(marks, extent, pair[0], pair[1]);
    }
}

pub fn rasterize_line(raster: &mut SparseRaster, extent: &Extent, line: &[(f64, f64)]) {
    let mut marks = FeatureMarks::new();
    mark_line(&mut marks, extent, line);
    marks.burn_into(raster);
}

pub fn mark_polygon(
    marks: &mut FeatureMarks,
    extent: &Extent,
    rings: &[Vec<(f64, f64)>],
) {
    for ring in rings {
        if ring.len() < 2 {
            continue;
        }
        for pair in ring.windows(2) {
            mark_segment(marks, extent, pair[0], pair[1]);
        }
        if let (Some(first), Some(last)) = (ring.first(), ring.last()) {
            if first != last {
                mark_segment(marks, extent, *last, *first);
            }
        }
    }
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for ring in rings {
        for point in ring {
            min_y = min_y.min(point.1);
            max_y = max_y.max(point.1);
        }
    }
    if !min_y.is_finite() || !max_y.is_finite() {
        return;
    }
    let clamped_min_y = min_y.max(extent.min_y);
    let clamped_max_y = max_y.min(extent.max_y);
    if clamped_min_y >= clamped_max_y {
        return;
    }
    let start_row = (((extent.max_y - clamped_max_y) / extent.resolution).floor() as i64)
        .clamp(0, i64::from(extent.height) - 1);
    let end_row = (((extent.max_y - clamped_min_y) / extent.resolution).ceil() as i64 - 1)
        .clamp(0, i64::from(extent.height) - 1);
    let mut intersections = Vec::new();
    for row in start_row..=end_row {
        let y = extent.max_y - (row as f64 + 0.5) * extent.resolution;
        intersections.clear();
        for ring in rings {
            if ring.len() < 2 {
                continue;
            }
            for index in 0..ring.len() {
                let a = ring[index];
                let b = ring[(index + 1) % ring.len()];
                if (a.1 > y) != (b.1 > y) {
                    let x = a.0 + (y - a.1) * (b.0 - a.0) / (b.1 - a.1);
                    intersections.push(x);
                }
            }
        }
        intersections.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let mut pair_index = 0;
        while pair_index + 1 < intersections.len() {
            let left = intersections[pair_index];
            let right = intersections[pair_index + 1];
            pair_index += 2;
            if right < extent.min_x || left > extent.max_x {
                continue;
            }
            let start_col = (((left - extent.min_x) / extent.resolution - 0.5).ceil() as i64)
                .clamp(0, i64::from(extent.width) - 1);
            let end_col = (((right - extent.min_x) / extent.resolution - 0.5).ceil() as i64 - 1)
                .clamp(0, i64::from(extent.width) - 1);
            if start_col <= end_col {
                for col in start_col..=end_col {
                    marks.mark(extent.width, extent.height, col, row);
                }
            }
        }
    }
}

pub fn rasterize_polygon(raster: &mut SparseRaster, extent: &Extent, rings: &[Vec<(f64, f64)>]) {
    let mut marks = FeatureMarks::new();
    mark_polygon(&mut marks, extent, rings);
    marks.burn_into(raster);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geo::extent_for;

    fn test_extent() -> Extent {
        extent_for((-87.75, 41.80, -87.55, 42.00), 20.0).unwrap()
    }

    #[test]
    fn count_caps_at_255() {
        let mut raster = SparseRaster::new(512, 512);
        for _ in 0..300 {
            raster.burn(1, 1);
        }
        assert_eq!(raster.tiles[&(0, 0)][513], 255);
    }

    #[test]
    fn point_is_burned_in_expected_pixel() {
        let extent = test_extent();
        let mut raster = SparseRaster::new(extent.width, extent.height);
        let point = crate::geo::project(-87.650, 41.880);
        rasterize_point(&mut raster, &extent, point);
        let px = ((point.0 - extent.min_x) / extent.resolution).floor() as i64;
        let py = ((extent.max_y - point.1) / extent.resolution).floor() as i64;
        let tx = (px as u32) / 512;
        let ty = (py as u32) / 512;
        let local = (py as usize % 512) * 512 + (px as usize % 512);
        assert_eq!(raster.tiles[&(tx, ty)][local], 1);
    }

    #[test]
    fn feature_marks_burn_once_per_pixel() {
        let extent = test_extent();
        let mut raster = SparseRaster::new(extent.width, extent.height);
        let mut marks = FeatureMarks::new();
        let ring = vec![
            crate::geo::project(-87.652, 41.882),
            crate::geo::project(-87.648, 41.882),
            crate::geo::project(-87.648, 41.884),
            crate::geo::project(-87.652, 41.884),
            crate::geo::project(-87.652, 41.882),
        ];
        mark_polygon(&mut marks, &extent, &[ring]);
        marks.burn_into(&mut raster);
        let center = crate::geo::project(-87.650, 41.883);
        let px = ((center.0 - extent.min_x) / extent.resolution).floor() as i64;
        let py = ((extent.max_y - center.1) / extent.resolution).floor() as i64;
        let tile = &raster.tiles[&((px as u32) / 512, (py as u32) / 512)];
        let local = (py as usize % 512) * 512 + (px as usize % 512);
        assert_eq!(tile[local], 1);
        assert!(tile.iter().all(|&value| value <= 1));
    }

    #[test]
    fn downsampling_sums_and_clips_2x2() {
        let mut raster = SparseRaster::new(4, 4);
        for _ in 0..100 {
            raster.burn(0, 0);
        }
        for _ in 0..100 {
            raster.burn(1, 0);
        }
        for _ in 0..100 {
            raster.burn(0, 1);
        }
        let next = raster.downsample();
        assert_eq!(next.width, 2);
        assert_eq!(next.height, 2);
        assert_eq!(next.tiles[&(0, 0)][0], 255);
    }

    fn pixel(raster: &SparseRaster, x: u32, y: u32) -> u8 {
        let tx = x / BLOCK_SIZE as u32;
        let ty = y / BLOCK_SIZE as u32;
        raster
            .tiles
            .get(&(tx, ty))
            .map_or(0, |tile| {
                tile[(y as usize % BLOCK_SIZE) * BLOCK_SIZE + x as usize % BLOCK_SIZE]
            })
    }

    fn density_extent(width: u32, height: u32) -> Extent {
        Extent {
            min_x: 0.0,
            min_y: 0.0,
            max_x: f64::from(width),
            max_y: f64::from(height),
            resolution: 1.0,
            width,
            height,
        }
    }

    fn float_pixel(raster: &SparseFloatRaster, x: u32, y: u32) -> f32 {
        let tx = x / BLOCK_SIZE as u32;
        let ty = y / BLOCK_SIZE as u32;
        raster.tiles.get(&(tx, ty)).map_or(0.0, |tile| {
            tile[(y as usize % BLOCK_SIZE) * BLOCK_SIZE + x as usize % BLOCK_SIZE]
        })
    }

    #[test]
    fn kernel_density_rounds_smoothed_counts_without_scaling() {
        let mut raster = SparseRaster::new(9, 9);
        raster.set(4, 4, 10);

        let density = kernel_density(&raster, &density_extent(9, 9), 1.0);

        assert_eq!(pixel(&density, 4, 4), 2);
        assert_eq!(pixel(&density, 5, 4), 1);
        assert_eq!(pixel(&density, 4, 5), 1);
        assert_eq!(pixel(&density, 5, 5), 1);
        assert_eq!(pixel(&density, 6, 4), 0);
    }

    #[test]
    fn float_kernel_density_preserves_fractional_counts() {
        let mut raster = SparseRaster::new(11, 11);
        raster.burn(5, 5);

        let density = kernel_density_float(&raster, &density_extent(11, 11), 1.0);

        let center = float_pixel(&density, 5, 5);
        assert!((center - 0.159_154_9).abs() < 1e-5, "{center}");
        let neighbor = float_pixel(&density, 6, 5);
        assert!((neighbor - 0.096_532_3).abs() < 1e-5, "{neighbor}");
        let diagonal = float_pixel(&density, 6, 6);
        assert!((diagonal - 0.058_549_8).abs() < 1e-5, "{diagonal}");
        let farther = float_pixel(&density, 7, 5);
        assert!((farther - 0.021_539_4).abs() < 1e-5, "{farther}");
        assert_eq!(float_pixel(&density, 10, 5), 0.0);
    }

    #[test]
    fn kernel_score_keeps_source_peak_and_adds_neighbors() {
        let mut raster = SparseRaster::new(11, 11);
        raster.burn(5, 5);

        let score = kernel_score_float(&raster, &density_extent(11, 11), 1.0);

        assert!((float_pixel(&score, 5, 5) - 1.0).abs() < 1e-6);
        assert!((float_pixel(&score, 6, 5) - 0.606_530_66).abs() < 1e-5);
        assert!((float_pixel(&score, 6, 6) - 0.367_879_44).abs() < 1e-5);
        assert!((float_pixel(&score, 7, 5) - 0.135_335_28).abs() < 1e-5);
        assert_eq!(float_pixel(&score, 10, 5), 0.0);

        let quantized = kernel_score(&raster, &density_extent(11, 11), 1.0);
        assert_eq!(pixel(&quantized, 5, 5), 1);
        assert_eq!(pixel(&quantized, 6, 5), 1);
        assert_eq!(pixel(&quantized, 5, 6), 1);
        assert_eq!(pixel(&quantized, 6, 6), 0);
    }

    #[test]
    fn kernel_score_connectivity_uses_uniform_box_sums() {
        let mut raster = SparseRaster::new(11, 11);
        raster.burn(5, 5);

        let eight = kernel_score_connectivity_float(&raster, ScoreConnectivity::Eight, ScoreVariant::Box);
        assert_eq!(float_pixel(&eight, 5, 5), 1.0);
        assert_eq!(float_pixel(&eight, 6, 5), 1.0);
        assert_eq!(float_pixel(&eight, 5, 6), 1.0);
        assert_eq!(float_pixel(&eight, 6, 6), 1.0);
        assert_eq!(float_pixel(&eight, 7, 5), 0.0);
        assert_eq!(float_pixel(&eight, 7, 6), 0.0);

        raster.burn(6, 5);
        let eight = kernel_score_connectivity_float(&raster, ScoreConnectivity::Eight, ScoreVariant::Box);
        assert_eq!(float_pixel(&eight, 5, 5), 2.0);
        assert_eq!(float_pixel(&eight, 6, 5), 2.0);
        assert_eq!(float_pixel(&eight, 7, 5), 1.0);

        assert_eq!(score_connectivity_offsets(ScoreConnectivity::TwentyFour).len(), 25);
        let twenty_four = kernel_score_connectivity_float(&raster, ScoreConnectivity::TwentyFour, ScoreVariant::Box);
        assert_eq!(float_pixel(&twenty_four, 7, 5), 2.0);
        assert_eq!(float_pixel(&twenty_four, 8, 5), 1.0);
        assert_eq!(float_pixel(&twenty_four, 8, 7), 1.0);
        assert_eq!(float_pixel(&twenty_four, 9, 5), 0.0);
        assert_eq!(float_pixel(&twenty_four, 9, 7), 0.0);
    }

    #[test]
    fn score_variants_handle_known_and_empty_cells() {
        let mut raster = SparseRaster::new(11, 11);
        raster.set(4, 4, 3);
        raster.set(4, 5, 5);

        let byte = |variant| {
            kernel_score_connectivity(&raster, ScoreConnectivity::Eight, variant)
        };

        assert_eq!(pixel(&byte(ScoreVariant::Box), 5, 4), 8);
        assert_eq!(pixel(&byte(ScoreVariant::MaxPlus), 5, 4), 5);
        assert_eq!(pixel(&byte(ScoreVariant::Damp), 5, 4), 4);
        assert_eq!(pixel(&byte(ScoreVariant::Weighted), 5, 4), 4);

        assert_eq!(pixel(&byte(ScoreVariant::Box), 4, 4), 8);
        assert_eq!(pixel(&byte(ScoreVariant::MaxPlus), 4, 4), 8);
        assert_eq!(pixel(&byte(ScoreVariant::Damp), 4, 4), 8);
        assert_eq!(pixel(&byte(ScoreVariant::Weighted), 4, 4), 6);

        let mut isolated = SparseRaster::new(11, 11);
        isolated.set(5, 5, 1);
        for variant in [
            ScoreVariant::Box,
            ScoreVariant::MaxPlus,
            ScoreVariant::Damp,
            ScoreVariant::Weighted,
        ] {
            let result = kernel_score_connectivity(&isolated, ScoreConnectivity::Eight, variant);
            for y in 4..=6 {
                for x in 4..=6 {
                    assert_eq!(pixel(&result, x, y), 1, "{variant:?} at {x},{y}");
                }
            }
        }
    }

    #[test]
    fn kernel_density_clamps_at_255() {
        let mut raster = SparseRaster::new(11, 11);
        for y in 0..11 {
            for x in 0..11 {
                raster.set(x, y, 255);
            }
        }

        let density = kernel_density(&raster, &density_extent(11, 11), 1.0);

        assert_eq!(pixel(&density, 5, 5), 255);
    }

    #[test]
    fn downsampling_average_ignores_empty_pixels_and_rounds() {
        let mut raster = SparseRaster::new(4, 4);
        raster.set(0, 0, 1);
        raster.set(1, 0, 2);
        raster.set(2, 1, 100);

        let average = raster.downsample_average();
        assert_eq!(pixel(&average, 0, 0), 2);
        assert_eq!(pixel(&average, 1, 0), 100);

        let summed = raster.downsample();
        assert_eq!(pixel(&summed, 0, 0), 3);
    }

    #[test]
    fn float_downsampling_averages_nonzero_pixels() {
        let mut raster = SparseFloatRaster::new(4, 4);
        raster.set(0, 0, 1.0);
        raster.set(1, 0, 2.0);
        raster.set(2, 1, 0.5);

        let average = raster.downsample_average();

        assert!((float_pixel(&average, 0, 0) - 1.5).abs() < 1e-6);
        assert!((float_pixel(&average, 1, 0) - 0.5).abs() < 1e-6);
    }
}
