# fixtures — provenance (REPLAY-banner fields)

Cut by `gen/mutate.mjs` from `gen/capture.sh` runs of the **int/p1-base** kernel build.
Every intact `events.log` was written end-to-end by the real kernel; every derived
file is a recorded surgical mutation of one intact chain (position, expectation, and
kernel cut live in each `manifest.json`). `qroomd logs` oracle exits are per manifest.

| fixture | class | room | kernel | recorded (ISO-8601) | events.log sha256 | observation sha256 |
| --- | --- | --- | --- | --- | --- | --- |
| `body-seq-offbyone-rehashed` | BROKEN | 377926a1ebe2 | v0.1.0-intf0d1b98 (f0d1b98) | 2027-01-01T05:48:52Z | 74a8ee0eff311e2437f5ecfcf04939cedbafc139a405b02ca0596ddd6a441ea7 | — (L1 owes the observation tape) |
| `byte-flip-hashdigit` | BROKEN | 377926a1ebe2 | v0.1.0-intf0d1b98 (f0d1b98) | 2027-01-01T05:48:52Z | 8f81a66708f38ccfa5696f6609b628a9a1c65def79e3054d93326e0779c71dac | — (L1 owes the observation tape) |
| `deny-approval-arc` | VERIFIED | 3a9a8dd992e0 | v0.1.0-intf0d1b98 (f0d1b98) | 2027-01-01T05:49:02Z | 3587f83e8642e6da7845096b9934f19bf60558d0cd3e84fc7239aa7bbb3fde16 | — (L1 owes the observation tape) |
| `empty-file` | VERIFIED | 377926a1ebe2 | v0.1.0-intf0d1b98 (f0d1b98) | 2027-01-01T05:48:52Z | e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855 | — (L1 owes the observation tape) |
| `hash-mismatch-valid-json` | BROKEN | 377926a1ebe2 | v0.1.0-intf0d1b98 (f0d1b98) | 2027-01-01T05:48:52Z | c6beb93677ef03eb7a872f9e2700cad7ed38d9345e067f366b246126a74863c8 | — (L1 owes the observation tape) |
| `intact-live-ticks` | VERIFIED | 377926a1ebe2 | v0.1.0-intf0d1b98 (f0d1b98) | 2027-01-01T05:48:52Z | 5ff772e671f2e482951c751c730db777ea631bbe658c4ddebc19c522f4a9f31e | 853f2b49989df36f56d55b8ad06ded35e72b4cb3172452f557204b18adeb15c4 |
| `intact-rollback-arc` | VERIFIED | 953e2c1b58c2 | v0.1.0-intf0d1b98 (f0d1b98) | 2027-01-01T05:49:01Z | 14ce743cd086cfc9380a2e4015116d6f9f828ab53adc1edc16160bdc298206c1 | — (L1 owes the observation tape) |
| `noncanonical-body-rehashed` | BROKEN | 377926a1ebe2 | v0.1.0-intf0d1b98 (f0d1b98) | 2027-01-01T05:48:52Z | e706ef69c768e6558be0c509141bd4f38d4a864871850053f5b7f0b7fe39d0d3 | — (L1 owes the observation tape) |
| `stale-suffix-replay` | BROKEN | 377926a1ebe2 | v0.1.0-intf0d1b98 (f0d1b98) | 2027-01-01T05:48:52Z | ae463b3f7b8a9dacad0c04791449f0801d0f92c0536224655e6d8b32e7376423 | — (L1 owes the observation tape) |
| `truncated-lineboundary` | VERIFIED | 377926a1ebe2 | v0.1.0-intf0d1b98 (f0d1b98) | 2027-01-01T05:48:52Z | ba77cc0814b523952c2f868af6354907f6a9b4f761094b501f03c15e8499e717 | — (L1 owes the observation tape) |
| `truncated-midline` | BROKEN | 377926a1ebe2 | v0.1.0-intf0d1b98 (f0d1b98) | 2027-01-01T05:48:52Z | 6f9344a0513ca47c2e15593ece62d983b305ea17738cbbb5c9184b9acfc39ed3 | — (L1 owes the observation tape) |
| `unicode-crlf-intact` | VERIFIED | 568d2fb5b193 | v0.1.0-intf0d1b98 (f0d1b98) | 2027-01-01T05:50:35Z | db8504b6140549660cd44c9a8b0f25bdf9a62bd210e4bca7dffadb61906f39ac | — (L1 owes the observation tape) |
| `wire-flip` | wire BROKEN | 377926a1ebe2 | v0.1.0-intf0d1b98 (f0d1b98) | 2027-01-01T05:48:52Z | — | — (L1 owes the observation tape) |

Banner doctrine (QB9): a replay page shows `recorded`, `kernel version`, `log sha256`,
`observation sha256`. Pin animation must come from the observation tape — the room log
carries no pin state (P1 §6).
