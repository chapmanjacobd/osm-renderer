use anyhow::{bail, Result};

pub const EARTH_RADIUS: f64 = 6_378_137.0;
pub const MAX_MERCATOR_LAT: f64 = 85.051_128_779_806_59;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Extent {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
    pub resolution: f64,
    pub width: u32,
    pub height: u32,
}

pub fn parse_bbox(value: &str) -> Result<(f64, f64, f64, f64)> {
    let parts: Vec<f64> = value
        .split(',')
        .map(|part| part.trim().parse::<f64>())
        .collect::<std::result::Result<_, _>>()?;
    if parts.len() != 4 {
        bail!("bbox must be min_lon,min_lat,max_lon,max_lat");
    }
    let (min_lon, min_lat, max_lon, max_lat) = (parts[0], parts[1], parts[2], parts[3]);
    if !parts.iter().all(|value| value.is_finite())
        || !(-180.0..=180.0).contains(&min_lon)
        || !(-180.0..=180.0).contains(&max_lon)
        || !(-MAX_MERCATOR_LAT..=MAX_MERCATOR_LAT).contains(&min_lat)
        || !(-MAX_MERCATOR_LAT..=MAX_MERCATOR_LAT).contains(&max_lat)
        || min_lon >= max_lon
        || min_lat >= max_lat
    {
        bail!("bbox must be min_lon,min_lat,max_lon,max_lat within valid ranges");
    }
    Ok((min_lon, min_lat, max_lon, max_lat))
}

pub fn project(lon: f64, lat: f64) -> (f64, f64) {
    let x = lon.to_radians() * EARTH_RADIUS;
    let y = ((std::f64::consts::FRAC_PI_4 + lat.to_radians() / 2.0).tan()).ln()
        * EARTH_RADIUS;
    (x, y)
}

pub fn extent_for(
    bbox: (f64, f64, f64, f64),
    resolution: f64,
) -> Result<Extent> {
    if resolution <= 0.0 || !resolution.is_finite() {
        bail!("resolution must be positive");
    }
    let (min_lon, min_lat, max_lon, max_lat) = bbox;
    let (min_x, min_y) = project(min_lon, min_lat);
    let (max_x, max_y) = project(max_lon, max_lat);
    let min_x = (min_x / resolution).floor() * resolution;
    let min_y = (min_y / resolution).floor() * resolution;
    let max_x = (max_x / resolution).ceil() * resolution;
    let max_y = (max_y / resolution).ceil() * resolution;
    let width = ((max_x - min_x) / resolution).round();
    let height = ((max_y - min_y) / resolution).round();
    if width <= 0.0 || height <= 0.0 {
        bail!("computed raster extent is empty");
    }
    if width > f64::from(u32::MAX) || height > f64::from(u32::MAX) {
        bail!("computed raster extent exceeds u32 pixel dimensions");
    }
    Ok(Extent {
        min_x,
        min_y,
        max_x,
        max_y,
        resolution,
        width: width as u32,
        height: height as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_mercator_known_points() {
        let (x, y) = project(-180.0, 0.0);
        assert!((x - -20_037_508.342_789_244).abs() < 1e-6);
        assert!(y.abs() < 1e-9);
        let (_, y) = project(0.0, 85.051_128_779_806_59);
        assert!((y - 20_037_508.342_789_244).abs() < 1e-3);
    }

    #[test]
    fn extent_snaps_outward_to_resolution() {
        let extent = extent_for((-87.75, 41.80, -87.55, 42.00), 20.0).unwrap();
        assert!(extent.width > 0 && extent.height > 0);
        assert_eq!(
            extent.width as f64,
            ((extent.max_x - extent.min_x) / 20.0).round()
        );
    }

    #[test]
    fn rejects_extent_wider_than_u32_pixels() {
        let world = (-180.0, -MAX_MERCATOR_LAT, 180.0, MAX_MERCATOR_LAT);
        assert!(extent_for(world, 0.001).is_err());
    }

    #[test]
    fn rejects_bad_bboxes() {
        assert!(parse_bbox("-87.75,41.80,-87.55").is_err());
        assert!(parse_bbox("-87.55,41.80,-87.75,42.0").is_err());
        assert!(parse_bbox("-87.75,-90,-87.55,42").is_err());
    }

    #[test]
    fn accepts_web_mercator_latitude_limit() {
        let bbox = format!("-180,-{MAX_MERCATOR_LAT},180,{MAX_MERCATOR_LAT}");
        assert!(parse_bbox(&bbox).is_ok());
        let beyond = format!("-180,-{},180,{}", MAX_MERCATOR_LAT + 1e-6, MAX_MERCATOR_LAT + 1e-6);
        assert!(parse_bbox(&beyond).is_err());
    }
}
