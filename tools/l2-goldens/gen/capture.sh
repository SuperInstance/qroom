#!/usr/bin/env bash
# tools/l2-goldens/gen/capture.sh — fixture generator for the L2 chain walker.
#
# Builds qroomd from the checked-out tree, runs FOUR real rooms on 127.0.0.1
# (bind doctrine: PR#1 default), drives them via the CLI + the HTTP door, and
# drops raw captures into $RAW. The golden fixtures under tools/l2-goldens/
# fixtures/ are cut from these raws by gen/mutate.mjs, which also writes every
# provenance manifest (REPLAY-banner fields included).
#
# Doctrine: 127.0.0.1 ONLY; every daemon exits by stdin-EOF (graceful
# kernel.stop); the script ends by proving no [q]roomd survives. No sudo,
# no rustup, no publish. Usage:
#   tools/l2-goldens/gen/capture.sh [PORT_BASE]   (default 8793)
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
BIN="$REPO/target/debug/qroomd"
[ -x "$BIN" ] || { echo "qroomd not built: run cargo build -p qroomd in $REPO" >&2; exit 1; }
NODE="${NODE:-node}"
RAW="${RAW:-$HOME/qroom-scratch-l2/raw}"
P0="${1:-8793}"
mkdir -p "$RAW"
typeset -A WR_FDS=([A]=3 [B]=4 [C]=5 [D]=6 [B2]=7)
KERNEL_SHA="$(git -C "$REPO" rev-parse HEAD)"
KERNEL_VER="v$($BIN version | awk '{print $2}')-int$(git -C "$REPO" rev-parse --short HEAD)"
iso() { date -u +%Y-%m-%dT%H:%M:%S.%3NZ; }
echo "$KERNEL_SHA $KERNEL_VER $(iso)" > "$RAW/capture.meta"

PORTS_CLEAN=$(ss -tln 2>/dev/null | grep -cE ":($P0|$((P0+1))|$((P0+2))|$((P0+3)))\b" || true)
[ "$PORTS_CLEAN" = "0" ] || { echo "ports $P0..$((P0+3)) not free" >&2; exit 1; }

start_room() { # $1=name $2=port [$3=state dir] ..=extra serve flags
  local name="$1" port="$2"; shift 2
  local sdir="$RAW/state-$name"
  if [ -n "${1:-}" ] && [ "${1#--}" != "$1" ]; then :; else sdir="${1:-$sdir}"; shift; fi
  mkdir -p "$sdir"
  mkfifo -m 600 "$RAW/fifo-$name"
  "$BIN" --state "$sdir" serve --listen "127.0.0.1:$port" \
      --no-mdns --until-stdin-close "$@" \
      < "$RAW/fifo-$name" > "$RAW/banner-$name.json" 2> "$RAW/banner-$name.err" &
  eval "HOLD_$name=\$!"
  eval "exec ${WR_FDS[$name]}>$RAW/fifo-$name" 2>/dev/null || true
  local n=0
  until grep -q '"room"' "$RAW/banner-$name.json" 2>/dev/null; do
    sleep 0.2; n=$((n+1))
    if [ "$n" -gt 100 ]; then echo "banner timeout $name" >&2; return 1; fi
  done
}

stop_room() { # $1=name
  local name="$1"
  eval "exec ${WR_FDS[$name]}>&-"          # stdin EOF -> graceful kernel.stop
  eval "wait \$HOLD_$name" || true
  rm -f "$RAW/fifo-$name"
}

curljson() { curl -fsS -m 10 "$@"; }
pair() { # $1=port $2=code $3=role $4=name -> token (retries while pairing is locked)
  local n=0 tok=""
  while [ "$n" -lt 40 ]; do
    if tok=$(curljson -X POST "http://127.0.0.1:$1/session" \
        -H 'content-type: application/json' \
        -d '{"code":"'"$2"'","role":"'"$3"'","name":"'"$4"'"}' | "$NODE" -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{let j;try{j=JSON.parse(s)}catch{process.exit(1)}if(!j.token)process.exit(1);console.log(j.token)})'); then
      echo "$tok"; return 0
    fi
    n=$((n+1)); sleep 0.5
  done
  echo "pair failed on port $1" >&2; return 1
}
rpc() { # $1=state $2=port $3=token $4=action $5=args
  "$BIN" --state "$1" --room "http://127.0.0.1:$2" --token "$3" rpc "$4" ${5:+"$5"}
}

