# QRoom on Thor and the attached UNO Q

Checked 2026-12-31 on host `thor`. This note records what this machine and the attached board actually showed. It does not replace [CHARTER.md](CHARTER.md). When they disagree, the code and the measurement win.

## What Thor is

Thor is an NVIDIA Jetson AGX Thor Developer Kit, hostname `thor`, aarch64, Ubuntu 24.04. Device tree model: `NVIDIA Jetson AGX Thor Developer Kit`. Compatible includes `nvidia,tegra264`. `qroom_core::board::classify` returns `None` for that string. A probe on Thor is therefore an unknown board, not a UNO Q.

QRoom is a room kernel for UNO Q and VENTUNO Q. Thor is the workshop host: it can compile the aarch64 daemon, run the simulator, and talk to boards on USB or the LAN. It is not itself a Q room.

## The attached UNO Q

At 18:37 on 2026-12-31 Thor saw one UNO Q:

| Fact | Value |
|---|---|
| USB | `2341:0078`, serial `577674802` |
| ADB | `577674802`, `device` |
| hostname | `uno-q` |
| kernel | `Linux uno-q 6.16.7-g0dd6551ae96b aarch64` |
| device tree model | `Arduino SA,Imola` |
| compatible | `arduino,imola`, `qcom,qcm2290`, `qcom,qrb2210` |
| OS | Debian GNU/Linux 13 (trixie) |
| MemTotal | 3758016 kB |
| `qroomd probe` RAM | 3669 MB |
| `qroomd probe` storage | 29820 MB, from `mmcblk0` size 61071360 sectors |
| router socket | `/var/run/arduino-router.sock` present |
| probe toolchains | `python` only, for the `arduino` ADB user |

The first probe on this board reported `storage_mb: null`. `/sys/block/mmcblk0` has a size and no `partition` file. The probe had treated a missing `partition` file as a partition and skipped the disk. That is fixed. A later probe reported 29820 MB.

`classify("Arduino SA,Imola", "... qcom,qrb2210")` returns `uno-q` because the compatible string contains `qrb2210`. The model string alone would not match. That live pair is now a unit test.

A second UNO Q was described as present on the bench, one on USB-A and one on USB-C. At this check only serial `577674802` was on USB, ADB, or Arduino mDNS. The second unit is not treated as attached until it appears.

## Bridge facts QRoom must keep

These were measured earlier on this same UNO Q. They are transport facts, not QRoom features.

- Bridge calls from Thor go through ADB to `/var/run/arduino-router.sock`.
- Do not open Thor `/dev/ttyACM0` or the board `/dev/ttyHS1` for Bridge work.
- After reset, a Bridge request of 254 bytes succeeded and 255 bytes wedged the MCU until `arduino-reset`.
- `grok/ping` is the leave-behind health check. GREEN is a health receipt, not permission to drive a pin.
- This sitting did not flash the MCU, did not drive pins, and did not open those serial devices.

## What 0.1 still does not do

`qroomd serve` without `--sim` probes the Linux profile and still runs the MCU simulator. The banner says `"mcu_plane":"simulator"`. The real `arduino-router` MessagePack-RPC bridge is still P1. Linking `arduino-router` into this MIT crate is still refused; the bridge must stay a separate process.

## Lower-level fit

QRoom sits on the Linux plane of a Q board. The lower levels already in this estate are:

- ESP32 nerves and converters: raw sender units become helm and captain views.
- UNO Q / VENTUNO Q: spinal observers. They watch, receipt, and hold learned vectors. They do not seize the wheel.
- Quilt / spreadsheet: shared addresses. A QRoom room is one board's address book, not the whole vessel sheet.
- Vessel conduit frames: GREEN, TRIP, LATENT, under the 254-byte Bridge budget.

The right integration is a client, not a merge. A vessel sheet can read a QRoom `/health` and `/vitals` receipt. A QRoom room should not pretend to be the captain's spreadsheet, and the spreadsheet should not drive MCU pins. Promotion still needs a trial of that exact build. The simulator is not that trial.
