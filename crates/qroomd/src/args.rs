//! Command-line parsing, by hand: long flags, positionals, no surprises.

use std::net::SocketAddr;
use std::path::PathBuf;

use qroom_core::json::Json;
use qroom_forge::kernel::{ApprovalPolicy, SimClock};

/// Options that apply to every command.
#[derive(Debug, Clone, PartialEq)]
pub struct Global {
    /// Where the kernel keeps its state.
    pub state: PathBuf,
    /// A daemon elsewhere (`http://host:port`), from `--room` or `QROOM_ROOM`.
    pub room: Option<String>,
    /// A bearer token, from `--token` or `QROOM_TOKEN`.
    pub token: Option<String>,
}

/// What to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Run the daemon.
    Serve(Serve),
    /// Print the board this machine is (or the simulator's).
    Probe {
        /// Simulate this model instead of probing.
        sim: Option<String>,
        /// Print a hardware-zoo sim profile instead.
        sim_profile: Option<String>,
    },
    /// Print the pairing code.
    Pair,
    /// Print the event log, verifying its chain.
    Logs {
        /// First sequence number.
        since: u64,
        /// Most events to print.
        limit: Option<usize>,
        /// Print the observation tape (`observations.jsonl`) instead.
        observations: bool,
    },
    /// Call one action on a daemon.
    Rpc {
        /// Action name.
        action: String,
        /// Arguments, JSON (defaults to `null`).
        args: Json,
    },
    /// List apps on a daemon.
    Apps,
    /// Stage an app on a daemon.
    Install {
        /// A file holding `{manifest, sketch?}` or `{manifest, sketch}` inline.
        file: String,
    },
    /// Trial the staged build.
    Trial,
    /// Promote it.
    Promote,
    /// Roll back, or stop.
    Rollback {
        /// Why.
        reason: Option<String>,
    },
    /// Run a forge task on a daemon.
    Forge {
        /// A file holding the task document.
        file: String,
    },
    /// Serve MCP on stdio against a daemon.
    Mcp,
    /// Find rooms on the LAN.
    Discover {
        /// How long to listen, in seconds.
        seconds: u64,
    },
    /// The session a token opens.
    Whoami,
    /// Version.
    Version,
    /// Usage.
    Help,
}

/// `serve` options.
#[derive(Debug, Clone, PartialEq)]
pub struct Serve {
    /// Where to listen.
    pub listen: SocketAddr,
    /// Whether dangerous actions wait for the owner.
    pub approval: ApprovalPolicy,
    /// Enable `shell.exec` (still approval-gated).
    pub shell: bool,
    /// Simulate this board instead of probing (and the MCU is simulated too).
    pub sim: Option<String>,
    /// Become a named hardware-zoo sim profile (one piece, one room).
    pub sim_profile: Option<String>,
    /// Whether the simulated MCU plane ticks by real time (live) or only
    /// during trials (frozen, the 0.1 watchdog-starving artifact).
    pub sim_clock: SimClock,
    /// Declared RAM for the simulator.
    pub ram: Option<u32>,
    /// Declared storage for the simulator.
    pub storage: Option<u32>,
    /// `(model name, endpoint, bearer)` for the kernel's model.
    pub model: Option<(String, String, Option<String>)>,
    /// The pairing code to use when none is on record.
    pub pairing_code: Option<String>,
    /// Announce on mDNS.
    pub mdns: bool,
    /// The mDNS instance label (default: the host name).
    pub instance: Option<String>,
    /// Exit when stdin closes (for supervisors and tests).
    pub until_stdin_close: bool,
}

/// A parsed command line.
#[derive(Debug, Clone, PartialEq)]
pub struct Cli {
    /// Global options.
    pub global: Global,
    /// The command.
    pub command: Command,
}

struct Cursor {
    args: Vec<String>,
    i: usize,
}

impl Cursor {
    /// The loop has already moved past the flag: the value is the current argument.
    fn next_value(&mut self, flag: &str, what: &str) -> Result<String, String> {
        let v = self
            .args
            .get(self.i)
            .cloned()
            .ok_or_else(|| format!("{flag} needs {what}"))?;
        self.i += 1;
        Ok(v)
    }
}