ROOM_A="$RAW/state-A"; ROOM_B="$RAW/state-B"; ROOM_C="$RAW/state-C"; ROOM_D="$RAW/state-D"

############ ROOM A — intact live ticks + wire capture (port P0) ############
start_room A "$P0" --sim uno-q --approval off --pairing-code 530187
TOKA=$(pair "$P0" 530187 owner "l2-owner")
"$BIN" --state "$ROOM_A" --room "http://127.0.0.1:$P0" --token "$TOKA" install "$REPO/examples/blink.json" > "$RAW/A-install.out"
"$BIN" --state "$ROOM_A" --room "http://127.0.0.1:$P0" --token "$TOKA" trial            > "$RAW/A-trial.out"
"$BIN" --state "$ROOM_A" --room "http://127.0.0.1:$P0" --token "$TOKA" promote          > "$RAW/A-promote.out"
curljson "http://127.0.0.1:$P0/mcu" -H "authorization: Bearer $TOKA" > "$RAW/A-mcu-1.json"
sleep 4
curljson "http://127.0.0.1:$P0/mcu" -H "authorization: Bearer $TOKA" > "$RAW/A-mcu-2.json"
# NOTE: log.read windows with skip(since) — since=0 returns from seq 1
# (since=1 DROPS the first event; a kernel/doc finding for the author lane)
curljson "http://127.0.0.1:$P0/logs?since=0" -H "authorization: Bearer $TOKA" > "$RAW/A-wire.json"
"$BIN" --state "$ROOM_A" --room "http://127.0.0.1:$P0" --token "$TOKA" logs --since 1 > "$RAW/A-logs-oracle.out" 2> "$RAW/A-logs-oracle.err" || true
ss -tlnp 2>/dev/null | grep "$P0" > "$RAW/A-ss.txt" || true
stop_room A
sha256sum "$ROOM_A/events.log" | awk '{print $1}' > "$RAW/A-events.sha"
cp "$ROOM_A/events.log" "$RAW/A-events.log"

############ ROOM B — rollback arc on frozen clock (port P0+1) ###############
start_room B "$((P0+1))" --sim uno-q --approval off --pairing-code 620913
TOKB=$(pair "$((P0+1))" 620913 owner "l2-owner")
"$BIN" --state "$ROOM_B" --room "http://127.0.0.1:$((P0+1))" --token "$TOKB" install "$REPO/examples/blink.json" > "$RAW/B-install.out"
"$BIN" --state "$ROOM_B" --room "http://127.0.0.1:$((P0+1))" --token "$TOKB" trial            > "$RAW/B-trial.out"
"$BIN" --state "$ROOM_B" --room "http://127.0.0.1:$((P0+1))" --token "$TOKB" promote          > "$RAW/B-promote.out"
stop_room B
# same room, restart with the frozen clock: the wall watchdog rolls back.
start_room B2 "$((P0+1))" "$ROOM_B" --sim uno-q --approval off --sim-clock frozen
sleep 8
"$BIN" --state "$ROOM_B" logs --since 1 > "$RAW/B-logs-oracle.out" 2> "$RAW/B-logs-oracle.err" || true
stop_room B2
sha256sum "$ROOM_B/events.log" | awk '{print $1}' > "$RAW/B-events.sha"
cp "$ROOM_B/events.log" "$RAW/B-events.log"

