use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use osm_renderer::geo::parse_bbox;
use osm_renderer::pipeline::{run, PipelineMode, PreRenderStrategy, RenderOptions};

#[derive(Debug, Parser)]
#[command(about = "Render high-detail OSM count COGs for geotiff_server/Terracotta")]
struct Args {
    /// Input .pbf or .osm extract
    osm_input: PathBuf,
    /// Directory for output COGs
    output_dir: PathBuf,
    /// WGS84 min_lon,min_lat,max_lon,max_lat to render
    #[arg(long, allow_hyphen_values = true)]
    bbox: String,
    /// Web Mercator pixel size in metres (default: 10)
    #[arg(long, default_value_t = 10.0)]
    resolution: f64,
    /// Comma-separated layer names (default: all layers)
    #[arg(long)]
    layers: Option<String>,
    /// Parallel layer workers (default: min(4, CPUs))
    #[arg(long)]
    jobs: Option<usize>,
    /// Parent directory for temporary working files
    #[arg(long)]
    work_dir: Option<PathBuf>,
    /// Keep temporary working files
    #[arg(long)]
    keep_work: bool,
    /// Rendering pipeline: in-memory node index or locations-on-ways streaming
    #[arg(long, value_enum, default_value_t = PipelineMode::InMemory)]
    pipeline: PipelineMode,
    /// Pre-render geometry strategy: exact geometry or full bounding boxes
    #[arg(long, value_enum, default_value_t = PreRenderStrategy::Exact)]
    pre_render: PreRenderStrategy,
    /// Expand each feature footprint by this radius in metres
    #[arg(long, value_name = "METERS", conflicts_with = "buffer_pixels")]
    buffer_m: Option<f64>,
    /// Expand each feature footprint by this radius in pixels
    #[arg(long, value_name = "PIXELS", conflicts_with = "buffer_m")]
    buffer_pixels: Option<u32>,
    /// Exclude polygon features with area >= this many square metres
    #[arg(long, visible_alias = "max-area", value_name = "M2")]
    max_area_m2: Option<f64>,
    /// Exclude line features with length >= this many metres
    #[arg(long, visible_alias = "max-length", value_name = "M")]
    max_length_m: Option<f64>,
    /// Increase logging verbosity (repeat for subprocess output)
    #[arg(short = 'v', long = "verbose", action = clap::ArgAction::Count)]
    verbose: u8,
}

fn main() -> ExitCode {
    let args = Args::parse();
    let bbox = match parse_bbox(&args.bbox) {
        Ok(bbox) => bbox,
        Err(error) => {
            eprintln!("ERROR: {error}");
            return ExitCode::from(2);
        }
    };
    if args.resolution <= 0.0 || !args.resolution.is_finite() {
        eprintln!("ERROR: resolution must be positive");
        return ExitCode::from(2);
    }
    let jobs = args
        .jobs
        .unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).min(4));
    if jobs == 0 {
        eprintln!("ERROR: jobs must be positive");
        return ExitCode::from(2);
    }
    if let Some(buffer_m) = args.buffer_m {
        if !buffer_m.is_finite() || buffer_m < 0.0 {
            eprintln!("ERROR: buffer-m must be non-negative");
            return ExitCode::from(2);
        }
    }
    if let Some(max_area_m2) = args.max_area_m2 {
        if !max_area_m2.is_finite() || max_area_m2 <= 0.0 {
            eprintln!("ERROR: max-area-m2 must be positive");
            return ExitCode::from(2);
        }
    }
    if let Some(max_length_m) = args.max_length_m {
        if !max_length_m.is_finite() || max_length_m <= 0.0 {
            eprintln!("ERROR: max-length-m must be positive");
            return ExitCode::from(2);
        }
    }
    let options = RenderOptions {
        osm_input: args.osm_input,
        output_dir: args.output_dir,
        bbox,
        resolution: args.resolution,
        layers: args.layers,
        jobs,
        work_dir: args.work_dir,
        keep_work: args.keep_work,
        verbose: args.verbose,
        pipeline: args.pipeline,
        pre_render: args.pre_render,
        buffer_m: args.buffer_m,
        buffer_pixels: args.buffer_pixels,
        max_area_m2: args.max_area_m2,
        max_length_m: args.max_length_m,
    };
    match run(&options) {
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => {
            let message = format!("{error:#}");
            eprintln!("ERROR: {message}");
            if message.starts_with("unknown layer")
                || message.starts_with("no layer names")
                || message.starts_with("OSM input does not exist")
            {
                ExitCode::from(2)
            } else {
                ExitCode::from(1)
            }
        }
    }
}