/// Known flags for a command: for `--help` and for refusing typos with a list.
const SERVE_FLAGS: &[&str] = &[
    "--listen",
    "--approval",
    "--shell",
    "--sim",
    "--sim-profile",
    "--sim-clock",
    "--ram",
    "--storage",
    "--model",
    "--model-token",
    "--pairing-code",
    "--no-mdns",
    "--instance",
    "--until-stdin-close",
];
const GLOBAL_FLAGS: &[&str] = &["--state", "--room", "--token", "--help"];

/// The switches of `serve` that take no value.
const SERVE_SWITCHES: &[&str] = &[
    "--shell",
    "--no-mdns",
    "--until-stdin-close",
    "--observations",
];

/// The flags each command takes beyond the global ones.
fn flags_of(cmd: Option<&str>) -> &'static [&'static str] {
    match cmd {
        Some("serve") => SERVE_FLAGS,
        Some("probe") => &["--sim", "--sim-profile"],
        Some("logs") => &["--since", "--limit", "--observations"],
        Some("rollback") => &["--reason"],
        Some("discover") => &["--seconds"],
        _ => &[],
    }
}

fn flag_known_error(flag: &str, command: Option<&str>) -> String {
    let command = command.unwrap_or("qroomd");
    let mut near: Vec<&str> = flags_of(Some(command))
        .iter()
        .chain(GLOBAL_FLAGS)
        .copied()
        .filter(|f| levenshtein(f, flag) <= 3)
        .collect();
    near.sort();
    match near.first() {
        Some(f) => format!("unknown flag {flag} for {command}; did you mean {f}?"),
        None => format!("unknown flag {flag} for {command}"),
    }
}

fn levenshtein(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut prev = d[0];
        d[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let tmp = d[j + 1];
            d[j + 1] = (d[j] + 1).min(tmp + 1).min(prev + usize::from(ca != cb));
            prev = tmp;
        }
    }
    d[b.len()]
}

