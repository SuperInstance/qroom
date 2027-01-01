//! `qroomd` — the daemon, the CLI and the LAN page of the room kernel.
//!
//! One binary, one state directory, one log. `serve` runs the kernel on its
//! own thread behind an HTTP+WebSocket surface with the page at `/`; the other
//! commands read that directory (`pair`, `logs`) or talk to a daemon over
//! the LAN (`rpc`, `apps`, `forge`, `mcp`). Everything is JSON on stdout,
//! diagnostics on stderr, and a refusal is a receipt, not a stack trace.
//!
//! What is simulated in 0.1: the MCU plane. `--sim MODEL` fits apps to the
//! simulated board and runs them on the simulated MCU; without it, the board
//! is probed for its profile but the MCU is still simulated (the banner says
//! so). The `arduino-router` bridge is the first task of the hardware phase.

#![forbid(unsafe_code)]

mod args;
mod remote;

use std::io::{self, Write};
use std::net::TcpListener;
use std::path::Path;
use std::time::Duration;

use args::{Cli, Command, Global, Serve};
use qroom_core::codec::hex_encode;
use qroom_core::json::Json;
use qroom_forge::kernel::{spawn, KernelConfig};
use qroom_hal::{probe, sim_board, SimBridge};
use qroom_mcp::HttpKernel;
use remote::Remote;

/// The page, as one file with its CSS and JS inline.
pub const PAGE: &str = include_str!("../shell/index.html");

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let cli = match args::parse(&argv) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("qroomd: {e}\n\n{}", args::usage());
            std::process::exit(2);
        }
    };
    let code = match run(cli) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("qroomd: {e}");
            1
        }
    };
    let _ = io::stdout().flush();
    std::process::exit(code);
}

