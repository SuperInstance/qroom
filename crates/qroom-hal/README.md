# qroom-hal

The kernel's hands: a typed, batched bridge to the real-time plane, the
compiler that turns a sketch into a rule table, and a simulated MCU to
prove the contract before any board is involved.

* `bridge` — the `Bridge` trait the kernel sees the real-time plane
  through, plus the MCU and pin types.
* `probe` — read the machine: board model, RAM, storage, OS, toolchains.
* `profile` — the hardware-zoo sim profiles (committed data, pinned
  digests) and their schema.
* `sim` — the simulated MCU and the simulated board.
* `sketch` — the sketch compiler: a sketch becomes an `Image` with a
  digest, a size and the capabilities it claims.

On hardware the bridge is a small shim over `arduino-router` (Arduino's
MessagePack-RPC star between the Linux MPU and the MCU). The kernel never
talks to a pin directly and never accepts a sketch that has not been
compiled against the board profile it will run on.

A sketch is a rule table: named inputs, and rules that compare an input to
a value and then set or PWM a pin. Compiling it against a board proves
the pins it names exist:

```rust
use qroom_core::json::Json;
use qroom_hal::{compile, sim_board};

let board = sim_board("uno-q", 2048, 16384);
let sketch = Json::parse(
    r#"{"name":"button-led","tick_ms":20,
        "inputs":[{"name":"btn","digital":{"pin":"D2"}}],
        "rules":[{"id":"on","when":{"input":"btn","op":"==","value":1},
                  "then":[{"set":{"pin":"LED","level":"high"}}],
                  "else":[{"set":{"pin":"LED","level":"low"}}]}]}"#,
)
.unwrap();

let image = compile(&sketch, &board).unwrap();
println!("{} bytes, {} KB flash", image.size_bytes(), image.flash_kb());
```

A sketch that names a pin the board does not have is refused by name
(`no_pin`, `does_not_fit`, `needs_missing`, `sketch_invalid`), and
the capabilities it claims are checked against the board before anything
reaches the MCU.

The simulator is a real implementation of the same `Bridge` trait: a
sketch runs tick by tick, mode conflicts halt it, and the watchdog rolls
back. Five sim profiles ship as data: `uno-q`, `arm-6dof`,
`rover-2wd`, `forge-line`, `gantry-estop`.

Std only (plus `qroom-core`), `#![forbid(unsafe_code)]`.

MIT licensed.
