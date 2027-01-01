# The hardware zoo — sim profiles, one piece per room

Everything in this file is **SIMULATION**. A profile is a named simulated
board: `serve --sim-profile NAME` makes the room one of the five pieces
below. Profiles are committed data (`profiles/*.json`, embedded at build
time, digest-pinned by test — a caps or danger change is a contract change).
This is 0.1 data: pins are not real pins, joints are a drawing of PWM duty,
and each profile's own `unverified` list says exactly what is declared and
not measured.

## The launch set — five pieces

One piece = one `qroomd` = one state directory. The zoo switcher is a door
onto rooms, not a multi-MCU kernel. Every profile refuses unknown pins by
name (the L1 gate), has a danger gate an owner must open, a pipeline whose
stages land as room events, and at least one demonstrated failure mode.

| id | board (pins) | caps | danger gate | pipeline stages | failure mode |
| --- | --- | --- | --- | --- | --- |
| `uno-q` | stock UNO header `D0..D13`, `A0..A5`, `LED` (21 pins) | led, gpio r/w, pwm, adc, i2c, wifi, bt, rtos_sketch, debian, toolchains (13) | none on pins (the bench blink stays ungated by design); app.trial/promote/rollback as always | task → stage → trial → promote → receipt | **missing heartbeat**: a sensor declared quiet in the profile is absent by data — a sketch reading it holds its last value; the tick moves, the pin does not |
| `arm-6dof` | `J0..J5` joints (pwm), `GRIP`, `PART`, `ESTOP`, `LED` | gpio r/w, led, pwm, rtos_sketch, toolchains (7) | **operating `J0..J5`/`GRIP` (or a stage whose ops touch them) waits for the owner**; joint duty ranges refused by name (`out_of_range`); app.trial/promote/rollback | home → approach → grip → lift → move → place → release | joint-limit refusal; estop input forces grip and run-light off through the sketch |
| `rover-2wd` | `L_PWM`, `R_PWM`, `STEER` (pwm), `BUMP_L/R`, `LED` | gpio r/w, led, pwm, rtos_sketch, toolchains (7) | operating the drive pins waits for the owner; duty above the declared 220 is refused (`out_of_range`) — driving past bounds needs its own approved path | home → wp1 → wp2 → wp3 → wp4 → arrive | stalled motor: a held bumper drives duty to 0 while the tick keeps moving |
| `forge-line` | `CONV`, `HOPPER`, `ST_WORK`, `ST_HEAT`, `ST_PRESS`, `QC_OK`, `OUTFEED`, `JAM`, `LED` | gpio r/w, led, pwm, rtos_sketch, toolchains (7) | `press.engage`: stage `press` and operating `ST_PRESS`/`ST_HEAT`/`CONV` wait for the owner | intake → work → heat → press → qc → outfeed | jam: a held `JAM` input drives the belt to duty 0 while the line stays alive |
| `gantry-estop` | `W_PWM`, `W_DIR`, `KEY`, `LATCH`, `LED` | gpio r/w, led, pwm, rtos_sketch, toolchains (7) | **estop is ALWAYS permitted** (never gated — safety law): it stops the winch and **latches the room**; while latched every gated act is refused (`latched`); clearing needs the **sim-key two-call sequence** (`KEY` driven high, then the `reset` stage) **and** the owner's approval | home → raise → lower → estop → reset | latched stop; the keyed reset is the only exit |

The sim-key is honestly labeled: it is a digital pin with a two-call
discipline, not a physical key switch. Joint angles are a view of duty, not
encoder positions. There is no sixth piece by design: the quadruped waits
for gait state that the rule table cannot name, and sensor absence is a
*mode* of `uno-q`, not a robot.

Profile digests (sha256 of the committed file, pinned in
`crates/qroom-hal/tests/profiles.rs`):

```
uno-q         3af31d1d288fc22e23db1a772ea0d5b3725de1b4f3958ffd793778480f048b37
arm-6dof      8174ef703867cc17136bc592d0d0cf0d53504a59d05b5e6d7dc8fbf9915e9f38
rover-2wd     661bdc8cfd0049ecd20fa24897b40a14c2f748612f764fb884f121a6d7a22ed1
forge-line    a50e10e58b97605fbed988c8534b11570c8a3dcbba91fef3ed6412201ff5357e
gantry-estop  403e7264e85f46fb4132f3cb0a9bd737a81b9e74f87378ca8d5436a142f9df26
```

## The danger gate

A profile names `gate_operate_on` pins and `gated_stages`. A non-owner call
that would drive one of those pins — through `hal.write`, `hal.pwm`, or a
`pipeline.stage` op — goes through the **same approval machinery as
`app.trial`**: `202 approval_required`, one grant = one call, exact args
hashed, owner and `--approval off` bypass, TTL 60 s. `ungated_stages` never
waits: that list exists for the estop stage, and gating it is a contract
bug the tests refuse (`arm_danger_gate_refuses_without_a_grant_permits_with_one`,
`gantry_estop_arc_never_gates_the_estop_and_only_the_keyed_reset_clears`).
The event trail proves which call was requested (`approval.request`),
granted or declined (`approval.decide`), and what actually ran
(`pipeline.stage` with `gated: true`).

