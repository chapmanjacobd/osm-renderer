use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use osm_renderer::catalog::{Catalog, select_layers};
use osm_renderer::relations::{cache_matches, collect_relations};

#[derive(Debug, Parser)]
#[command(about = "Extract cached relation metadata for osm-renderer")]
struct Args {
    /// Input .pbf or .osm extract
    osm_input: PathBuf,
    /// Output relation cache path
    cache: PathBuf,
    /// Comma-separated layer names (default: all layers)
    #[arg(long)]
    layers: Option<String>,
    /// Keep an existing matching cache without rescanning the input
    #[arg(long)]
    reuse: bool,
}

fn main() -> ExitCode {
    let args = Args::parse();
    let result = (|| -> anyhow::Result<()> {
        let catalog = Catalog::load_embedded()?;
        let selected = select_layers(&catalog, args.layers.as_deref())?;
        if args.reuse && cache_matches(&args.cache, &selected)? {
            eprintln!("INFO: reusing relation cache {}", args.cache.display());
            return Ok(());
        }
        if !args.osm_input.is_file() {
            anyhow::bail!("OSM input does not exist: {}", args.osm_input.display());
        }
        eprintln!(
            "INFO: extracting relation metadata from {}",
            args.osm_input.display()
        );
        let metadata = collect_relations(&args.osm_input, &catalog, &selected)?;
        metadata.write_to(&args.cache)?;
        eprintln!(
            "INFO: wrote {} relation(s) to {}",
            metadata.relations.len(),
            args.cache.display()
        );
        Ok(())
    })();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("ERROR: {error:#}");
            if error.to_string().starts_with("unknown layer")
                || error.to_string().starts_with("no layer names")
            {
                ExitCode::from(2)
            } else {
                ExitCode::from(1)
            }
        }
    }
}
