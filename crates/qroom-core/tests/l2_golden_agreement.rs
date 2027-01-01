//! L2 KAT — the kernel side of the three-way agreement.
//!
//! `web/qroom-chain.js` claims byte-parity with this kernel's verifier
//! (`EventLog::open` / `decode_line` / canonical `Json`). This test is the
//! authority: it replays every golden fixture in `tools/l2-goldens/fixtures/`
//! through the real `EventLog` and asserts the manifest's recorded kernel
//! expectation (kept / dropped / reason / head), never touching the golden
//! itself (open repairs in place, so it runs on a temp copy). If a manifest
//! expectation was reasoned wrong, this test fails — fix the expectation
//! against the kernel, never the kernel against the walker. The walker side
//! runs in `tools/l2-goldens/kat.mjs` on node 22 + node 24; the shared float
//! spelling table (`float-parity.json`) pins the Rust `f64` Display dialect
//! both sides re-implemented.

use std::fs;
use std::path::{Path, PathBuf};

use qroom_core::codec::hex_encode;
use qroom_core::json::Json;
use qroom_core::log::EventLog;

fn goldens() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/l2-goldens/fixtures")
}

fn read_json(path: &Path) -> Json {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    Json::parse(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn kernel_open_agrees_with_every_golden_manifest() {
    let root = goldens();
    let mut dirs: Vec<PathBuf> = fs::read_dir(&root)
        .unwrap_or_else(|e| panic!("{}: {e}", root.display()))
        .map(|e| e.unwrap().path())
        .filter(|d| d.join("manifest.json").is_file())
        .collect();
    dirs.sort();
    let mut checked = 0usize;
    for dir in dirs {
        let man = read_json(&dir.join("manifest.json"));
        let exp = match man.get("expected") {
            Some(e) if !e.is_null() => e,
            _ => continue,
        };
        let log_path = dir.join("events.log");
        if !log_path.is_file() {
            continue;
        }
        let name = dir.file_name().unwrap().to_string_lossy().to_string();
        let tmp = std::env::temp_dir().join(format!("qroom-l2-kat-{}-{name}", std::process::id()));
        let _ = fs::remove_file(&tmp);
        fs::write(&tmp, fs::read(&log_path).unwrap()).unwrap();
        let kept_want = exp.uint("kept").unwrap() as usize;
        let recovered_want = exp.bool("recovered").unwrap();
        let head_want = exp.str("headHex").unwrap().to_string();
        {
            let log = EventLog::open(&tmp, false).unwrap();
            assert_eq!(log.len(), kept_want, "{name}: kept");
            match log.recovered.as_ref() {
                None => assert!(
                    !recovered_want,
                    "{name}: kernel repaired, manifest says clean"
                ),
                Some(r) => {
                    assert!(recovered_want, "{name}: kernel cut, manifest says clean");
                    assert_eq!(r.kept, kept_want, "{name}: repaired.kept");
                    assert_eq!(
                        r.dropped,
                        exp.uint("dropped").unwrap() as usize,
                        "{name}: repaired.dropped"
                    );
                    assert_eq!(
                        r.reason,
                        exp.str("reason").unwrap(),
                        "{name}: repaired.reason"
                    );
                }
            }
            assert!(log.verify(), "{name}: the surviving prefix must verify");
            assert_eq!(hex_encode(&log.head()), head_want, "{name}: head");
        }
        fs::remove_file(&tmp).unwrap();
        checked += 1;
    }
    assert!(
        checked >= 10,
        "expected >= 10 file fixtures with kernel expectations, got {checked}"
    );
}

#[test]
fn float_canonical_spellings_match_the_shared_table() {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/l2-goldens/float-parity.json");
    // the table is a top-level JSON array
    let arr = match read_json(&p) {
        Json::Arr(a) => a,
        _ => panic!("float-parity.json must be an array"),
    };
    assert!(arr.len() >= 20, "table too small: {}", arr.len());
    for it in &arr {
        let n = it.num("v").expect("v");
        let s = it.str("s").expect("s");
        assert_eq!(Json::n(n).to_string(), s, "float {n}");
    }
    // write_num's non-finite guard (the parser can never produce these):
    assert_eq!(Json::Num(f64::NAN).to_string(), "null");
    assert_eq!(Json::Num(f64::INFINITY).to_string(), "null");
    assert_eq!(Json::Num(f64::NEG_INFINITY).to_string(), "null");
}
