use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use osm_renderer::geo::parse_bbox;
use osm_renderer::pipeline::{run, PipelineMode, RenderOptions};
use osm_renderer::raster::ScoreConnectivity;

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
    /// Render Gaussian-smoothed kernel density instead of counts
    #[arg(long)]
    density: bool,
    /// Keep density as Float32 values instead of rounded Byte counts
    #[arg(long)]
    density_float: bool,
    /// Gaussian sigma in metres for --density (default: resolution)
    #[arg(long)]
    density_sigma_m: Option<f64>,
    /// Render an unnormalized decaying proximity score instead of counts
    #[arg(long)]
    score: bool,
    /// Keep score as Float32 values instead of rounded Byte scores
    #[arg(long)]
    score_float: bool,
    /// Gaussian sigma in metres for --score (default: resolution)
    #[arg(long)]
    score_sigma_m: Option<f64>,
    /// Restrict --score to a uniform 4-, 8- (3x3), or 24-connected (5x5) box sum
    #[arg(long, value_enum)]
    score_connectivity: Option<ScoreConnectivity>,
    /// Render in a single streaming pass as spatial tiles of this many interior pixels
    #[arg(long)]
    tile_size: Option<u32>,
    /// Halo cells around each tiled extent (default: 1)
    #[arg(long, default_value_t = 1)]
    halo_cells: u32,
    /// Read or create cached relation metadata at this path
    #[arg(long)]
    relations_cache: Option<PathBuf>,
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
    if args.density && args.score {
        eprintln!("ERROR: --density and --score are mutually exclusive");
        return ExitCode::from(2);
    }
    if (args.density_sigma_m.is_some() || args.density_float) && !args.density {
        eprintln!("ERROR: density options require --density");
        return ExitCode::from(2);
    }
    if (args.score_sigma_m.is_some() || args.score_float || args.score_connectivity.is_some())
        && !args.score
    {
        eprintln!("ERROR: score options require --score");
        return ExitCode::from(2);
    }
    if args.score_sigma_m.is_some() && args.score_connectivity.is_some() {
        eprintln!("ERROR: --score-sigma-m cannot be combined with --score-connectivity");
        return ExitCode::from(2);
    }
    if let Some(sigma) = args.density_sigma_m
        && (sigma <= 0.0 || !sigma.is_finite())
    {
        eprintln!("ERROR: density sigma must be positive");
        return ExitCode::from(2);
    }
    if let Some(sigma) = args.score_sigma_m
        && (sigma <= 0.0 || !sigma.is_finite())
    {
        eprintln!("ERROR: score sigma must be positive");
        return ExitCode::from(2);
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
        density: args.density,
        density_float: args.density_float,
        density_sigma_m: args.density_sigma_m,
        score: args.score,
        score_float: args.score_float,
        score_sigma_m: args.score_sigma_m,
        score_connectivity: args.score_connectivity,
        tile_size: args.tile_size,
        halo_cells: args.halo_cells,
        relations_cache: args.relations_cache,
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
