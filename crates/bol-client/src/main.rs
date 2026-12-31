//! Binary entry point for the BOL-rust Linux client (`IMPL-014`).

use std::process::ExitCode;

use bol_client::app::{AppConfig, USAGE, run};

/// Sum of the first three channel bytes of one RGBA pixel; channel order
/// (RGB vs BGR) does not matter for a brightness comparison.
fn pixel_brightness(frame: &bol_render::renderer::CapturedFrame, x: u32, y: u32) -> u32 {
    let index = (y as usize * frame.width as usize + x as usize) * 4;
    let px = &frame.pixels[index..index + 4];
    u32::from(px[0]) + u32::from(px[1]) + u32::from(px[2])
}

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
                "bol-client: rendered {} frame(s) on \"{}\" ({:?}) with {} mesh bucket(s) \
                 across {} subchunk(s)",
                summary.frames_rendered,
                summary.adapter_name,
                summary.adapter_summary,
                summary.mesh_count,
                summary.subchunk_count
            );
            if let Some(elapsed) = summary.elapsed {
                let seconds = elapsed.as_secs_f64();
                let fps = f64::from(summary.frames_rendered) / seconds.max(1e-9);
                println!(
                    "bol-client: frame time: {seconds:.3}s total ({fps:.1} fps over {} frame(s))",
                    summary.frames_rendered
                );
            }
            if let Some(frame) = &summary.last_frame {
                let center = pixel_brightness(frame, frame.width / 2, frame.height / 2);
                let corner = pixel_brightness(frame, 0, 0);
                // A clear-only render may be bright. Count RGB differences independently
                // of channel order and ignore the surface alpha channel.
                let varied = frame
                    .pixels
                    .chunks_exact(4)
                    .filter(|pixel| pixel[..3] != frame.pixels[..3])
                    .count();
                println!("bol-client: pixels differing from corner={varied}");
                println!(
                    "bol-client: captured frame {}x{}: center_brightness={center} corner_brightness={corner}",
                    frame.width, frame.height
                );
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("bol-client: {error}");
            ExitCode::FAILURE
        }
    }
}