## The observation tape

Pin state is **not** in the room log — `hal.write`/`hal.pwm` and sim ticks
are MCU-plane truth (docs/CHARTER.md). Replay of `events.log` alone cannot
reconstruct a moving arm. The tape closes that gap:

- File: `observations.jsonl` beside the room log, opt-out via
  `KernelConfig::observe` (on by default in `qroomd serve`).
- Line discipline: **identical to the room log** — `<json> <hash>` lines,
  chained from genesis with the same `sha256(prev‖tag‖body)` construction
  (`qroom_core::log::EventLog` is reused, not forked). A torn tail is cut
  and reported (`obs.repaired`); a tampered line stops the tape there. It
  is a *side tape*: the room is still exactly `events.log`.
- Frame: `kind: "obs.frame"`, `actor: "system"`,
  `data: { trigger, stage?, pin?, mcu }` where `mcu` is the full MCU
  self-description (`state, active, previous, tick, image, owned_pins,
  faults, last_fault, pins:[{pin, mode, level, duty?}]`).
- Triggers: `reconcile` (boot), `operate` (each pin write), `deploy`
  (trial/promote/rollback), `stage` (pipeline stage ran), `tick` (every
  4th kernel tick ≈ 1 s on the wall clock, live sim only).
- Wire: frames ride the existing `/room/ws` subscription as ordinary event
  wire objects with two extra fields — `"observation": true` and the
  frame's own chain `hash`. Old clients ignore the flag and may render an
  extra row; nothing existing changes shape.
- CLI: `qroomd logs --observations` prints the frames with the same
  verify-every-line walk as `logs` (exit 1 on a break).

### What replay can and cannot reconstruct (the LIMITS note)

The tape says what was true **at a sample**, never what happened between
samples:

1. **Between frames, motion is invisible.** A live sim ticks at the
   sketch's `tick_ms` (5–1000 ms); tape frames arrive on actions and about
   once per second. A pin that moved and moved back between two frames
   left no record — do not draw it. A frame's `mcu.tick` tells you ticks
   passed; only frames prove *which* pin states existed.
2. **Identical consecutive states are stored once.** A frame identical to
   the last is not appended: between such frames the state held — that is
   what dedup proves and nothing more.
3. **Analog truth is what the sim has**: duty 0..=255 and ternary levels.
   There are no encoders, currents, or wheel positions. A joint angle on
   the page is `duty/255 × span_deg`, labeled as a drawing of duty.
4. **Best effort by design.** A frame that cannot be written is dropped;
   the tape's chain stays valid (a gap is a missing sample, and the frame
   numbers and their `ms` stamps show it). The room log never waits on the
   tape.
5. **Growth.** While a sketch runs, `tick` frames arrive ≈ once/second at
   under a kilobyte: ~1 MB per 20 minutes per room. 0.1 has no rotation —
   same honest posture as the room log; the operator archives the state
   directory.
6. **The tape is deterministic under a fixed event sequence** — the
   committed golden `crates/qroom-forge/tests/fixtures/arm-kat-observations.jsonl`
   is byte-stable across runs (`arm_pick_place_observation_kat_is_byte_stable`),
   which is what makes fixtures honest for public replay.

**The rendering law for the page stays as QB9 ruled: draw only what a
frame proves. No motion without a frame; easing between frames is a
presentation choice that must name the frame it snaps to.**

## What the simulation page (L3) can rely on

1. **Event kinds per pipeline stage.** `pipeline.stage` events, in call
   order, each with `{stage, index, of, note, ops, gated, latched,
   latched_after}` in `data` — one per stage that actually ran (refusals
   leave no event). Deploy arc events around them: `app.install`,
   `deploy.trial.begin/end`, `deploy.promote.intent/commit`,
   `deploy.rollback`. Every wire frame carries its chain `hash` (§8.1).
2. **Observation frame shape**: as above; the pose drawer reads
   `frame.data.mcu.pins`, maps actuator duty to its declared `span_deg`,
   and only between frame states.
3. **Danger-gate event names**: `approval.request {id, action, digest,
   requester, ttl_ms}`, `approval.decide {id, approve, by}`,
   `approval.expire {id}`, plus the refusal codes a view may surface:
   `approval_required`, `approval_denied`, `latched`, `key_required`,
   `out_of_range`, `no_pin`, `unknown_stage`, `no_profile`.
4. **Banner + snapshot**: the banner carries `profile`, `sim`,
   `observation`; `/room` carries a slim `profile` object with `pipeline`,
   `gate_operate_on`, `gated_stages`, `ungated_stages`, `keyed_stages`,
   `key_pin`, `latched`; `/health` carries `profile`.