/// Parse a command line.
pub fn parse(argv: &[String]) -> Result<Cli, String> {
    let mut global = Global {
        state: std::env::var("QROOM_STATE")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("state")),
        room: std::env::var("QROOM_ROOM").ok(),
        token: std::env::var("QROOM_TOKEN").ok(),
    };
    let mut c = Cursor {
        args: argv.to_vec(),
        i: 0,
    };
    let mut command: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut values: Vec<(String, String)> = Vec::new();
    let mut flags: Vec<String> = Vec::new();
    let mut want_help = false;
    while let Some(a) = c.args.get(c.i).cloned() {
        c.i += 1;
        let current = command
            .as_deref()
            .or_else(|| positional.first().map(|s| s.as_str()));
        if a.starts_with("--") {
            let (name, inline) = match a.split_once('=') {
                Some((n, v)) => (n.to_string(), Some(v.to_string())),
                None => (a.clone(), None),
            };
            match name.as_str() {
                "--state" => {
                    global.state = PathBuf::from(
                        inline
                            .or_else(|| c.next_value(&name, "a directory").ok())
                            .ok_or("--state needs a directory")?,
                    )
                }
                "--room" => {
                    global.room = Some(
                        inline
                            .or_else(|| c.next_value(&name, "an http:// address").ok())
                            .ok_or("--room needs an http:// address")?,
                    )
                }
                "--token" => {
                    global.token = Some(
                        inline
                            .or_else(|| c.next_value(&name, "a token").ok())
                            .ok_or("--token needs a token")?,
                    )
                }
                "--help" => want_help = true,
                n if flags_of(current).contains(&n) => match inline {
                    Some(v) => values.push((n.to_string(), v)),
                    None if SERVE_SWITCHES.contains(&n) => flags.push(n.to_string()),
                    None => values.push((n.to_string(), c.next_value(n, "a value")?)),
                },
                n => return Err(flag_known_error(n, current)),
            }
        } else if command.is_none() && positional.is_empty() {
            command = Some(a.clone());
            positional.push(a);
        } else {
            positional.push(a);
        }
    }
    let cmd = command.clone().unwrap_or_else(|| "help".to_string());
    let cmd = cmd.as_str();
    let get = |k: &str| values.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    let has = |k: &str| flags.iter().any(|f| f == k);
    let rest: Vec<String> = positional.into_iter().skip(1).collect();
    let need_room = |g: &Global| -> Result<(), String> {
        if g.room.is_none() || g.token.is_none() {
            return Err("this command talks to a daemon: pass --room http://host:port and --token <bearer> (or set QROOM_ROOM and QROOM_TOKEN)".into());
        }
        Ok(())
    };
    let command = match cmd {
        "serve" => {
            let approval = match get("--approval").as_deref() {
                None | Some("required") => ApprovalPolicy::Required,
                Some("off") => ApprovalPolicy::Off,
                Some(other) => return Err(format!("--approval is required or off, not {other:?}")),
            };
            let sim = get("--sim");
            let (ram, storage) = (
                get("--ram")
                    .map(|v| v.parse::<u32>().map_err(|_| "--ram must be a number in MB"))
                    .transpose()?,
                get("--storage")
                    .map(|v| {
                        v.parse::<u32>()
                            .map_err(|_| "--storage must be a number in MB")
                    })
                    .transpose()?,
            );
            let model = match get("--model") {
                None => None,
                Some(m) => {
                    let (name, url) = m.split_once('=').ok_or_else(|| {
                        format!("--model is NAME=http://host:port/v1/chat/completions, got {m:?}")
                    })?;
                    if name.is_empty() || !url.starts_with("http://") {
                        return Err("--model is NAME=http://... (plain HTTP)".into());
                    }
                    Some((name.to_string(), url.to_string(), get("--model-token")))
                }
            };
            if sim.is_some() && get("--sim-profile").is_some() {
                return Err("--sim and --sim-profile name one board: pick one".into());
            }
            Command::Serve(Serve {
                sim_profile: get("--sim-profile").filter(|v| !v.is_empty()),
                listen: get("--listen")
                    .map(|v| {
                        v.parse::<SocketAddr>()
                            .map_err(|_| format!("--listen must be host:port, got {v:?}"))
                    })
                    .transpose()?
                    .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 8787))),
                approval,
                shell: has("--shell"),
                sim,
                sim_clock: match get("--sim-clock") {
                    None => SimClock::default(),
                    Some(v) => SimClock::parse(&v)
                        .ok_or_else(|| format!("--sim-clock is live or frozen, not {v:?}"))?,
                },
                ram,
                storage,
                model,
                pairing_code: get("--pairing-code").filter(|c| !c.is_empty()),
                mdns: !has("--no-mdns"),
                instance: get("--instance"),
                until_stdin_close: has("--until-stdin-close"),
            })
        }
        "probe" => Command::Probe {
            sim: get("--sim"),
            sim_profile: get("--sim-profile"),
        },
        "pair" => Command::Pair,
        "logs" => Command::Logs {
            since: get("--since")
                .map(|v| v.parse::<u64>().map_err(|_| "--since must be a number"))
                .transpose()?
                .unwrap_or(1),
            limit: get("--limit")
                .map(|v| v.parse::<usize>().map_err(|_| "--limit must be a number"))
                .transpose()?,
            observations: has("--observations"),
        },
        "rpc" => {
            need_room(&global)?;
            let action = rest.first().cloned().ok_or("rpc needs an action name")?;
            let raw = rest.get(1).cloned().unwrap_or_else(|| "null".to_string());
            let args = Json::parse(&raw).map_err(|e| format!("arguments are not JSON: {e}"))?;
            if rest.len() > 2 {
                return Err("rpc takes one action and one JSON argument".into());
            }
            Command::Rpc { action, args }
        }
        "apps" => {
            need_room(&global)?;
            Command::Apps
        }
        "install" => {
            need_room(&global)?;
            Command::Install {
                file: rest
                    .first()
                    .cloned()
                    .ok_or("install needs a file with {manifest, sketch}")?,
            }
        }
        "trial" => {
            need_room(&global)?;
            Command::Trial
        }
        "promote" => {
            need_room(&global)?;
            Command::Promote
        }
        "rollback" => {
            need_room(&global)?;
            Command::Rollback {
                reason: get("--reason"),
            }
        }
        "forge" => {
            need_room(&global)?;
            Command::Forge {
                file: rest.first().cloned().ok_or("forge needs a task file")?,
            }
        }
        "mcp" => {
            need_room(&global)?;
            Command::Mcp
        }
        "discover" => Command::Discover {
            seconds: get("--seconds")
                .map(|v| v.parse::<u64>().map_err(|_| "--seconds must be a number"))
                .transpose()?
                .unwrap_or(2),
        },
        "whoami" => {
            need_room(&global)?;
            Command::Whoami
        }
        "version" => Command::Version,
        "help" => Command::Help,
        other => return Err(format!("no command {other:?}")),
    };
    if want_help {
        return Ok(Cli {
            global,
            command: Command::Help,
        });
    }
    Ok(Cli { global, command })
}

