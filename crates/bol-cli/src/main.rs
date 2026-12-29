//! Headless Linux CLI diagnostic utility for **BOL-rust**.
//!
//! Supported subcommands:
//! - `bol-cli version` — prints target Bedrock/protocol/RakNet versions
//! - `bol-cli ping <host:port>` — resolves IPv4/IPv6/DNS and performs a real
//!   RakNet `0x01`/`0x1C` Unconnected Ping probe

use bol_core::TargetVersion;
use bol_raknet::{ping_server, resolve_server};
use std::env;
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("version") | None => {
            println!(
                "BOL-rust {} (primary target: {} | compat: {} | protocol: {} | RakNet: {})",
                env!("CARGO_PKG_VERSION"),
                TargetVersion::V1_21_51,
                TargetVersion::V1_21_50,
                TargetVersion::V1_21_51.protocol_version(),
                TargetVersion::V1_21_51.raknet_version(),
            );
            ExitCode::SUCCESS
        }
        Some("ping") => {
            let Some(addr_str) = args.get(1) else {
                eprintln!("usage: bol-cli ping <host:port>");
                return ExitCode::FAILURE;
            };
            let targets = match resolve_server(addr_str) {
                Ok(t) if !t.is_empty() => t,
                Ok(_) => {
                    eprintln!("no addresses resolved for {addr_str}");
                    return ExitCode::FAILURE;
                }
                Err(e) => {
                    eprintln!("DNS resolution failed for {addr_str}: {e}");
                    return ExitCode::FAILURE;
                }
            };
            let target = targets[0];
            let guid = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos() as u64;
            match ping_server(target, guid, Duration::from_secs(3)) {
                Ok(Ok(motd)) => {
                    println!(
                        "{} -> {} | {} | protocol={:?} | version={} | players={:?}/{:?} | mode={}",
                        target,
                        motd.edition,
                        motd.motd_line1,
                        motd.protocol_version,
                        motd.version_name,
                        motd.player_count,
                        motd.max_players,
                        motd.game_mode,
                    );
                    ExitCode::SUCCESS
                }
                Ok(Err(e)) => {
                    eprintln!("invalid pong from {target}: {e}");
                    ExitCode::FAILURE
                }
                Err(e) => {
                    eprintln!("ping failed for {target}: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some(other) => {
            eprintln!("unknown subcommand '{other}' (expected: version | ping <host:port>)");
            ExitCode::FAILURE
        }
    }
}
