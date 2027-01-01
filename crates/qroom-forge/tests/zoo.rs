//! The hardware zoo at kernel level: five pieces, each with its pipeline,
//! its danger gate proven from both sides (refused without a grant, permitted
//! with one, the event trail proving which), its unknown-pin refusal, and a
//! failure mode. Plus the observation tape: chain, tamper cut, and a byte-
//! stable KAT of the arm pick-place run.

use std::path::PathBuf;
use std::sync::Arc;

use qroom_core::json::Json;
use qroom_core::log::EventLog;
use qroom_core::perm::Role;
use qroom_core::time::ManualClock;
use qroom_forge::kernel::{Kernel, KernelConfig};
use qroom_hal::SimProfile;

const CODE: &str = "123456";

struct Rig {
    dir: PathBuf,
    clock: Arc<ManualClock>,
    k: Kernel,
    owner: u64,
}

fn state_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("qroom-zoo-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

/// A room booted on one zoo profile, approval Required, ManualClock.
fn zoo(tag: &str, profile: &str) -> Rig {
    let dir = state_dir(tag);
    let p = SimProfile::builtin(profile).unwrap();
    let mut cfg = KernelConfig::new(&dir, p.board.clone());
    cfg.pairing_code = Some(CODE.into());
    cfg.sync_each = false;
    cfg.sim_profile = Some(p.clone());
    let clock = Arc::new(ManualClock::default());
    let mut k = Kernel::open(cfg, Box::new(p.bridge()), clock.clone()).unwrap();
    let (pairing, _) = k.pair(CODE, Role::Owner, "casey", None).unwrap();
    Rig {
        dir,
        clock,
        k,
        owner: pairing.session.id,
    }
}

fn client(k: &mut Kernel, name: &str) -> u64 {
    let (p, _) = k
        .pair(
            &k.pairing_code().unwrap(),
            Role::Client,
            name,
            Some(vec!["read", "operate", "logs"]),
        )
        .unwrap();
    p.session.id
}

fn json(s: &str) -> Json {
    Json::parse(s).unwrap()
}

fn stage(stage: &str, ops: &str) -> Json {
    json(&format!(r#"{{"stage":"{stage}","ops":{ops}}}"#))
}

fn kinds(k: &Kernel, kind: &str) -> Vec<Json> {
    k.log
        .events()
        .filter(|e| e.kind == kind)
        .map(|e| e.data.clone())
        .collect()
}

fn example(name: &str) -> Json {
    let text = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples")
            .join(name),
    )
    .unwrap();
    Json::parse(&text).unwrap()
}

fn install(r: &mut Rig, file: &str, who: u64) -> Json {
    let doc = example(file);
    let r = r.k.call("app.install", doc, Some(who));
    assert!(r.ok, "{}", r.to_json());
    r.result
}

#[test]
fn arm_pipeline_happy_path_with_app_on_the_live_fold() {
    let mut r = zoo("arm-happy", "arm-6dof");
    // The pick-place gripper app, end to end: install, trial, promote.
    let owner = r.owner;
    let inst = install(&mut r, "arm-pick-place.json", owner);
    assert_eq!(inst.get("fit").and_then(|f| f.bool("ok")), Some(true));
    let t = r.k.call("app.trial", Json::Null, Some(r.owner));
    assert!(t.ok, "{}", t.to_json());
    assert_eq!(t.result.bool("pass"), Some(true), "{}", t.result);
    let p = r.k.call("app.promote", Json::Null, Some(r.owner));
    assert!(p.ok, "{}", p.to_json());
    // The pick-place pipeline, owner-driven: every stage lands as a room
    // event with its place in the profile pipeline.
    for (i, (s, ops)) in [
        ("home", r#"[{"pin":"J0","duty":0},{"pin":"J1","duty":128}]"#),
        (
            "approach",
            r#"[{"pin":"J1","duty":180},{"pin":"J2","duty":60}]"#,
        ),
        ("grip", "[]"),
        ("lift", r#"[{"pin":"J2","duty":150}]"#),
        ("move", r#"[{"pin":"J0","duty":200}]"#),
        (
            "place",
            r#"[{"pin":"J1","duty":140},{"pin":"J2","duty":200}]"#,
        ),
        ("release", "[]"),
    ]
    .iter()
    .enumerate()
    {
        let r2 = r.k.call("pipeline.stage", stage(s, ops), Some(r.owner));
        assert!(r2.ok, "stage {s}: {}", r2.to_json());
        let ev = kinds(&r.k, "pipeline.stage").pop().unwrap();
        assert_eq!(
            (ev.str("stage"), ev.uint("index"), ev.uint("of")),
            (Some(*s), Some(i as u32), Some(7)),
            "stage {s}"
        );
        r.clock.advance_ms(50);
    }
    let evs = kinds(&r.k, "pipeline.stage");
    assert_eq!(evs.len(), 7, "one event per stage");
    // The observation tape exists, verifies, and carries the pins the
    // spreadsheet and the visual need. One frame per action at least.
    let tape = EventLog::open(&r.dir.join("observations.jsonl"), false).unwrap();
    assert!(tape.verify());
    assert!(tape.len() >= 10, "frames for every step: {}", tape.len());
    assert!(tape.events().all(|e| e.kind == "obs.frame"));
    let last = tape.events().last().unwrap();
    let pins = last.data.get("mcu").unwrap().list("pins").unwrap();
    let j0 = pins.iter().find(|p| p.str("pin") == Some("J0")).unwrap();
    assert_eq!((j0.str("mode"), j0.uint("duty")), (Some("pwm"), Some(200)));
    assert_eq!(last.data.str("trigger"), Some("stage"));
    assert_eq!(last.data.str("stage"), Some("release"));
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn arm_danger_gate_refuses_without_a_grant_permits_with_one() {
    let mut r = zoo("arm-danger", "arm-6dof");
    let c = client(&mut r.k, "page");
    // A client driving a joint: refused — the call waits as an approval.
    let a = stage("approach", r#"[{"pin":"J1","duty":180}]"#);
    let first = r.k.call("pipeline.stage", a.clone(), Some(c));
    assert_eq!(first.code(), Some("approval_required"));
    let id = first.approval.unwrap();
    assert!(!first.ok && first.http_status() == 202);
    // The gated pin via hal.pwm waits the same way.
    let pwm =
        r.k.call("hal.pwm", json(r#"{"pin":"J0","duty":90}"#), Some(c));
    assert_eq!(pwm.code(), Some("approval_required"));
    let pwm_id = pwm.approval.unwrap();
    // Decline one, grant the other.
    let d = r.k.call(
        "approval.decide",
        json(&format!(r#"{{"id":{pwm_id},"approve":false}}"#)),
        Some(r.owner),
    );
    assert!(d.ok, "{}", d.to_json());
    let retry_declined =
        r.k.call("hal.pwm", json(r#"{"pin":"J0","duty":90}"#), Some(c));
    assert_eq!(retry_declined.code(), Some("approval_denied"));
    let g = r.k.call(
        "approval.decide",
        json(&format!(r#"{{"id":{id},"approve":true}}"#)),
        Some(r.owner),
    );
    assert!(g.ok, "{}", g.to_json());
    let retry = r.k.call("pipeline.stage", a, Some(c));
    assert!(retry.ok, "{}", retry.to_json());
    // The event trail proves which was granted and which declined.
    let dec = kinds(&r.k, "approval.decide");
    assert_eq!(dec.len(), 2);
    assert!(dec
        .iter()
        .any(|d| d.uint("id") == Some(id as u32) && d.bool("approve") == Some(true)));
    assert!(dec
        .iter()
        .any(|d| d.uint("id") == Some(pwm_id as u32) && d.bool("approve") == Some(false)));
    assert_eq!(kinds(&r.k, "approval.request").len(), 2);
    assert_eq!(
        kinds(&r.k, "pipeline.stage").len(),
        1,
        "only the granted stage ran"
    );
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn arm_refuses_unknown_pins_and_out_of_range_joints() {
    let mut r = zoo("arm-refuse", "arm-6dof");
    // The L1 gate on a pipeline op: the refusal names the pin.
    let e = r.k.call(
        "pipeline.stage",
        stage("approach", r#"[{"pin":"J7","duty":5}]"#),
        Some(r.owner),
    );
    assert_eq!(e.code(), Some("no_pin"));
    assert!(e.err().unwrap().contains("J7"));
    // Joint limit: J1 spans duty 20..=235; 250 is past the stop, and the
    // joint never moved.
    let e = r.k.call(
        "pipeline.stage",
        stage("approach", r#"[{"pin":"J1","duty":250}]"#),
        Some(r.owner),
    );
    assert_eq!(e.code(), Some("out_of_range"));
    assert!(e.err().unwrap().contains("J1"));
    let e =
        r.k.call("hal.pwm", json(r#"{"pin":"J1","duty":5}"#), Some(r.owner));
    assert_eq!(e.code(), Some("out_of_range"), "below the low stop too");
    let pin = r.k.call("hal.read", json(r#"{"pin":"J1"}"#), Some(r.owner));
    assert_eq!(
        pin.result.str("mode"),
        Some("unconfigured"),
        "J1 was never driven"
    );
    // Unknown stage names are refused with the pipeline in the message.
    let e =
        r.k.call("pipeline.stage", stage("backflip", "[]"), Some(r.owner));
    assert_eq!(e.code(), Some("unknown_stage"));
    assert!(e.err().unwrap().contains("approach"));
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn rover_clamps_its_motors_and_walks_waypoints() {
    let mut r = zoo("rover", "rover-2wd");
    let e = r.k.call(
        "hal.pwm",
        json(r#"{"pin":"L_PWM","duty":250}"#),
        Some(r.owner),
    );
    assert_eq!(
        e.code(),
        Some("out_of_range"),
        "250 is past the rover's 220"
    );
    let s = r.k.call(
        "pipeline.stage",
        stage(
            "wp1",
            r#"[{"pin":"L_PWM","duty":120},{"pin":"R_PWM","duty":120}]"#,
        ),
        Some(r.owner),
    );
    assert!(s.ok, "{}", s.to_json());
    // Stalled-motor failure mode, as an app the operator ships: a held
    // bumper drives both motors to 0 while the tick keeps moving.
    let doc = json(
        r#"{"manifest":{"app":"rover-guard","version":"0.1.0","title":"Bumper guard",
        "components":["mcu"],"needs":["rtos_sketch","gpio_read","gpio_write","pwm"],"flash_kb":4,"ram_mb":0,"storage_mb":1,
        "health":{"settle_ms":50,"heartbeat_ms":500,"watchdog_ms":5000,"tests":[{"name":"stall",
          "steps":[{"set":{"pin":"BUMP_L","level":"high"}},
                   {"expect_pwm":{"pin":"L_PWM","duty":0,"within":0}},
                   {"expect_pwm":{"pin":"R_PWM","duty":0,"within":0}}]}]}},
        "sketch":{"name":"bumper","tick_ms":20,
          "inputs":[{"name":"b","digital":{"pin":"BUMP_L"}}],
          "rules":[{"id":"s","when":{"input":"b","op":"==","value":1},
            "then":[{"pwm":{"pin":"L_PWM","duty":0}},{"pwm":{"pin":"R_PWM","duty":0}}],
            "else":[{"pwm":{"pin":"L_PWM","duty":90}},{"pwm":{"pin":"R_PWM","duty":90}}]}]}}"#,
    );
    let i = r.k.call("app.install", doc, Some(r.owner));
    assert!(i.ok, "{}", i.to_json());
    let t = r.k.call("app.trial", Json::Null, Some(r.owner));
    assert_eq!(
        t.result.bool("pass"),
        Some(true),
        "stall proved: {}",
        t.result
    );
    assert!(
        t.result.uint("ticks").unwrap() > 0,
        "the heartbeat moved while stalled"
    );
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn forge_line_press_is_gated_and_the_jam_is_observable() {
    let mut r = zoo("forge", "forge-line");
    let c = client(&mut r.k, "page");
    // press.engage: a client engaging the press waits for the owner.
    let a = stage("press", r#"[{"pin":"ST_PRESS","level":"high"}]"#);
    let first = r.k.call("pipeline.stage", a.clone(), Some(c));
    assert_eq!(first.code(), Some("approval_required"));
    let id = first.approval.unwrap();
    r.k.call(
        "approval.decide",
        json(&format!(r#"{{"id":{id},"approve":true}}"#)),
        Some(r.owner),
    );
    assert!(r.k.call("pipeline.stage", a, Some(c)).ok);
    let st = r.k.call("hal.read", json(r#"{"pin":"ST_PRESS"}"#), Some(c));
    assert_eq!(st.result.str("level"), Some("high"));
    // The jam failure mode: a held JAM input drives the belt to 0 while the
    // line stays alive — proven on the pins during the trial.
    let doc = json(
        r#"{"manifest":{"app":"line-guard","version":"0.1.0","title":"Jam guard",
        "components":["mcu"],"needs":["rtos_sketch","gpio_read","gpio_write","pwm"],"flash_kb":4,"ram_mb":0,"storage_mb":1,
        "health":{"settle_ms":50,"heartbeat_ms":500,"watchdog_ms":5000,"tests":[{"name":"jam",
          "steps":[{"set":{"pin":"JAM","level":"high"}},
                   {"expect_pwm":{"pin":"CONV","duty":0,"within":0}}]}]}},
        "sketch":{"name":"jam","tick_ms":20,
          "inputs":[{"name":"j","digital":{"pin":"JAM"}}],
          "rules":[{"id":"j","when":{"input":"j","op":"==","value":1},
            "then":[{"pwm":{"pin":"CONV","duty":0}}],
            "else":[{"pwm":{"pin":"CONV","duty":120}}]}]}}"#,
    );
    let i = r.k.call("app.install", doc, Some(r.owner));
    assert!(i.ok, "{}", i.to_json());
    let t = r.k.call("app.trial", Json::Null, Some(r.owner));
    assert_eq!(t.result.bool("pass"), Some(true), "{}", t.result);
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn gantry_estop_arc_never_gates_the_estop_and_only_the_keyed_reset_clears() {
    let mut r = zoo("gantry", "gantry-estop");
    let c = client(&mut r.k, "page");
    // Owner raises the winch.
    let up = r.k.call(
        "pipeline.stage",
        stage(
            "raise",
            r#"[{"pin":"W_DIR","level":"high"},{"pin":"W_PWM","duty":180}]"#,
        ),
        Some(r.owner),
    );
    assert!(up.ok, "{}", up.to_json());
    // A client's estop is ALWAYS permitted — safety law: no approval.
    let stop = r.k.call(
        "pipeline.stage",
        stage(
            "estop",
            r#"[{"pin":"W_PWM","duty":0},{"pin":"W_DIR","level":"low"}]"#,
        ),
        Some(c),
    );
    assert!(stop.ok, "{}", stop.to_json());
    assert_eq!(stop.result.bool("latched"), Some(true));
    // While latched: gated operates and stages are refused by name of the latch.
    let e =
        r.k.call("hal.pwm", json(r#"{"pin":"W_PWM","duty":90}"#), Some(c));
    assert_eq!(e.code(), Some("latched"));
    let e =
        r.k.call("pipeline.stage", stage("raise", "[]"), Some(r.owner));
    assert_eq!(e.code(), Some("latched"));
    // The owner's reset without the sim-key: refused, key named.
    let e =
        r.k.call("pipeline.stage", stage("reset", "[]"), Some(r.owner));
    assert_eq!(e.code(), Some("key_required"));
    assert!(e.err().unwrap().contains("KEY"));
    // The two-call sim-key sequence: drive the key (ungated), then reset.
    let k = r.k.call(
        "hal.write",
        json(r#"{"pin":"KEY","level":"high"}"#),
        Some(c),
    );
    assert!(k.ok, "the sim-key is ungated: {}", k.to_json());
    let e = r.k.call("pipeline.stage", stage("reset", "[]"), Some(c));
    assert_eq!(
        e.code(),
        Some("approval_required"),
        "reset still needs the owner"
    );
    let id = e.approval.unwrap();
    r.k.call(
        "approval.decide",
        json(&format!(r#"{{"id":{id},"approve":true}}"#)),
        Some(r.owner),
    );
    let reset = r.k.call("pipeline.stage", stage("reset", "[]"), Some(c));
    assert!(reset.ok, "{}", reset.to_json());
    assert_eq!(reset.result.bool("latched"), Some(false));
    // The event trail proves the whole arc, latched_after included.
    let evs = kinds(&r.k, "pipeline.stage");
    let seq: Vec<(&str, bool, bool)> = evs
        .iter()
        .map(|e| {
            (
                e.str("stage").unwrap(),
                e.bool("latched") == Some(true),
                e.bool("latched_after") == Some(true),
            )
        })
        .collect();
    assert_eq!(
        seq,
        vec![
            ("raise", false, false),
            ("estop", false, true),
            ("reset", true, false),
        ],
        "every STAGE THAT RAN is an event; the latched refusals left no event"
    );
    // The estop event itself was never gated.
    let estop_ev = evs
        .iter()
        .find(|e| e.str("stage") == Some("estop"))
        .unwrap();
    assert_eq!(estop_ev.bool("gated"), Some(false));
    // And after the reset a gated operate waits for approval again (not latched).
    let g =
        r.k.call("hal.pwm", json(r#"{"pin":"W_PWM","duty":90}"#), Some(c));
    assert_eq!(g.code(), Some("approval_required"));
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn uno_q_missing_heartbeat_shape_reads_as_absence_not_guess() {
    let mut r = zoo("unoq", "uno-q");
    // A sketch on the declared-and-quiet sensor 0x49: the read fails, the
    // sketch holds its last value, the LED never moves, the heartbeat ticks.
    // That is the missing-heartbeat shape, on a stock profile, with no hook.
    let doc = json(
        r#"{"manifest":{"app":"quiet-heartbeat","version":"0.1.0","title":"Quiet sensor",
        "components":["mcu"],"needs":["rtos_sketch","i2c","gpio_write"],"flash_kb":4,"ram_mb":0,"storage_mb":1,
        "health":{"settle_ms":100,"heartbeat_ms":500,"watchdog_ms":5000,"tests":[{"name":"absence",
          "steps":[{"wait":{"ms":200}},{"expect":{"pin":"LED","level":"low","within_ms":200}}]}]}},
        "sketch":{"name":"quiet","tick_ms":20,
          "inputs":[{"name":"t","i2c":{"bus":1,"addr":73,"scale":0.25}}],
          "rules":[{"id":"hot","when":{"input":"t","op":">","value":30},"then":[{"set":{"pin":"LED","level":"high"}}],"else":[{"set":{"pin":"LED","level":"low"}}]}]}}"#,
    );
    let i = r.k.call("app.install", doc, Some(r.owner));
    assert!(i.ok, "{}", i.to_json());
    let t = r.k.call("app.trial", Json::Null, Some(r.owner));
    assert_eq!(t.result.bool("pass"), Some(true), "{}", t.result);
    assert!(
        t.result.uint("ticks").unwrap() > 0,
        "the room is alive; the sensor is not"
    );
    // The profile's pipeline records the tutorial spine as room events.
    for s in ["task", "stage", "trial", "promote", "receipt"] {
        let e = r.k.call("pipeline.stage", stage(s, "[]"), Some(r.owner));
        assert!(e.ok, "{}", e.to_json());
    }
    assert_eq!(kinds(&r.k, "pipeline.stage").len(), 5);
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn observation_tape_chains_and_a_tamper_cut_is_reported() {
    let mut r = zoo("tape", "rover-2wd");
    let path = r.dir.join("observations.jsonl");
    r.k.call(
        "hal.write",
        json(r#"{"pin":"LED","level":"high"}"#),
        Some(r.owner),
    );
    r.clock.advance_ms(1000);
    for _ in 0..8 {
        r.k.tick();
        r.clock.advance_ms(250);
    }
    {
        let tape = EventLog::open(&path, false).unwrap();
        assert!(tape.verify());
        assert!(tape.len() >= 3, "reconcile, operate, ticks: {}", tape.len());
        let kinds: Vec<&str> = tape.events().map(|e| e.kind.as_str()).collect();
        assert!(kinds.iter().all(|k| *k == "obs.frame"));
        let triggers: Vec<&str> = tape
            .events()
            .filter_map(|e| e.data.str("trigger"))
            .collect();
        assert!(
            triggers.contains(&"reconcile")
                && triggers.contains(&"operate")
                && triggers.contains(&"tick"),
            "{triggers:?}"
        );
    }
    // Tamper: one byte in the middle, and the tape cut is reported at open
    // — same discipline as the room log.
    let mut bytes = std::fs::read(&path).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] = if bytes[mid] == b'a' { b'b' } else { b'a' };
    std::fs::write(&path, &bytes).unwrap();
    let tape = EventLog::open(&path, false).unwrap();
    assert!(tape.recovered.is_some(), "the break is found");
    assert!(tape.verify(), "what survives verifies");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn observation_tape_is_optional() {
    let dir = state_dir("noobs");
    let p = SimProfile::builtin("rover-2wd").unwrap();
    let mut cfg = KernelConfig::new(&dir, p.board.clone());
    cfg.pairing_code = Some(CODE.into());
    cfg.sync_each = false;
    cfg.sim_profile = Some(p.clone());
    cfg.observe = false;
    let mut k = Kernel::open(cfg, Box::new(p.bridge()), Arc::new(ManualClock::default())).unwrap();
    let (pairing, _) = k.pair(CODE, Role::Owner, "casey", None).unwrap();
    k.call(
        "hal.write",
        json(r#"{"pin":"LED","level":"high"}"#),
        Some(pairing.session.id),
    );
    assert!(
        !dir.join("observations.jsonl").exists(),
        "the tape is opt-in"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The KAT: the arm pick-place run byte-for-byte. Driven by a fixed event
/// sequence on the ManualClock, `observations.jsonl` is deterministic; the
/// committed fixture is the contract the replay tier and the L3 page anchor
/// on. Re-bless only with a reason: KAT_BLESS=1 cargo test --test zoo.
#[test]
fn arm_pick_place_observation_kat_is_byte_stable() {
    let mut r = zoo("arm-kat", "arm-6dof");
    let owner = r.owner;
    install(&mut r, "arm-pick-place.json", owner);
    assert!(r.k.call("app.trial", Json::Null, Some(r.owner)).ok);
    r.clock.advance_ms(100);
    assert!(r.k.call("app.promote", Json::Null, Some(r.owner)).ok);
    r.clock.advance_ms(100);
    for (s, ops) in [
        ("home", r#"[{"pin":"J0","duty":0},{"pin":"J1","duty":128}]"#),
        (
            "approach",
            r#"[{"pin":"J1","duty":180},{"pin":"J2","duty":60}]"#,
        ),
        ("grip", "[]"),
        ("lift", r#"[{"pin":"J2","duty":150}]"#),
        ("move", r#"[{"pin":"J0","duty":200}]"#),
        (
            "place",
            r#"[{"pin":"J1","duty":140},{"pin":"J2","duty":200}]"#,
        ),
        ("release", "[]"),
    ] {
        assert!(r.k.call("pipeline.stage", stage(s, ops), Some(r.owner)).ok);
        r.clock.advance_ms(50);
    }
    let fresh = std::fs::read(r.dir.join("observations.jsonl")).unwrap();
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/arm-kat-observations.jsonl");
    if std::env::var("KAT_BLESS").is_ok() || !fixture.exists() {
        std::fs::create_dir_all(fixture.parent().unwrap()).unwrap();
        std::fs::write(&fixture, &fresh).unwrap();
        eprintln!("blessed {} bytes into {}", fresh.len(), fixture.display());
    }
    let want = std::fs::read(&fixture).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&fresh),
        String::from_utf8_lossy(&want),
        "the observation tape of the pick-place run moved byte-wise"
    );
    // And the fixture itself is a verified chain.
    let tmp = state_dir("arm-kat-verify");
    std::fs::create_dir_all(&tmp).unwrap();
    let p = tmp.join("observations.jsonl");
    std::fs::write(&p, &want).unwrap();
    let tape = EventLog::open(&p, false).unwrap();
    assert!(tape.verify());
    assert!(tape.len() >= 10);
    let _ = std::fs::remove_dir_all(&tmp);
    let _ = std::fs::remove_dir_all(&r.dir);
}