/// The usage text.
pub fn usage() -> String {
    format!(
        "qroomd {} — the resident room kernel for Arduino UNO Q and VENTUNO Q

usage: qroomd <command> [options]          global: --state DIR  --room http://host:port  --token BEARER

  serve    run the daemon      [--listen ADDR=127.0.0.1:8787; a LAN bind is an explicit opt-in, e.g. --listen 0.0.0.0:8787] [--approval required|off] [--shell]
                               [--sim uno-q|ventuno-q [--ram MB --storage MB]] [--sim-profile uno-q|arm-6dof|rover-2wd|forge-line|gantry-estop] [--sim-clock live|frozen]
                               [--model NAME=http://.../v1/chat/completions]
                               [--pairing-code 123456] [--no-mdns] [--instance NAME] [--until-stdin-close]
  probe    print the board      [--sim uno-q|ventuno-q] [--sim-profile NAME]
  pair     print the pairing code from --state
  logs     print the event log  [--since N=1] [--limit N] [--observations (the sim tape instead)]
  rpc      call an action      <action> [JSON-ARGS]
  apps     list apps
  install  stage an app        <file.json>       trial | promote | rollback [--reason WHY]
  forge    run a forge task    <task.json>
  mcp      MCP on stdio        (talks to --room with --token)
  discover find rooms          [--seconds 2]
  whoami    the session a token opens
  version | help",
        env!("CARGO_PKG_VERSION")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Cli, String> {
        parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn commands_parse() {
        let c = p(&[
            "serve",
            "--sim",
            "uno-q",
            "--approval",
            "off",
            "--listen",
            "127.0.0.1:9000",
            "--model",
            "tiny=http://127.0.0.1:8080/v1/chat/completions",
            "--model-token",
            "k",
            "--no-mdns",
            "--until-stdin-close",
            "--state",
            "/tmp/q",
        ])
        .unwrap();
        let Command::Serve(s) = &c.command else {
            panic!()
        };
        assert_eq!(
            (
                s.listen.to_string().as_str(),
                s.approval,
                s.shell,
                s.sim.as_deref(),
                s.model.as_ref().map(|m| m.0.as_str()),
                s.mdns,
                s.until_stdin_close
            ),
            (
                "127.0.0.1:9000",
                ApprovalPolicy::Off,
                false,
                Some("uno-q"),
                Some("tiny"),
                false,
                true
            )
        );
        assert_eq!(c.global.state, PathBuf::from("/tmp/q"));
        let s = p(&["serve"]).unwrap();
        let Command::Serve(s) = s.command else {
            panic!()
        };
        assert_eq!(
            (s.listen, s.approval, s.mdns, s.sim_clock),
            (
                SocketAddr::from(([127, 0, 0, 1], 8787)),
                ApprovalPolicy::Required,
                true,
                SimClock::Live
            )
        );
        let Command::Serve(s) = p(&["serve", "--sim-clock", "frozen"]).unwrap().command else {
            panic!()
        };
        assert_eq!(s.sim_clock, SimClock::Frozen);
        assert_eq!(
            p(&["serve", "--sim-clock", "wall"]).unwrap_err(),
            "--sim-clock is live or frozen, not \"wall\""
        );
        // A LAN bind stays available as an explicit opt-in.
        let lan = p(&["serve", "--listen", "0.0.0.0:8787"]).unwrap();
        let Command::Serve(lan) = lan.command else {
            panic!()
        };
        assert_eq!(lan.listen, SocketAddr::from(([0, 0, 0, 0], 8787)));
        assert_eq!(
            p(&["serve", "--approval=sometimes"]).unwrap_err(),
            "--approval is required or off, not \"sometimes\""
        );
        assert_eq!(
            p(&["serve", "--listen=x"]).unwrap_err(),
            "--listen must be host:port, got \"x\""
        );
        assert_eq!(
            p(&["serve", "--model=http://x"]).unwrap_err(),
            "--model is NAME=http://host:port/v1/chat/completions, got \"http://x\""
        );
        assert_eq!(
            p(&["serve", "--ram", "many"]).unwrap_err(),
            "--ram must be a number in MB"
        );
        let c = p(&[
            "--state",
            "/s",
            "--room",
            "http://h:1",
            "--token",
            "t",
            "rpc",
            "app.list",
        ])
        .unwrap();
        assert_eq!(
            c.command,
            Command::Rpc {
                action: "app.list".into(),
                args: Json::Null
            }
        );
        assert_eq!(
            p(&[
                "--room",
                "http://h:1",
                "--token",
                "t",
                "rpc",
                "hal.read",
                "{\"pin\":\"D2\"}"
            ])
            .unwrap()
            .command,
            Command::Rpc {
                action: "hal.read".into(),
                args: Json::parse("{\"pin\":\"D2\"}").unwrap()
            }
        );
        assert_eq!(
            p(&[
                "--room",
                "http://h:1",
                "--token",
                "t",
                "rpc",
                "hal.read",
                "nope"
            ])
            .unwrap_err(),
            "arguments are not JSON: json: expected a valid literal at byte 1"
        );
        assert_eq!(
            p(&["logs", "--since", "5", "--limit", "3"])
                .unwrap()
                .command,
            Command::Logs {
                since: 5,
                limit: Some(3),
                observations: false
            }
        );
        assert_eq!(
            p(&["discover", "--seconds", "1"]).unwrap().command,
            Command::Discover { seconds: 1 }
        );
        assert_eq!(
            p(&["probe", "--sim", "ventuno-q"]).unwrap().command,
            Command::Probe {
                sim: Some("ventuno-q".into()),
                sim_profile: None
            }
        );
        assert_eq!(p(&["version"]).unwrap().command, Command::Version);
        assert_eq!(p(&["help"]).unwrap().command, Command::Help);
        // zoo: --sim-profile selects a hardware-zoo board; --observations reads the tape
        let Command::Serve(z) = p(&["serve", "--sim-profile", "arm-6dof"]).unwrap().command else {
            panic!()
        };
        assert_eq!(z.sim_profile.as_deref(), Some("arm-6dof"));
        assert_eq!(z.sim, None);
        assert_eq!(
            p(&["serve", "--sim", "uno-q", "--sim-profile", "arm-6dof"]).unwrap_err(),
            "--sim and --sim-profile name one board: pick one"
        );
        assert_eq!(
            p(&["logs", "--observations"]).unwrap().command,
            Command::Logs {
                since: 1,
                limit: None,
                observations: true
            }
        );
        assert_eq!(
            p(&["probe", "--sim-profile", "gantry-estop"])
                .unwrap()
                .command,
            Command::Probe {
                sim: None,
                sim_profile: Some("gantry-estop".into())
            }
        );
        assert_eq!(p(&[]).unwrap().command, Command::Help);
        assert_eq!(p(&["serve", "--help"]).unwrap().command, Command::Help);
        let roomy = ["--room", "http://10.0.0.5:8787", "--token", "t", "whoami"];
        assert_eq!(p(&roomy).unwrap().command, Command::Whoami);
        assert_eq!(p(&["rollback", "--reason", "hot"]).unwrap_err(), "this command talks to a daemon: pass --room http://host:port and --token <bearer> (or set QROOM_ROOM and QROOM_TOKEN)");
        assert_eq!(p(&["shelve"]).unwrap_err(), "no command \"shelve\"");
        assert_eq!(
            p(&["serve", "--aproval", "off"]).unwrap_err(),
            "unknown flag --aproval for serve; did you mean --approval?"
        );
        assert_eq!(
            p(&["serve", "--wat"]).unwrap_err(),
            "unknown flag --wat for serve; did you mean --ram?"
        );
        assert_eq!(
            p(&["logs", "--shell"]).unwrap_err(),
            "unknown flag --shell for logs; did you mean --help?"
        );
        assert_eq!(
            p(&["serve", "--since", "1"]).unwrap_err(),
            "unknown flag --since for serve; did you mean --sim?"
        );
        assert!(usage().contains("discover"));
        assert_eq!(levenshtein("kitten", "sitting"), 3);
    }
}
