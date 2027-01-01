# Integrating QRoom with the lower vessel levels

QRoom is the resident contract on a UNO Q or VENTUNO Q. The vessel work around it already has other layers. This note says what may talk to what.

## Layers

| Layer | Lives on | Sees |
|---|---|---|
| Sender | engine, tanks, sounder, RAI | volts, ohms, hertz, pulses, NMEA |
| Converter | ESP32 or a board-side scaler | the sender, plus a named curve |
| Helm / captain view | gauges, phone, TimeZero, Quilt sheet | the converted quantity |
| QRoom | Linux on the Q board | board profile, log, app slots, approvals |
| MCU | Zephyr on the STM32 | pins and the running sketch |
| Thor / Orin | cortex and perception | sheets, traces, training |

A station reads through its converter. The captain's sheet holds temperature. The engine room can still hold the sender voltage. Those are two addresses.

## What QRoom should own

- The board profile and the probed RAM/storage of *this* Q unit.
- The hash-chained log of what that room did.
- App stage, trial, promote, rollback, and the watchdog.
- Pairing, roles, and one-shot approvals for dangerous calls.

## What QRoom should not own

- The vessel spreadsheet. Quilt already names shared cells.
- Pin driving from Thor. The MCU plane stays on the board.
- A claim that the simulator trial is a hardware trial.
- The 254-byte Bridge budget as a QRoom HTTP limit. Those are different wires.

## First hardware join

1. Run `qroomd probe` on the Q board Linux. Confirm `model` is `uno-q` from the live device tree.
2. Keep `mcu_plane` honest: simulator until the `arduino-router` client exists.
3. Speak MessagePack-RPC to the router socket as a separate process. Stay at or under 254 request bytes on this UNO Q until a new measurement says otherwise.
4. Leave `grok/ping` answering if that measurement sketch is the one on the MCU.
5. Publish only receipts upward: health, vitality, staged digest, trial result. Do not publish a pin write as a captain command.

## Two boards

Each Q unit is its own room, with its own log and pairing code. Two UNO Q boards are two rooms. They do not share a state directory. Discovery is `_qroom._tcp.local` plus the board serial from USB or ADB.