############ ROOM C — pairing fail + approval gate + deny (port P0+2) #######
start_room C "$((P0+2))" --sim uno-q --approval required --pairing-code 741258
TOKC=$(pair "$((P0+2))" 741258 owner "l2-owner")
# pairing codes are single-use: `pair` prints the code the rotate just minted
CODE2=$("$BIN" --state "$ROOM_C" pair)
TOKC2=$(pair "$((P0+2))" "$CODE2" agent "l2-agent")
CODE3=$("$BIN" --state "$ROOM_C" pair)
TOKC3=$(pair "$((P0+2))" "$CODE3" client "l2-page")
# wrong code AFTER the good pairs (a failure locks pairing for ~10s by design)
curljson -X POST "http://127.0.0.1:$((P0+2))/session" -H 'content-type: application/json' \
    -d '{"code":"000000","role":"owner","name":"nope"}' -o "$RAW/C-badpair.out" -w '%{http_code}\n' >> "$RAW/C-badpair.out" || true
sleep 1
"$BIN" --state "$ROOM_C" --room "http://127.0.0.1:$((P0+2))" --token "$TOKC" install "$REPO/examples/blink.json" > "$RAW/C-install.out"
# dangerous action from a non-owner -> approval.request
curljson -X POST "http://127.0.0.1:$((P0+2))/apps/trial" -H "authorization: Bearer $TOKC2" -o "$RAW/C-approval-request.json" -w '%{http_code}\n' >> "$RAW/C-approval-request.json" || true
rpc "$ROOM_C" "$((P0+2))" "$TOKC2" approval.list > "$RAW/C-approval-list.json" || true
APID=$("$NODE" -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{const j=JSON.parse(s);console.log(j.result.approvals[0].id)})' < "$RAW/C-approval-list.json")
# owner DENIES the approval
rpc "$ROOM_C" "$((P0+2))" "$TOKC" approval.decide "{\"id\":$APID,\"approve\":false}" > "$RAW/C-decide-deny.json"
# denied perm: the client holds no Logs perm -> refused receipt (exit 1)
rpc "$ROOM_C" "$((P0+2))" "$TOKC3" app.rollback '{"reason":"nope"}' > "$RAW/C-permdeny.json" 2>&1 || true
"$BIN" --state "$ROOM_C" logs --since 1 > "$RAW/C-logs-oracle.out" 2> "$RAW/C-logs-oracle.err" || true
stop_room C
sha256sum "$ROOM_C/events.log" | awk '{print $1}' > "$RAW/C-events.sha"
cp "$ROOM_C/events.log" "$RAW/C-events.log"

############ ROOM D — unicode/CRLF payload intact (port P0+3) ###############
start_room D "$((P0+3))" --sim uno-q --approval off --pairing-code 863190
# session names are ASCII-only in the kernel (1..=32 printable); the
# unicode/CRLF payload of this room rides in the manifest, not the name
TOKD=$(pair "$((P0+3))" 863190 owner "l2-owner")
"$BIN" --state "$ROOM_D" --room "http://127.0.0.1:$((P0+3))" --token "$TOKD" install "$REPO/tools/l2-goldens/gen/blink-unicode.json" > "$RAW/D-install.out"
"$BIN" --state "$ROOM_D" --room "http://127.0.0.1:$((P0+3))" --token "$TOKD" trial > "$RAW/D-trial.out" || true
stop_room D
sha256sum "$ROOM_D/events.log" | awk '{print $1}' > "$RAW/D-events.sha"
cp "$ROOM_D/events.log" "$RAW/D-events.log"

ss -tlnp 2>/dev/null | grep -E ":($P0|$((P0+1))|$((P0+2))|$((P0+3)))\b" > "$RAW/ss-after.txt" || true
# Receipt: only OUR daemon binary. (The author agent's crates-publish-retry
# command line also contains the word qroomd — match the path, not the name.)
pgrep -af 'target/debug/qroomd' > "$RAW/pgrep-after.txt" || echo 'no qroomd daemons alive' > "$RAW/pgrep-after.txt"
sha256sum "$RAW"/A-logs-oracle.out "$RAW"/A-wire.json "$RAW"/A-mcu-1.json "$RAW"/A-mcu-2.json >> "$RAW/capture.sha" 2>/dev/null || true
echo "capture done -> $RAW"
