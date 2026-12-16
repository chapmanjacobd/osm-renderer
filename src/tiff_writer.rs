use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use anyhow::{Context, Result};
use flate2::write::ZlibEncoder;
use flate2::Compression;
use tiff::encoder::{TiffEncoder, TiffKindBig};
use tiff::tags::Tag;

use crate::geo::Extent;
use crate::raster::{DownsampleMode, SparseFloatRaster, SparseRaster, BLOCK_SIZE};

fn geokeys() -> Vec<u16> {
    vec![
        1, 1, 0, 3, // version, revision, minor, number of keys
        1024, 0, 1, 1, // GTModelTypeGeoKey = ModelTypeProjected
        1025, 0, 1, 1, // GTRasterTypeGeoKey = RasterPixelIsArea
        3072, 0, 1, 3857, // ProjectedCSTypeGeoKey = EPSG:3857
    ]
}

fn compress_tile(tile: &[u8]) -> Result<Vec<u8>> {
    let mut predicted = vec![0u8; tile.len()];
    for row_index in 0..BLOCK_SIZE {
        let row = &tile[row_index * BLOCK_SIZE..(row_index + 1) * BLOCK_SIZE];
        let out = &mut predicted[row_index * BLOCK_SIZE..(row_index + 1) * BLOCK_SIZE];
        out[0] = row[0];
        for index in 1..BLOCK_SIZE {
            out[index] = row[index].wrapping_sub(row[index - 1]);
        }
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::new(6));
    encoder.write_all(&predicted)?;
    encoder.finish().context("compress tile")
}

fn compress_float_tile(tile: &[f32]) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(tile.len() * 4);
    for &value in tile {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::new(6));
    encoder.write_all(&bytes)?;
    encoder.finish().context("compress float tile")
}

fn write_float_page<W: Write + std::io::Seek>(
    tiff: &mut TiffEncoder<W, TiffKindBig>,
    raster: &SparseFloatRaster,
    extent: Option<&Extent>,
    overview: bool,
) -> Result<()> {
    let grid_x = raster.width.div_ceil(BLOCK_SIZE as u32);
    let grid_y = raster.height.div_ceil(BLOCK_SIZE as u32);
    let tile_count = (grid_x as usize) * (grid_y as usize);
    let mut offsets = vec![0u64; tile_count];
    let mut byte_counts = vec![0u64; tile_count];
    let mut directory = tiff.image_directory()?;
    directory.write_tag(Tag::ImageWidth, raster.width)?;
    directory.write_tag(Tag::ImageLength, raster.height)?;
    directory.write_tag(Tag::BitsPerSample, 32u16)?;
    directory.write_tag(Tag::Compression, 8u16)?;
    directory.write_tag(Tag::PhotometricInterpretation, 1u16)?;
    directory.write_tag(Tag::SamplesPerPixel, 1u16)?;
    directory.write_tag(Tag::PlanarConfiguration, 1u16)?;
    directory.write_tag(Tag::SampleFormat, 3u16)?;
    directory.write_tag(Tag::TileWidth, BLOCK_SIZE as u32)?;
    directory.write_tag(Tag::TileLength, BLOCK_SIZE as u32)?;
    if overview {
        directory.write_tag(Tag::NewSubfileType, 1u32)?;
    }
    if let Some(extent) = extent {
        let pixel_scale = [extent.resolution, extent.resolution, 0.0f64];
        directory.write_tag(Tag::ModelPixelScaleTag, pixel_scale.as_slice())?;
        let tiepoint = [0.0f64, 0.0, 0.0, extent.min_x, extent.max_y, 0.0];
        directory.write_tag(Tag::ModelTiepointTag, tiepoint.as_slice())?;
        let keys = geokeys();
        directory.write_tag(Tag::GeoKeyDirectoryTag, keys.as_slice())?;
        directory.write_tag(Tag::GdalNodata, "0")?;
    }
    let mut keys: Vec<(u32, u32)> = raster.tiles.keys().copied().collect();
    keys.sort_unstable_by_key(|&(tx, ty)| ty * grid_x + tx);
    for (tx, ty) in keys {
        if tx >= grid_x || ty >= grid_y {
            continue;
        }
        let tile = &raster.tiles[&(tx, ty)];
        let compressed = compress_float_tile(tile)?;
        let offset = directory.write_data(compressed.as_slice())?;
        let tile_index = (ty * grid_x + tx) as usize;
        offsets[tile_index] = offset;
        byte_counts[tile_index] = compressed.len() as u64;
    }
    directory.write_tag(Tag::TileOffsets, offsets.as_slice())?;
    directory.write_tag(Tag::TileByteCounts, byte_counts.as_slice())?;
    directory.finish()?;
    Ok(())
}

