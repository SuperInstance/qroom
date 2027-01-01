# The seven tutorials (L4)

Seven visual lessons, each one a page state with narration and a script.
The lesson list is fixed by QB9 section 2.5 and is not improvised here:

| Id | Lesson | The visible proof |
| --- | --- | --- |
| T1 | What is a room | the board boots; the caps come from board.profile; the room id is in the header |
| T2 | Knock and introduce | owner / client / agent; the role ceiling (PROTOCOL.md section 2) |
| T3 | Caps vs perms | a client calls app.install; the refusal lands as a spreadsheet row |
| T4 | Forge a task | blink.json -> stage -> trial -> prove on pins -> receipt |
| T5 | The log is the state | a SANDBOX copy; one flipped byte; the chain walk stops; the trust boundary at the break |
| T6 | Danger and approval | an agent calls app.trial -> 202 -> the owner grants or declines |
| T7 | An agent visits | an MCP-shaped client does the same things, has no grant tool, the owner still decides |

## Run it

The page fetches, so it needs an HTTP origin:

    cd <repo>
    python3 -m http.server 8080 --bind 127.0.0.1     # then open /web/sim/tutorials.html

No build step, no bundler, no npm install, no package.json - CI asserts that.

## The rules this page keeps

1. **The narration is machine-checked.** Every step carries the assertions it
   makes (web/sim/qroom-tutorials.js, the LESSONS table), and the KAT
   evaluates them against the walked chain and the walked observation tape.
   A claim the data does not support fails the build.
2. **A step that cannot be checked says so in its own text.** There is exactly
   one such step (T6, On the page), and it is marked
   NOT MACHINE-CHECKED IN THE PUBLIC TIER in the sentence the reader sees.
3. **A pin is only ever claimed to have moved when two tape frames say so.**
   The pin_moved claim type takes no other evidence.
4. **T5 tampers a SANDBOX COPY.** The recorded events.log is never written;
   the copy is a different array with exactly one byte changed, and the KAT
   re-reads the file from disk afterwards to prove it.
5. **Nothing is drawn before the chain and the tape have been walked.** The
   L3 gate does that; a broken chain yields no rows and no frames at all.
6. **PUBLIC tier = replay only.** Static files, no writable endpoint, no code
   path that could create one. The LAN tier (the live page) lives outside the
   published tree; see live/README.md.

## The fixtures

Each bundle under tutorials/ carries the QB9 section 2.5 per-fixture contract:

    "contract": {
      "kernel_version": "0.1.0",
      "date": "<the recording time>",
      "log_sha256": "<sha256 of events.log>",
      "observation_sha256": "<sha256 of observations.jsonl>",
      "profile_id": "uno-q",
      "simulation": "SIMULATION"
    }

The bundles are RECORDED, not authored:
tools/l4-tutorials/gen/capture-tutorials.mjs boots qroomd on 127.0.0.1, drives
it over the real HTTP API (and, for T7, over the real MCP server on stdio), and
writes down what the kernel answered. The L1/L2/L3 fixtures were not touched.

## Tests

    node tools/l4-tutorials/kat.mjs            # 364 checks
    node tools/l4-tutorials/browser-stub.mjs   # the page's own code path, with and without DOM
    node tools/l4-tutorials/public-build.mjs   # stage the public build and prove it cannot write
    node tools/l4-tutorials/live-smoke.mjs     # the LAN tier, live, on 127.0.0.1

## Honest limits

- **Nobody has seen this page rendered.** The in-app browser is dead on this
  box; the stub proves the code path, not the pixels. The visual pass is
  Casey-gated.
- The observation tape does not sample an app trial's pins: the trial runs
  inside the kernel and the board is restored before the tape frame is
  written. T4 says so in its own text, and the page checks that the frame
  really carries no pin state.
- The manifest pins the bytes and the chain proves the log, but neither proves
  the manifest: there is no root of trust.