fn run(cli: Cli) -> Result<i32, String> {
    match cli.command {
        Command::Help => {
            println!("{}", args::usage());
            Ok(0)
        }
        Command::Version => {
            println!("qroomd {}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
        Command::Serve(s) => serve(cli.global, s),
        Command::Probe { sim, sim_profile } => {
            if let Some(name) = &sim_profile {
                let profile = qroom_hal::SimProfile::builtin(name)?;
                println!("{}", profile.to_json().pretty());
                return Ok(0);
            }
            let board = board_of(sim.as_deref(), None, None)?;
            println!("{}", board.to_json().pretty());
            Ok(0)
        }
        Command::Pair => {
            let path = cli.global.state.join("pairing.code");
            match std::fs::read_to_string(&path) {
                Ok(s) if !s.trim().is_empty() => {
                    println!("{}", s.trim());
                    Ok(0)
                }
                _ => Err(format!(
                    "no pairing code in {} (start `qroomd serve` first, or delete a stale one)",
                    cli.global.state.display()
                )),
            }
        }
        Command::Logs {
            since,
            limit,
            observations,
        } => logs(&cli.global.state, since, limit, observations),
        Command::Rpc { action, args } => {
            let r = Remote::from(&cli.global)?;
            let receipt = r.call(&action, args)?;
            println!("{}", receipt.pretty());
            Ok(if receipt.bool("ok") == Some(true) {
                0
            } else {
                1
            })
        }
        Command::Apps => {
            let r = Remote::from(&cli.global)?;
            let receipt = r.call("app.list", Json::Null)?;
            if receipt.bool("ok") != Some(true) {
                println!("{}", receipt.pretty());
                return Ok(1);
            }
            let apps = receipt.get("result").ok_or("no result")?;
            for (slot, key) in [
                ("active", "active"),
                ("staged", "staged"),
                ("fallback", "previous"),
            ] {
                let d = apps.get(key).cloned().unwrap_or(Json::Null);
                if d.is_null() {
                    println!("{slot:<8} —");
                } else {
                    println!(
                        "{slot:<8} {} {} @ {} ({})",
                        d.str("app").unwrap_or("?"),
                        d.str("version").unwrap_or("?"),
                        d.str("slot").unwrap_or("?"),
                        d.str("digest")
                            .unwrap_or("")
                            .chars()
                            .take(12)
                            .collect::<String>()
                    );
                }
            }
            let mut installed: Vec<String> = apps
                .list("apps")
                .unwrap()
                .iter()
                .map(|a| {
                    format!(
                        "{} {} [{}]",
                        a.str("app").unwrap_or("?"),
                        a.str("version").unwrap_or("?"),
                        a.str("state").unwrap_or("?")
                    )
                })
                .collect();
            installed.sort();
            println!(
                "installed: {}",
                if installed.is_empty() {
                    "none".into()
                } else {
                    installed.join(", ")
                }
            );
            Ok(0)
        }
        Command::Install { file } => {
            let r = Remote::from(&cli.global)?;
            let body = read_json(Path::new(&file))?;
            let receipt = r.call("app.install", body)?;
            println!("{}", receipt.pretty());
            Ok(if receipt.bool("ok") == Some(true) {
                0
            } else {
                1
            })
        }
        Command::Trial | Command::Promote => {
            let r = Remote::from(&cli.global)?;
            let action = if matches!(cli.command, Command::Trial) {
                "app.trial"
            } else {
                "app.promote"
            };
            let receipt = r.call(action, Json::Null)?;
            println!("{}", receipt.pretty());
            Ok(if receipt.bool("ok") == Some(true) {
                0
            } else {
                1
            })
        }
        Command::Rollback { reason } => {
            let r = Remote::from(&cli.global)?;
            let args = reason.map_or(Json::Null, |why| Json::obj(vec![("reason", Json::s(why))]));
            let receipt = r.call("app.rollback", args)?;
            println!("{}", receipt.pretty());
            Ok(if receipt.bool("ok") == Some(true) {
                0
            } else {
                1
            })
        }
        Command::Forge { file } => {
            let r = Remote::from(&cli.global)?;
            let task = read_json(Path::new(&file))?;
            let (status, out) = r.forge(&task)?;
            println!("{out}");
            Ok(if status == 200 { 0 } else { 1 })
        }
        Command::Mcp => {
            let r = Remote::from(&cli.global)?;
            let client = HttpKernel::new(&r.endpoint, &r.token)?;
            // Nothing else may ever reach stdout from here on.
            qroom_mcp::server::serve_stdio(Box::new(client)).map_err(|e| e.to_string())?;
            Ok(0)
        }
        Command::Discover { seconds } => {
            let rooms = qroom_net::browse(Duration::from_secs(seconds.clamp(1, 60)))
                .map_err(|e| format!("cannot browse: {e}"))?;
            if rooms.is_empty() {
                eprintln!("no rooms found in {seconds}s");
                return Ok(1);
            }
            for r in &rooms {
                println!(
                    "{}\t{}\t{}\t{}\t{}",
                    r.instance, r.room, r.model, r.version, r.port
                );
            }
            Ok(0)
        }
        Command::Whoami => {
            let r = Remote::from(&cli.global)?;
            let receipt = r.call("session.whoami", Json::Null)?;
            println!("{}", receipt.pretty());
            Ok(if receipt.bool("ok") == Some(true) {
                0
            } else {
                1
            })
        }
    }
}

fn read_json(path: &Path) -> Result<Json, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Json::parse(&text).map_err(|e| format!("{} is not JSON: {e}", path.display()))
}

/// The board the kernel is responsible for.
fn board_of(
    sim: Option<&str>,
    ram: Option<u32>,
    storage: Option<u32>,
) -> Result<qroom_core::board::BoardProfile, String> {
    match sim {
        None => Ok(probe::probe()),
        Some(m) => {
            let model = m.to_ascii_lowercase();
            let (default_ram, default_storage) = match model.as_str() {
                "uno-q" | "unq" | "uno_q" => (2048, 16384),
                "ventuno-q" | "ventuno_q" | "ventunoq" => (8192, 32768),
                other => return Err(format!("--sim is uno-q or ventuno-q, not {other:?}")),
            };
            Ok(sim_board(
                &model.replace('_', "-"),
                ram.unwrap_or(default_ram),
                storage.unwrap_or(default_storage),
            ))
        }
    }
}

fn serve(global: Global, s: Serve) -> Result<i32, String> {
    let zoo = match &s.sim_profile {
        None => None,
        Some(name) => Some(qroom_hal::SimProfile::builtin(name)?),
    };
    let board = match &zoo {
        Some(p) => p.board.clone(),
        None => board_of(s.sim.as_deref(), s.ram, s.storage)?,
    };
    let mut cfg = KernelConfig::new(&global.state, board.clone());
    cfg.approval = s.approval;
    cfg.shell_enabled = s.shell;
    cfg.pairing_code = s.pairing_code.clone();
    cfg.sim_clock = s.sim_clock;
    cfg.sim_profile = zoo.clone();
    if let Some((name, url, bearer)) = s.model {
        cfg.model = Some(std::sync::Arc::new(
            qroom_net::HttpModel::new(&name, &url, bearer.as_deref())
                .map_err(|e| format!("--model: {e}"))?,
        ));
    }
    let probed = s.sim.is_none() && zoo.is_none();
    let bridge: Box<dyn qroom_hal::Bridge> = match &zoo {
        Some(p) => Box::new(p.bridge()),
        None => Box::new(SimBridge::new(&board)),
    };
    let kernel = spawn(cfg, bridge)
        .map_err(|e| format!("cannot open the room in {}: {e}", global.state.display()))?;
    let listener =
        TcpListener::bind(s.listen).map_err(|e| format!("cannot listen on {}: {e}", s.listen))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let mdns = if s.mdns {
        let instance = s
            .instance
            .clone()
            .filter(|i| qroom_net::RoomInfo::valid_label(i))
            .unwrap_or_else(|| {
                std::fs::read_to_string("/etc/hostname")
                    .ok()
                    .map(|h| h.trim().replace(['.', '_'], "-"))
                    .filter(|h| qroom_net::RoomInfo::valid_label(h))
                    .unwrap_or_else(|| "qroom".to_string())
            });
        Some(
            qroom_net::spawn_mdns(qroom_net::RoomInfo {
                instance,
                room: kernel.room_id.clone(),
                model: board.model.clone(),
                version: env!("CARGO_PKG_VERSION").to_string(),
                port,
            })
            .map_err(|e| format!("cannot start mDNS: {e}"))?,
        )
    } else {
        None
    };
    let server = qroom_net::serve(
        listener,
        kernel.clone(),
        qroom_net::ServerConfig {
            page: Some(std::sync::Arc::from(PAGE)),
            ..qroom_net::ServerConfig::default()
        },
    )
    .map_err(|e| format!("cannot serve: {e}"))?;
    let banner = Json::obj(vec![
        ("room", Json::s(kernel.room_id.clone())),
        ("listen", Json::s(format!("http://{}", server.local_addr))),
        ("board", Json::s(board.model.clone())),
        ("board_source", Json::s(board.source.name())),
        (
            "profile",
            zoo.as_ref().map_or(Json::Null, |z| Json::s(z.id.clone())),
        ),
        (
            "sim",
            Json::s(
                zoo.as_ref()
                    .map_or("SIMULATION: sim board, not real pins", |z| z.sim.as_str()),
            ),
        ),
        ("observation", Json::s("observations.jsonl")),
        ("mcu_plane", Json::s("simulator")),
        ("sim_clock", Json::s(s.sim_clock.name())),
        ("approval", Json::s(s.approval.name())),
        ("shell", Json::Bool(s.shell)),
        (
            "pairing_code",
            Json::s(kernel.pairing_code().unwrap_or_else(|| "?".into())),
        ),
        ("mdns", Json::s(mdns.as_ref().map_or("off", |m| m.mode))),
        ("state", Json::s(global.state.display().to_string())),
        ("page", Json::s(format!("http://{}/", server.local_addr))),
    ]);
    println!("{banner}");
    let _ = io::stdout().flush();
    if probed {
        eprintln!("qroomd: the board was probed, but the MCU plane is the simulator in 0.1 (no arduino-router bridge yet)");
    }
    if probed || s.sim.as_deref() == Some("ventuno-q") {
        eprintln!(
            "qroomd: simulated RAM and storage are declared, not measured (see docs/CHARTER.md)"
        );
    }
    if s.sim_clock == qroom_forge::kernel::SimClock::Frozen {
        eprintln!("qroomd: the simulated MCU clock is frozen (0.1 artifact): a promoted app heartbeats only during trials, so the wall watchdog will roll it back about watchdog_ms after promotion");
    }
    // Stop on stdin EOF only when asked (tests, supervisors, pipes). A daemon
    // run the ordinary way never reads stdin: systemd hands it /dev/null, and
    // an EOF there must not read as "stop". It runs until a signal ends it;
    // every event was on disk before its call returned, so nothing is lost.
    if s.until_stdin_close {
        let _ = io::stdin().read_line(&mut String::new());
    } else {
        loop {
            std::thread::sleep(Duration::from_secs(3600));
        }
    }
    server.stop();
    let _ = kernel.shutdown();
    if let Some(m) = mdns {
        m.stop();
    }
    server.join();
    Ok(0)
}

/// Print the log, verifying every line's hash against the chain. Exit 1 on a break.
fn logs(state: &Path, since: u64, limit: Option<usize>, observations: bool) -> Result<i32, String> {
    let path = state.join(if observations {
        "observations.jsonl"
    } else {
        "events.log"
    });
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut prev = [0u8; 32];
    let mut seq = 0u64;
    let mut printed = 0usize;
    for (n, line) in text.lines().enumerate() {
        if line.is_empty() {
            continue;
        }
        seq += 1;
        let (body, hash_hex) = line.rsplit_once(' ').ok_or_else(|| {
            format!(
                "{}: line {} is not an event (no hash)",
                path.display(),
                n + 1
            )
        })?;
        let want = hex_encode(&qroom_core::log::hash_line(&prev, body.as_bytes()));
        if want != hash_hex {
            eprintln!("qroomd: the chain breaks at event {seq} (line {}): recorded {hash_hex}, computed {want}", n + 1);
            return Ok(1);
        }
        prev = qroom_core::codec::hex_decode(hash_hex)
            .map_err(|e| format!("{}: event {seq}: {e}", path.display()))?
            .try_into()
            .map_err(|_| format!("{}: event {seq}: hash has the wrong length", path.display()))?;
        if seq >= since {
            println!("{body}");
            printed += 1;
            if limit.is_some_and(|l| printed >= l) {
                break;
            }
        }
    }
    if printed == 0 {
        eprintln!(
            "qroomd: no events from {since} (the log holds {})",
            seq.saturating_sub(1)
        );
        return Ok(1);
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boards_and_logs() {
        let b = board_of(Some("uno_q"), None, None).unwrap();
        assert_eq!(b.model, "uno-q");
        assert_eq!((b.ram_mb, b.storage_mb), (Some(2048), Some(16384)));
        let b = board_of(Some("VENTUNO-Q"), Some(4096), Some(8192)).unwrap();
        assert_eq!(
            (b.model.as_str(), b.ram_mb, b.storage_mb),
            ("ventuno-q", Some(4096), Some(8192))
        );
        assert_eq!(
            board_of(Some("due-q"), None, None).unwrap_err(),
            "--sim is uno-q or ventuno-q, not \"due-q\""
        );
        let b = board_of(None, None, None).unwrap();
        assert!(!b.model.is_empty(), "probing always yields a profile");
        let dir = std::env::temp_dir().join(format!("qroomd-logs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(logs(&dir, 1, None, false).is_err(), "no log yet");
        let mut log = qroom_core::log::EventLog::open(&dir.join("events.log"), true).unwrap();
        for i in 0..3 {
            log.append(
                "note",
                "system",
                Json::obj(vec![("i", Json::i(i))]),
                qroom_core::time::Stamp::now(&qroom_core::time::SystemClock::start()),
            )
            .unwrap();
        }
        drop(log);
        assert_eq!(logs(&dir, 1, None, false), Ok(0));
        assert_eq!(logs(&dir, 3, None, false), Ok(0));
        assert_eq!(logs(&dir, 2, Some(1), false), Ok(0));
        assert_eq!(logs(&dir, 9, None, false), Ok(1), "nothing from 9");
        let mut bytes = std::fs::read(dir.join("events.log")).unwrap();
        let len = bytes.len();
        // Change one hex digit of the last hash — and make sure it really is a
        // change (a sixth of the time the digit is already `0`).
        bytes[len - 3] = if bytes[len - 3] == b'0' { b'1' } else { b'0' };
        std::fs::write(dir.join("events.log"), &bytes).unwrap();
        assert_eq!(
            logs(&dir, 1, None, false),
            Ok(1),
            "a changed hash is a broken chain"
        );
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            PAGE.contains("WebSocket(") && !PAGE.contains("src=\""),
            "the page is one self-contained file"
        );
    }
}
