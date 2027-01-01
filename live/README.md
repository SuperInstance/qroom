# The LAN live tier (L4)

**This is the only code in the repository that can write to a kernel.**

The tier rule, kept sharp:

| tier | where | what it is |
| --- | --- | --- |
| PUBLIC | Cloudflare Pages (static) | REPLAY ONLY. No writable endpoint, no code path that could create one. |
| LAN | this directory, served on 127.0.0.1 | LIVE. The owner's GRANT and DECLINE are a real approval.decide. |

The published tree is web/. This directory is outside it, so the public build
structurally cannot reach this code: tools/l4-tutorials/public-build.mjs stages
web/ and scans every code file it stages for a write-capable construct - and the
KAT asserts that the ONLY write-capable file in the shipped code is
live/qroom-live.js.

## Run it

Start a daemon on the loopback only:

    ./target/debug/qroomd --state /tmp/qroom-live serve --sim-profile uno-q \
      --approval required --no-mdns --pairing-code 90212 \
      --listen 127.0.0.1:8801

Serve the repository root on the loopback only, and open /live/:

    python3 -m http.server 8080 --bind 127.0.0.1

Paste the pairing code (it is in <state>/pairing.code, and it ROTATES after
every successful pairing), pair as owner, and the pending approvals appear
with their GRANT and DECLINE buttons.

The page refuses any host that is not 127.0.0.1 or localhost. A tunnel or a
public endpoint is a DIFFERENT BUILD, not a flag on this one.

## The smoke

    node tools/l4-tutorials/live-smoke.mjs

pair -> app.trial -> 202 -> grant -> the row lands. It drives the same functions
this page's buttons drive (qroom-live.js is imported, not copied), and it leaves
the daemon DEAD: it waits for the exit, then proves it with pgrep (the binary
path) and ss (the port).
