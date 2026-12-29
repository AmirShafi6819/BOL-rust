//! Binary entry point for the BOL-rust Linux client (`IMPL-014`).

use std::process::ExitCode;

use bol_client::app::{AppConfig, USAGE, run};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let config = match AppConfig::parse_args(args) {
        Ok(config) => config,
        Err(message) => {
            eprintln!("bol-client: {message}");
            return ExitCode::FAILURE;
        }
    };
    match run(config) {
        Ok(summary) => {
            println!(
                "bol-client: rendered {} frame(s) on \"{}\" ({:?}) with {} chunk(s) / \
                 {} mesh(es) (last frame: {} drawn, {} frustum-culled)",
                summary.frames_rendered,
                summary.adapter_name,
                summary.adapter_summary,
                summary.chunk_count,
                summary.mesh_count,
                summary.drawn_meshes,
                summary.culled_meshes
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("bol-client: {error}");
            ExitCode::FAILURE
        }
    }
}
