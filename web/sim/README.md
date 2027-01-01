# web/sim — the qroom L3 simulation page

A static, dependency-free page that draws a zoo piece from a recorded
observation tape and shows the pipeline spreadsheet beside it.

## Run it

The page uses `fetch`, so it needs an HTTP origin (a `file://` open will be
blocked by the browser's same-origin rules). Any static server works:

```
cd <repo>
python3 -m http.server 8080 --bind 127.0.0.1     # then open /web/sim/
```

There is no build step, no bundler, no npm install and no package.json — CI
asserts that.

## What is in here

| file | what it is |
| --- | --- |
| `index.html` | the page shell |
| `sim.css` | the styles (no webfont, no CDN) |
| `qroom-sim.js` | the model layer: the chain gate, the stage rows, the frames, the angles, the refusals, the renderer, `boot()` |
| `../qroom-chain.js` | the L2 chain walker (the only thing the page trusts) |
| `fixtures/` | the recorded replay bundles |

`qroom-sim.js` is loaded the way a `<script>` tag loads it: it assigns the
global `QroomSim` in a browser and `module.exports` in node, and it takes
`qroom-chain.js` the same way. One code path, no bundler.

## The rules

1. **Replay only.** The public tier is a recorded session. There is no writable
   endpoint here and no code path that could create one.
2. **Verify, then draw.** The room log and the observation tape are walked with
   the L2 walker before anything is drawn. A broken chain, a broken tape or a
   byte that does not match the bundle manifest's digest makes the page
   REFUSE: it renders no SVG and no rows, and it prints the walker's own
   verdict.
3. **The angle is a drawing of duty**: `duty / 255 * the profile's declared
   span_deg`. Never an encoder reading. A profile that declares no `span_deg`
   gets no angle at all.
4. **Between frames nothing is proven.** The page prints the gap in ms and in
   kernel ticks and says that a pin which moved and moved back left no trace.
5. **Refusals are surfaced, not hidden.** A refusal leaves no event in the room
   log, so the bundle keeps the kernel's own receipts; the codes and the
   kernel's messages are shown, and a refused stage is badged on the sheet.
6. **No invented numbers.** Every value comes from a log event, a tape frame,
   the committed profile, or a recorded receipt.

## The bundles

`fixtures/index.json` lists the recorded sessions. Each bundle directory holds:

- `events.log` — the room log, verbatim (hash-chained, `qroom-event-v1`)
- `observations.jsonl` — the observation tape, verbatim (same line discipline)
- `calls.jsonl` — the recorded receipts (NOT chained: a refusal leaves no event)
- `profile.json` — the committed sim profile, copied byte-for-byte
- `manifest.json` — provenance and the sha256 of every file

They are recorded, not authored: `tools/l3-page/gen/capture.mjs` boots `qroomd`
on 127.0.0.1, drives it over the real HTTP API, and writes down what the
kernel answered. The L2 golden fixtures were not touched.

## Tests

```
node tools/l3-page/kat.mjs            # 546 checks
node tools/l3-page/browser-stub.mjs   # the page's code path, with and without DOM
```

## Honest limits

- **Nobody has seen this page rendered.** The in-app browser is dead on this
  box; the stub proves the code path, not the pixels. The visual pass is
  Casey-gated.
- The manifest pins the bytes and the chain proves the log, but neither proves
  the manifest: there is no root of trust.
- The chain proves integrity, not length: a clean line-boundary shortening is
  indistinguishable from a room that ended there.
- The link lengths in the joint drawing are a page constant for legibility. The
  profile declares no kinematics, so no position, reach or trajectory is
  claimed.