fn write_page<W: Write + std::io::Seek>(
    tiff: &mut TiffEncoder<W, TiffKindBig>,
    raster: &SparseRaster,
    extent: Option<&Extent>,
    overview: bool,
) -> Result<()> {
    let grid_x = raster.width.div_ceil(BLOCK_SIZE as u32);
    let grid_y = raster.height.div_ceil(BLOCK_SIZE as u32);
    let tile_count = (grid_x as usize) * (grid_y as usize);
    let mut offsets = vec![0u64; tile_count];
    let mut byte_counts = vec![0u64; tile_count];
    let mut directory = tiff.image_directory()?;
    directory.write_tag(Tag::ImageWidth, raster.width)?;
    directory.write_tag(Tag::ImageLength, raster.height)?;
    directory.write_tag(Tag::BitsPerSample, 8u16)?;
    directory.write_tag(Tag::Compression, 8u16)?;
    directory.write_tag(Tag::PhotometricInterpretation, 1u16)?;
    directory.write_tag(Tag::SamplesPerPixel, 1u16)?;
    directory.write_tag(Tag::PlanarConfiguration, 1u16)?;
    directory.write_tag(Tag::Predictor, 2u16)?;
    directory.write_tag(Tag::SampleFormat, 1u16)?;
    directory.write_tag(Tag::TileWidth, BLOCK_SIZE as u32)?;
    directory.write_tag(Tag::TileLength, BLOCK_SIZE as u32)?;
    if overview {
        directory.write_tag(Tag::NewSubfileType, 1u32)?;
    }
    if let Some(extent) = extent {
        let pixel_scale = [extent.resolution, extent.resolution, 0.0f64];
        directory.write_tag(Tag::ModelPixelScaleTag, pixel_scale.as_slice())?;
        let tiepoint = [0.0f64, 0.0, 0.0, extent.min_x, extent.max_y, 0.0];
        directory.write_tag(Tag::ModelTiepointTag, tiepoint.as_slice())?;
        let keys = geokeys();
        directory.write_tag(Tag::GeoKeyDirectoryTag, keys.as_slice())?;
        directory.write_tag(Tag::GdalNodata, "0")?;
    }
    let mut keys: Vec<(u32, u32)> = raster.tiles.keys().copied().collect();
    keys.sort_unstable_by_key(|&(tx, ty)| ty * grid_x + tx);
    for (tx, ty) in keys {
        if tx >= grid_x || ty >= grid_y {
            continue;
        }
        let tile = &raster.tiles[&(tx, ty)];
        let compressed = compress_tile(tile)?;
        let offset = directory.write_data(compressed.as_slice())?;
        let tile_index = (ty * grid_x + tx) as usize;
        offsets[tile_index] = offset;
        byte_counts[tile_index] = compressed.len() as u64;
    }
    directory.write_tag(Tag::TileOffsets, offsets.as_slice())?;
    directory.write_tag(Tag::TileByteCounts, byte_counts.as_slice())?;
    directory.finish()?;
    Ok(())
}

pub fn write_cog_source(
    path: &Path,
    extent: &Extent,
    base: SparseRaster,
    mode: DownsampleMode,
) -> Result<()> {
    let file = File::create(path).with_context(|| format!("create {}", path.display()))?;
    let writer = BufWriter::new(file);
    let mut tiff = TiffEncoder::new_big(writer)?;
    let mut current = base;
    let mut first = true;
    loop {
        write_page(&mut tiff, &current, first.then_some(extent), !first)?;
        first = false;
        if current.width <= 1 && current.height <= 1 {
            break;
        }
        let next = match mode {
            DownsampleMode::Sum => current.downsample(),
            DownsampleMode::Average => current.downsample_average(),
        };
        if next.width == current.width && next.height == current.height {
            break;
        }
        current = next;
    }
    Ok(())
}

pub fn write_cog_source_float(
    path: &Path,
    extent: &Extent,
    base: SparseFloatRaster,
) -> Result<()> {
    let file = File::create(path).with_context(|| format!("create {}", path.display()))?;
    let writer = BufWriter::new(file);
    let mut tiff = TiffEncoder::new_big(writer)?;
    let mut current = base;
    let mut first = true;
    loop {
        write_float_page(&mut tiff, &current, first.then_some(extent), !first)?;
        first = false;
        if current.width <= 1 && current.height <= 1 {
            break;
        }
        let next = current.downsample_average();
        if next.width == current.width && next.height == current.height {
            break;
        }
        current = next;
    }
    Ok(())
}
