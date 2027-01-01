# qroomd

The daemon, the CLI and the LAN page of the room kernel.

One binary, one state directory, one log. `serve` runs the kernel on its
own thread behind an HTTP+WebSocket surface with the page at `/`; the
other commands read that directory (`pair`, `logs`) or talk to a daemon
over the LAN (`rpc`, `apps`, `forge`, `mcp`). Everything is JSON on
stdout, diagnostics on stderr, and a refusal is a receipt, not a stack
trace.

```text
qroomd 0.1.1 — the resident room kernel for Arduino UNO Q and VENTUNO Q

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
  version | help
```

A quick start on the simulated board:

```console
$ cargo run --release -p qroomd -- serve --sim uno-q --approval off --no-mdns
{"room":"1317050fd836","listen":"http://127.0.0.1:8787","board":"uno-q","board_source":"sim",
 "mcu_plane":"simulator","approval":"off","shell":false,"pairing_code":"284573","mdns":"off",
 "state":"state","page":"http://127.0.0.1:8787/"}
```

The daemon binds to `127.0.0.1` by default: a room on a board is for its
LAN, but only when you say so — pass `--listen 0.0.0.0:8787` (or a LAN
address) to serve the page to other machines.

What is simulated in 0.1: the MCU plane. `--sim MODEL` fits apps to the
simulated board and runs them on the simulated MCU; without it, the board
is probed for its profile but the MCU is still simulated (the banner says
so). The `arduino-router` bridge is the first task of the hardware phase.

Std only (plus the five `qroom-*` crates), `#![forbid(unsafe_code)]`.

MIT licensed.
