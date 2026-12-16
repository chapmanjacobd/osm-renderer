use std::collections::HashMap;

use crate::geo::Extent;

pub const BLOCK_SIZE: usize = 512;
pub const MAX_PIXEL_VALUE: u8 = 255;
pub const TILE_PIXELS: usize = BLOCK_SIZE * BLOCK_SIZE;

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

    pub fn downsample(&self) -> SparseRaster {
        let next_width = self.width.div_ceil(2);
        let next_height = self.height.div_ceil(2);
        let mut next = SparseRaster::new(next_width, next_height);
        let mut keys: Vec<(u32, u32)> = self.tiles.keys().copied().collect();
        keys.sort_unstable();
        for (tx, ty) in keys {
            let tile = &self.tiles[&(tx, ty)];
            let tile_x0 = tx as usize * BLOCK_SIZE;
            let tile_y0 = ty as usize * BLOCK_SIZE;
            let mut next_tiles: HashMap<(u32, u32), Vec<u8>> = HashMap::new();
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
                    let output = next_tiles
                        .entry((next_tx, next_ty))
                        .or_insert_with(|| vec![0u8; TILE_PIXELS]);
                    let index = next_local_y * BLOCK_SIZE + next_local_x;
                    let sum = u16::from(output[index]) + u16::from(value);
                    output[index] = sum.min(u16::from(MAX_PIXEL_VALUE)) as u8;
                }
            }
            for (key, data) in next_tiles {
                let target = next
                    .tiles
                    .entry(key)
                    .or_insert_with(|| vec![0u8; TILE_PIXELS]);
                for (dst, src) in target.iter_mut().zip(data.iter()) {
                    let sum = u16::from(*dst) + u16::from(*src);
                    *dst = sum.min(u16::from(MAX_PIXEL_VALUE)) as u8;
                }
            }
        }
        next
    }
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

    pub fn expand(&mut self, extent: &Extent, radius_pixels: u32) {
        if radius_pixels == 0 || self.pixels.is_empty() {
            return;
        }
        let radius = i64::from(radius_pixels);
        let mut offsets = Vec::new();
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                if dx * dx + dy * dy <= radius * radius {
                    offsets.push((dx, dy));
                }
            }
        }
        let mut expanded = Vec::with_capacity(self.pixels.len() * offsets.len());
        for code in &self.pixels {
            let x = (code & 0xffff_ffff) as i64;
            let y = (code >> 32) as i64;
            for &(dx, dy) in &offsets {
                let nx = x + dx;
                let ny = y + dy;
                if nx >= 0
                    && ny >= 0
                    && nx < i64::from(extent.width)
                    && ny < i64::from(extent.height)
                {
                    expanded.push(((ny as u64) << 32) | (nx as u64 & 0xffff_ffff));
                }
            }
        }
        self.pixels = expanded;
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
}
