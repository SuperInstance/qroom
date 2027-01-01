//! The contract of the kernel, proven on a simulated board: the page is a
//! view, permissions bound every session, dangerous calls wait for the owner,
//! an app cannot claim what the board lacks, nothing is promoted without a
//! passing trial of that exact build, a bad promotion cannot brick the board,
//! state survives a restart, and the forge runs the whole loop.

use std::path::PathBuf;
use std::sync::mpsc::TryRecvError;
use std::sync::Arc;

use qroom_core::board::BoardProfile;
use qroom_core::json::Json;
use qroom_core::manifest::Manifest;
use qroom_core::perm::Role;
use qroom_core::time::ManualClock;
use qroom_core::vitality::{Band, Vitality};
use qroom_forge::experience::Outcome;
use qroom_forge::forge::ForgeTask;
use qroom_forge::kernel::{
    action_spec, ApprovalPolicy, Kernel, KernelConfig, Receipt, SimClock, ACTIONS,
};
use qroom_forge::ScriptedModel;
use qroom_hal::{sim_board, McuState, SimBridge, Slot, Stimulus};

const CODE: &str = "123456";

fn board() -> BoardProfile {
    sim_board("uno-q", 2048, 16384)
}

fn state_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("qroom-kernel-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

struct Rig {
    dir: PathBuf,
    clock: Arc<ManualClock>,
    k: Kernel,
    owner: u64,
    owner_token: String,
}

fn config(dir: &PathBuf, approval: ApprovalPolicy) -> KernelConfig {
    let mut cfg = KernelConfig::new(dir, board());
    cfg.approval = approval;
    cfg.pairing_code = Some(CODE.into());
    cfg.sync_each = false;
    cfg
}

fn open(dir: &PathBuf, approval: ApprovalPolicy) -> Kernel {
    Kernel::open(
        config(dir, approval),
        Box::new(SimBridge::new(&board())),
        Arc::new(ManualClock::default()),
    )
    .unwrap()
}

fn rig(tag: &str, approval: ApprovalPolicy) -> Rig {
    let dir = state_dir(tag);
    let clock = Arc::new(ManualClock::default());
    let mut k = Kernel::open(
        config(&dir, approval),
        Box::new(SimBridge::new(&board())),
        clock.clone(),
    )
    .unwrap();
    let (p, seq) = k.pair(CODE, Role::Owner, "casey", None).unwrap();
    assert_eq!(seq, 4, "room.open, pairing.rotate (the configured code), mcu.reconcile, then the owner's session.open");
    assert_eq!(
        k.log.get(seq).map(|e| e.kind.as_str()),
        Some("session.open")
    );
    Rig {
        dir,
        clock,
        k,
        owner: p.session.id,
        owner_token: p.token,
    }
}

/// An agent session: everything an unattended loop needs, and no `manage`.
fn agent(k: &mut Kernel, name: &str) -> u64 {
    let want = [
        "read",
        "stage",
        "promote",
        "logs",
        "workspace",
        "model_infer",
    ];
    let (p, _) = k
        .pair(
            &k.pairing_code().unwrap(),
            Role::Agent,
            name,
            Some(want.to_vec()),
        )
        .unwrap();
    p.session.id
}

/// The button-and-LED app, in the manifest's wire shape.
fn manifest(version: &str, watchdog_ms: u32) -> Json {
    Json::parse(&format!(
        r#"{{"app":"blink","version":"{version}","title":"Blink","components":["mcu"],
            "needs":["rtos_sketch","gpio_read","gpio_write"],"flash_kb":4,"ram_mb":0,"storage_mb":1,
            "health":{{"settle_ms":100,"heartbeat_ms":500,"watchdog_ms":{watchdog_ms},
              "tests":[{{"name":"button","steps":[
                {{"set":{{"pin":"D2","level":"high"}}}},{{"expect":{{"pin":"LED","level":"high","within_ms":300}}}},
                {{"set":{{"pin":"D2","level":"low"}}}},{{"wait":{{"ms":50}}}},
                {{"expect":{{"pin":"LED","level":"low","within_ms":300}}}}]}}]}}}}"#
    ))
    .unwrap()
}

/// The button-and-LED sketch: LED follows the button.
fn button_led() -> Json {
    Json::parse(
        r#"{"name":"button-led","tick_ms":20,"inputs":[{"name":"btn","digital":{"pin":"D2"}}],
            "rules":[{"id":"on","when":{"input":"btn","op":"==","value":1},"then":[{"set":{"pin":"LED","level":"high"}}],
                      "else":[{"set":{"pin":"LED","level":"low"}}]}]}"#,
    )
    .unwrap()
}

fn install(k: &mut Kernel, sid: u64, m: &Json, sketch: &Json) -> Receipt {
    let mut args = Json::obj(vec![("manifest", m.clone())]);
    args.set_in_place("sketch", sketch.clone());
    k.call("app.install", args, Some(sid))
}

fn trial(k: &mut Kernel, sid: u64) -> Receipt {
    k.call("app.trial", Json::Null, Some(sid))
}

fn promote(k: &mut Kernel, sid: u64) -> Receipt {
    k.call("app.promote", Json::Null, Some(sid))
}

/// Install, trial and promote in one go; returns the promote receipt.
fn ship(k: &mut Kernel, sid: u64, version: &str, watchdog_ms: u32) -> Receipt {
    let r = install(k, sid, &manifest(version, watchdog_ms), &button_led());
    assert!(r.ok, "{r:?}");
    let r = trial(k, sid);
    assert!(r.ok && r.result.bool("pass") == Some(true), "{r:?}");
    promote(k, sid)
}

fn kind(k: &Kernel, kind: &str) -> Vec<Json> {
    k.log
        .events()
        .filter(|e| e.kind == kind)
        .map(|e| e.data.clone())
        .collect()
}

fn vitality(temp_c: f32) -> Vitality {
    Vitality {
        temp_c,
        load: 0.1,
        mem: 0.2,
        power_w: None,
    }
}

fn task(version: &str) -> ForgeTask {
    ForgeTask {
        app: "blink".into(),
        version: version.into(),
        title: "Blink".into(),
        brief: "The LED follows the button: on while pressed, off otherwise.".into(),
        health: Manifest::from_json(&manifest("0.0.0", 5_000))
            .unwrap()
            .health
            .unwrap(),
        ram_mb: 0,
        storage_mb: 1,
        flash_kb: 4,
        max_attempts: 3,
    }
}

const PLAN: &str = "Plan: read D2 each 20 ms; drive LED high when it reads 1, low otherwise.";
const BUILD: &str = r#"{"needs":["rtos_sketch","gpio_read","gpio_write"],"sketch":{"name":"button-led","tick_ms":20,"inputs":[{"name":"btn","digital":{"pin":"D2"}}],"rules":[{"id":"on","when":{"input":"btn","op":"==","value":1},"then":[{"set":{"pin":"LED","level":"high"}}],"else":[{"set":{"pin":"LED","level":"low"}}]}]}}"#;
const BROKEN_BUILD: &str = r#"{"needs":["rtos_sketch","gpio_read","gpio_write"],"sketch":{"name":"button-led","tick_ms":20,"inputs":[{"name":"btn","digital":{"pin":"D99"}}],"rules":[]}}"#;

#[test]
fn the_page_is_a_view() {
    let mut r = rig("view", ApprovalPolicy::Off);
    let (id1, rx1, s1) = r.k.subscribe();
    let (id2, rx2, s2) = r.k.subscribe();
    assert_ne!(id1, id2);
    let norm = |s: &Json| {
        let mut c = s.clone();
        c.set_in_place("subscribers", Json::i(0));
        c.to_string()
    };
    assert_eq!(norm(&s1), norm(&s2), "two pages see the same room");
    assert_eq!(
        (s1.uint("subscribers"), s2.uint("subscribers")),
        (Some(1), Some(2)),
        "only the audience count differs"
    );
    assert_eq!(r.k.subscribers(), 2);
    let before = r.k.log.len();
    r.k.emit("note", Json::obj(vec![("n", Json::i(7))]))
        .unwrap();
    let e1 = rx1.try_recv().unwrap();
    let e2 = rx2.try_recv().unwrap();
    assert_eq!(e1.to_string(), e2.to_string());
    assert_eq!(e1.uint("seq"), Some((before + 1) as u32));
    assert_eq!(e1.str("kind"), Some("note"));
    // The snapshot's head is the chain head: a page can prove it is current.
    let log = r.k.snapshot().get("log").unwrap().clone();
    assert_eq!(log.uint("events"), Some(r.k.log.len() as u32));
    assert_eq!(
        log.str("head"),
        Some(qroom_core::codec::hex_encode(&r.k.log.head()).as_str())
    );
    assert_eq!(log.bool("verified"), Some(true));
    // A closed page is pruned; a dropped receiver is pruned on the next event.
    r.k.unsubscribe(id1);
    r.k.emit("note", Json::obj(vec![("n", Json::i(8))]))
        .unwrap();
    assert!(
        matches!(rx1.try_recv(), Err(TryRecvError::Disconnected)),
        "the stream ends"
    );
    assert!(rx2.try_recv().is_ok());
    drop(rx2);
    r.k.emit("note", Json::obj(vec![("n", Json::i(9))]))
        .unwrap();
    assert_eq!(r.k.subscribers(), 0);
    assert_eq!(r.k.snapshot().get("subscribers"), Some(&Json::i(0)));
    let h = r.k.health();
    assert_eq!(h.str("room"), Some(r.k.room_id.as_str()));
    assert_eq!(h.get("policy"), None, "health is public and minimal");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn sessions_may_do_only_what_they_were_given() {
    let mut r = rig("perms", ApprovalPolicy::Off);
    let a = agent(&mut r.k, "forge");
    let who = r.k.call("session.whoami", Json::Null, Some(a));
    assert_eq!(
        (who.result.str("name"), who.result.str("role")),
        (Some("forge"), Some("agent"))
    );
    let perms: Vec<&str> = who
        .result
        .list("perms")
        .unwrap()
        .iter()
        .filter_map(|p| p.as_str())
        .collect();
    assert_eq!(
        perms,
        vec![
            "read",
            "stage",
            "promote",
            "logs",
            "workspace",
            "model_infer"
        ],
        "exactly what it asked for"
    );
    // A client may not ask for the agent's powers.
    let (code, _) =
        r.k.pair(
            &r.k.pairing_code().unwrap(),
            Role::Client,
            "phone",
            Some(vec!["read", "operate", "promote"]),
        )
        .unwrap_err();
    assert_eq!(code, "perms_too_wide");
    let (p, _) =
        r.k.pair(
            &r.k.pairing_code().unwrap(),
            Role::Client,
            "phone",
            Some(vec!["read", "operate"]),
        )
        .unwrap();
    let c = p.session.id;
    assert_eq!(
        r.k.call("app.install", Json::Null, Some(c)).code(),
        Some("forbidden")
    );
    let w = r.k.call(
        "hal.write",
        Json::parse(r#"{"pin":"D3","level":"high"}"#).unwrap(),
        Some(c),
    );
    assert!(w.ok, "{w:?}");
    assert_eq!(w.result.str("level"), Some("high"));
    assert_eq!(
        r.k.call(
            "hal.write",
            Json::parse(r#"{"pin":"LED","level":"high"}"#).unwrap(),
            Some(a)
        )
        .code(),
        Some("forbidden"),
        "the agent never touches pins"
    );
    // Shell is off for everyone, owner included; the flag is checked before the gate.
    let shell = Json::parse(r#"{"cmd":"echo hi"}"#).unwrap();
    assert_eq!(
        r.k.call("shell.exec", shell.clone(), Some(r.owner)).code(),
        Some("shell_disabled")
    );
    // Unknown, unpaired, closed.
    let u = r.k.call("app.explode", Json::Null, Some(r.owner));
    assert_eq!((u.code(), u.http_status()), (Some("unknown_action"), 404));
    let n = r.k.call("board.profile", Json::Null, None);
    assert_eq!((n.code(), n.http_status()), (Some("unauthenticated"), 401));
    assert_eq!(
        r.k.call("board.profile", Json::Null, Some(999)).code(),
        Some("unauthenticated")
    );
    let f = r.k.call("app.rollback", Json::Null, Some(a));
    assert_eq!((f.code(), f.http_status()), (Some("forbidden"), 403));
    assert!(r.k.call("session.close", Json::Null, Some(c)).ok);
    assert_eq!(
        r.k.call("board.profile", Json::Null, Some(c)).code(),
        Some("unauthenticated")
    );
    assert_eq!(
        r.k.resolve_token(&r.owner_token),
        Some(r.owner),
        "the owner's token still resolves"
    );
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn over_claims_are_refused_before_anything_reaches_the_mcu() {
    let mut r = rig("fit", ApprovalPolicy::Off);
    let o = r.owner;
    let m = manifest("1.0.0", 5_000);
    // Hardware the board lacks.
    let mut wide = m.clone();
    wide.set_in_place(
        "needs",
        Json::arr(vec![
            Json::s("rtos_sketch"),
            Json::s("gpio_read"),
            Json::s("gpio_write"),
            Json::s("can_fd"),
        ]),
    );
    let e = install(&mut r.k, o, &wide, &button_led());
    assert_eq!(e.code(), Some("does_not_fit"));
    assert!(
        e.err().unwrap().contains("cap_missing"),
        "{}",
        e.err().unwrap()
    );
    // A malformed manifest.
    let mut bad = m.clone();
    bad.set_in_place("app", Json::s("Bad App"));
    assert_eq!(
        install(&mut r.k, o, &bad, &button_led()).code(),
        Some("manifest_invalid")
    );
    // A sketch that does not compile.
    let junk = Json::parse(
        r#"{"name":"x","tick_ms":20,"inputs":[{"name":"b","digital":{"pin":"D99"}}],"rules":[]}"#,
    )
    .unwrap();
    assert_eq!(
        install(&mut r.k, o, &m, &junk).code(),
        Some("sketch_invalid")
    );
    // A sketch that uses PWM the manifest did not declare.
    let pwm = Json::parse(
        r#"{"name":"fan","tick_ms":20,"inputs":[{"name":"t","i2c":{"bus":1,"addr":72,"scale":0.25}}],
            "rules":[{"id":"hot","when":{"input":"t","op":">","value":30},"then":[{"pwm":{"pin":"D9","duty":200}}],"else":[{"pwm":{"pin":"D9","duty":0}}]}]}"#,
    )
    .unwrap();
    let e = install(&mut r.k, o, &m, &pwm);
    assert_eq!(e.code(), Some("needs_missing"));
    assert!(e.err().unwrap().contains("pwm"));
    // Nothing was staged, nothing written, nothing logged as installed.
    assert!(r.k.staged.is_none() && r.k.apps.is_empty());
    assert!(kind(&r.k, "app.install").is_empty());
    assert_eq!(
        r.k.call("app.list", Json::Null, Some(o))
            .result
            .get("staged"),
        Some(&Json::Null)
    );
    assert_eq!(
        r.k.call("mcu.info", Json::Null, Some(o))
            .result
            .uint("owned_pins"),
        Some(0)
    );
    let t = trial(&mut r.k, o);
    assert_eq!((t.code(), t.http_status()), (Some("nothing_staged"), 400));
    assert_eq!(promote(&mut r.k, o).code(), Some("nothing_staged"));
    assert_ne!(r.k.bridge.info().state, McuState::Halted);
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn a_promotion_needs_a_passing_trial_of_that_exact_build() {
    let mut r = rig("promote", ApprovalPolicy::Off);
    let o = r.owner;
    assert_eq!(promote(&mut r.k, o).code(), Some("nothing_staged"));
    let i = install(&mut r.k, o, &manifest("1.0.0", 5_000), &button_led());
    assert!(i.ok, "{i:?}");
    assert_eq!(i.result.str("next"), Some("app.trial"));
    let d1 = i.result.str("digest").unwrap().to_string();
    assert_eq!(r.k.staged.as_ref().unwrap().digest, d1);
    assert_eq!(promote(&mut r.k, o).code(), Some("no_trial"));
    let t = trial(&mut r.k, o);
    assert!(t.ok, "{t:?}");
    let rep = &t.result;
    assert_eq!(
        (
            rep.bool("pass"),
            rep.bool("heartbeat_ok"),
            rep.str("digest")
        ),
        (Some(true), Some(true), Some(d1.as_str()))
    );
    assert_eq!(rep.list("cases").unwrap()[0].str("name"), Some("button"));
    assert_eq!(kind(&r.k, "deploy.trial.begin").len(), 1);
    // A different build is staged: the old trial no longer counts.
    let mut slower = button_led();
    slower.set_in_place("tick_ms", Json::i(25));
    let i = install(&mut r.k, o, &manifest("1.0.1", 5_000), &slower);
    let d2 = i.result.str("digest").unwrap().to_string();
    assert_ne!(d1, d2, "a different sketch is a different build");
    let e = promote(&mut r.k, o);
    assert_eq!(e.code(), Some("trial_stale"));
    assert!(e.err().unwrap().contains(&d2[..12]));
    // The MCU is back to "nothing running" after each trial, so the stage slot takes the next build.
    let t = trial(&mut r.k, o);
    assert!(t.ok && t.result.bool("pass") == Some(true), "{t:?}");
    assert_eq!(r.k.bridge.info().image, None, "and again after the trial");
    let p = promote(&mut r.k, o);
    assert!(p.ok, "{p:?}");
    let active = r.k.active.clone().unwrap();
    assert_eq!(
        (active.version.as_str(), active.digest.as_str(), active.slot),
        ("1.0.1", d2.as_str(), Slot::A)
    );
    assert!(
        r.k.previous.is_none() && r.k.staged.is_none(),
        "the build moved out of stage"
    );
    assert_eq!(r.k.watchdog.as_ref().unwrap().deadline_ms, 5_000);
    let info = r.k.bridge.info();
    assert_eq!(
        (
            info.state,
            info.active,
            info.image
                .as_ref()
                .map(|h| qroom_core::codec::hex_encode(h))
        ),
        (McuState::Running, Some(Slot::A), Some(d2))
    );
    assert_eq!(
        r.k.call("app.list", Json::Null, Some(o))
            .result
            .get("active")
            .unwrap()
            .str("version"),
        Some("1.0.1")
    );
    assert_eq!(promote(&mut r.k, o).code(), Some("nothing_staged"));
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn a_failing_build_is_never_promoted() {
    let mut r = rig("failing", ApprovalPolicy::Off);
    let o = r.owner;
    // The LED never lights, whatever the button does.
    let dead = Json::parse(
        r#"{"name":"dead","tick_ms":20,"inputs":[{"name":"btn","digital":{"pin":"D2"}}],
            "rules":[{"id":"off","when":{"input":"btn","op":"==","value":1},"then":[{"set":{"pin":"LED","level":"low"}}],
                      "else":[{"set":{"pin":"LED","level":"low"}}]}]}"#,
    )
    .unwrap();
    let i = install(&mut r.k, o, &manifest("2.0.0", 5_000), &dead);
    assert!(i.ok, "{i:?}");
    let t = trial(&mut r.k, o);
    assert!(t.ok, "the trial ran; the report is the result");
    assert_eq!(t.result.bool("pass"), Some(false));
    let case = &t.result.list("cases").unwrap()[0];
    assert_eq!(
        (case.bool("ok"), case.str("detail")),
        (
            Some(false),
            Some("LED read low, expected high within 300 ms")
        )
    );
    assert_eq!(
        t.result.bool("heartbeat_ok"),
        Some(true),
        "the sketch ran fine; the behaviour was wrong"
    );
    let p = promote(&mut r.k, o);
    assert_eq!(p.code(), Some("trial_failed"));
    assert!(p
        .err()
        .unwrap()
        .contains("LED read low, expected high within 300 ms"));
    assert!(r.k.active.is_none());
    // A sketch that compiles but faults the MCU when the button is pressed.
    let buggy = Json::parse(
        r#"{"name":"bug","tick_ms":10,"inputs":[{"name":"b","digital":{"pin":"D2"}}],
            "rules":[{"id":"s","when":{"input":"b","op":"<","value":0.5},"then":[{"set":{"pin":"D9","level":"high"}},{"pwm":{"pin":"D9","duty":9}}]}]}"#,
    )
    .unwrap();
    let mut m = manifest("2.1.0", 5_000);
    m.set_in_place(
        "needs",
        Json::arr(vec![
            Json::s("rtos_sketch"),
            Json::s("gpio_read"),
            Json::s("gpio_write"),
            Json::s("pwm"),
        ]),
    );
    let i = install(&mut r.k, o, &m, &buggy);
    assert!(i.ok, "{i:?}");
    let t = trial(&mut r.k, o);
    assert_eq!(t.result.bool("pass"), Some(false));
    let case = &t.result.list("cases").unwrap()[0];
    assert!(
        case.str("detail").unwrap().contains("mcu halted"),
        "{}",
        case.str("detail").unwrap()
    );
    assert!(t
        .result
        .str("fault")
        .unwrap()
        .contains("peripheral mode conflict on D9"));
    assert_eq!(
        promote(&mut r.k, o).code(),
        Some("trial_failed"),
        "compiles fine, crashes on the board: never promoted"
    );
    // The board was put back the way the log says it is: nothing runs, the MCU is alive.
    let info = r.k.bridge.info();
    assert_eq!(
        (info.state, info.image, info.last_fault.is_none()),
        (McuState::Running, None, true),
        "the trial leaves no candidate running"
    );
    r.k.tick();
    assert!(
        kind(&r.k, "deploy.rollback").is_empty(),
        "nothing was active, so nothing to roll back"
    );
    assert_eq!(
        r.k.call("app.rollback", Json::Null, Some(o)).code(),
        Some("nothing_running")
    );
    assert!(r.k.active.is_none() && r.k.previous.is_none());
    assert_eq!(
        r.k.last_trial.as_ref().unwrap().digest,
        r.k.staged.as_ref().unwrap().digest
    );
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn a_bad_promotion_cannot_brick_the_board() {
    let mut r = rig("brick", ApprovalPolicy::Off);
    let o = r.owner;
    let p = ship(&mut r.k, o, "1.0.0", 5_000);
    assert!(p.ok, "{p:?}");
    let v1 = r.k.active.clone().unwrap();
    assert_eq!(v1.slot, Slot::A);
    // v2 passes its trial at room temperature and faults the MCU when it gets hot.
    let hot = Json::parse(
        r#"{"name":"button-led-hot","tick_ms":20,
            "inputs":[{"name":"btn","digital":{"pin":"D2"}},{"name":"t","i2c":{"bus":1,"addr":72,"scale":0.25}}],
            "rules":[{"id":"on","when":{"input":"btn","op":"==","value":1},"then":[{"set":{"pin":"LED","level":"high"}}],"else":[{"set":{"pin":"LED","level":"low"}}]},
                     {"id":"hot","when":{"input":"t","op":">","value":40},"then":[{"set":{"pin":"D9","level":"high"}},{"pwm":{"pin":"D9","duty":9}}]}]}"#,
    )
    .unwrap();
    let mut m = manifest("2.0.0", 5_000);
    m.set_in_place(
        "needs",
        Json::arr(vec![
            Json::s("rtos_sketch"),
            Json::s("gpio_read"),
            Json::s("gpio_write"),
            Json::s("i2c"),
            Json::s("pwm"),
        ]),
    );
    let i = install(&mut r.k, o, &m, &hot);
    assert!(i.ok, "{i:?}");
    let v2 = r.k.staged.clone().unwrap();
    assert_eq!(v2.slot, Slot::Stage);
    let t = trial(&mut r.k, o);
    assert!(t.ok && t.result.bool("pass") == Some(true), "{t:?}");
    let p = promote(&mut r.k, o);
    assert!(p.ok, "{p:?}");
    assert_eq!(
        p.result.get("previous").unwrap().str("version"),
        Some("1.0.0")
    );
    let a = r.k.active.clone().unwrap();
    assert_eq!((a.version.as_str(), a.slot), ("2.0.0", Slot::B));
    assert_eq!(r.k.previous.as_ref().unwrap().slot, Slot::A);
    // The room heats up: the sketch hits its bug and halts the MCU.
    r.k.bridge
        .stimulate(Stimulus::Sensor {
            bus: 1,
            addr: 0x48,
            c: 45.0,
        })
        .unwrap();
    r.k.bridge.advance(20);
    assert_eq!(r.k.bridge.info().state, McuState::Halted);
    let before = r.k.log.len();
    r.clock.advance_ms(1_000);
    r.k.tick();
    let rolls = kind(&r.k, "deploy.rollback");
    assert_eq!(rolls.len(), 1);
    let e = &rolls[0];
    assert_eq!(e.get("from").unwrap().str("version"), Some("2.0.0"));
    assert_eq!(
        r.k.log
            .events()
            .find(|x| x.kind == "deploy.rollback")
            .unwrap()
            .actor,
        "watchdog"
    );
    assert!(e.str("reason").unwrap().contains("watchdog: tick"));
    assert!(e
        .str("reason")
        .unwrap()
        .contains("peripheral mode conflict on D9"));
    assert!(e
        .str("fault")
        .unwrap()
        .contains("peripheral mode conflict on D9"));
    assert_eq!(e.get("to").unwrap().str("version"), Some("1.0.0"));
    assert!(r.k.log.len() > before);
    // Back on v1, in its own slot, booted and watched; v2 is evicted.
    let a = r.k.active.clone().unwrap();
    assert_eq!(
        (a.version.as_str(), a.digest.as_str(), a.slot),
        ("1.0.0", v1.digest.as_str(), Slot::A)
    );
    assert!(
        r.k.previous.is_none(),
        "the bad build is not kept as a fallback"
    );
    let info = r.k.bridge.info();
    assert_eq!(
        (info.state, info.active, info.last_fault.is_none()),
        (McuState::Running, Some(Slot::A), true)
    );
    assert_eq!(
        info.image.map(|h| qroom_core::codec::hex_encode(&h)),
        Some(v1.digest)
    );
    assert_eq!(r.k.watchdog.as_ref().unwrap().deadline_ms, 5_000);
    assert_eq!(r.k.health().str("active"), Some("blink"));
    r.k.tick();
    assert_eq!(
        kind(&r.k, "deploy.rollback").len(),
        1,
        "a second tick changes nothing"
    );
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn a_silent_heartbeat_is_rolled_back_and_a_live_one_is_not() {
    let mut r = rig("heartbeat", ApprovalPolicy::Off);
    let o = r.owner;
    assert!(ship(&mut r.k, o, "1.0.0", 500).ok);
    assert_eq!(r.k.watchdog.as_ref().unwrap().deadline_ms, 500);
    // The sketch ticks (the simulator's clock moves only when advanced): healthy.
    r.k.bridge.advance(100);
    r.clock.advance_ms(400);
    r.k.tick();
    assert!(
        kind(&r.k, "deploy.rollback").is_empty(),
        "a live heartbeat is left alone"
    );
    assert_eq!(r.k.watchdog.as_ref().unwrap().last_advance_ms, r.k.now_ms());
    // The sketch goes silent: rolled back. No fallback, so the app is stopped.
    r.clock.advance_ms(500);
    r.k.tick();
    let rolls = kind(&r.k, "deploy.rollback");
    assert_eq!(rolls.len(), 1);
    assert_eq!(
        rolls[0].str("reason"),
        Some("watchdog: heartbeat silent for 500 ms")
    );
    assert_eq!(rolls[0].get("to"), Some(&Json::Null));
    assert!(r.k.active.is_none() && r.k.watchdog.is_none());
    let info = r.k.bridge.info();
    assert_eq!(
        (info.state, info.image, info.owned_pins),
        (McuState::Running, None, 0),
        "stopped means stopped: no sketch owns a pin"
    );
    assert_eq!(
        r.k.call("app.rollback", Json::Null, Some(o)).code(),
        Some("nothing_running")
    );
    r.k.tick();
    assert_eq!(kind(&r.k, "deploy.rollback").len(), 1);
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn dangerous_calls_wait_for_the_owner() {
    let mut r = rig("approve", ApprovalPolicy::Required);
    let a = agent(&mut r.k, "forge");
    let o = r.owner;
    let decide = |k: &mut Kernel, id: u64, ok: bool, by: u64| {
        k.call(
            "approval.decide",
            Json::obj(vec![
                ("id", Json::i(id as i64)),
                ("approve", Json::Bool(ok)),
            ]),
            Some(by),
        )
    };
    let r1 = trial(&mut r.k, a);
    assert!(!r1.ok && r1.code() == Some("approval_required"), "{r1:?}");
    let id = r1.approval.unwrap();
    assert_eq!(r1.http_status(), 202);
    assert!(r1.result == Json::Null, "nothing ran");
    let list = r.k.call("approval.list", Json::Null, Some(o));
    let approvals = list.result.list("approvals").unwrap();
    assert_eq!(approvals.len(), 1);
    assert_eq!(
        (
            approvals[0].uint("id"),
            approvals[0].str("action"),
            approvals[0].uint("requester")
        ),
        (Some(id as u32), Some("app.trial"), Some(a as u32))
    );
    assert_eq!(approvals[0].get("decided"), Some(&Json::Null));
    assert_eq!(decide(&mut r.k, id + 99, true, o).code(), Some("not_found"));
    // Only the owner has `manage`: the agent cannot approve its own call.
    assert_eq!(decide(&mut r.k, id, true, a).code(), Some("forbidden"));
    // The same action with different arguments is a different call, and waits
    // on its own approval.
    let alt = || Json::obj(vec![("dry", Json::Bool(true))]);
    let r2 = r.k.call("app.trial", alt(), Some(a));
    let id2 = r2.approval.expect("approval_required");
    assert_eq!(r2.code(), Some("approval_required"));
    assert_ne!(id, id2);
    // Approve the trial; the agent retries and gets through the gate.
    let d = decide(&mut r.k, id, true, o);
    assert!(d.ok, "{d:?}");
    assert_eq!(d.result.str("action"), Some("app.trial"));
    let r3 = trial(&mut r.k, a);
    assert_eq!(
        r3.code(),
        Some("nothing_staged"),
        "past the gate: a real answer, not a wait"
    );
    // The grant was for exactly one call: the same call waits again.
    let r4 = trial(&mut r.k, a);
    assert_eq!(r4.code(), Some("approval_required"));
    let id4 = r4.approval.unwrap();
    assert!(id4 > id2);
    // Decline it: the agent hears `approval_denied`, and that is final for
    // that call. The owner's own dangerous call never waits.
    decide(&mut r.k, id2, false, o);
    let r5 = r.k.call("app.trial", alt(), Some(a));
    assert_eq!(
        (r5.code(), r5.http_status()),
        (Some("approval_denied"), 403)
    );
    assert_eq!(
        r.k.call(
            "app.rollback",
            Json::obj(vec![("reason", Json::s("mine"))]),
            Some(o)
        )
        .code(),
        Some("nothing_running")
    );
    // An approval expires: #4 is never decided, the clock passes its ttl.
    let ttl = r.k.cfg.approval_ttl_ms;
    r.clock.advance_ms(ttl + 1);
    r.k.tick();
    let expired = kind(&r.k, "approval.expire");
    assert_eq!(
        (expired.len(), expired[0].uint("id")),
        (1, Some(id4 as u32))
    );
    assert!(
        r.k.call("approval.list", Json::Null, Some(o))
            .result
            .list("approvals")
            .unwrap()
            .is_empty(),
        "decided and expired approvals are swept"
    );
    assert_eq!(decide(&mut r.k, id4, true, o).code(), Some("not_found"));
    // An approval covers exactly one action with exactly these arguments.
    let ra =
        r.k.call("app.trial", Json::obj(vec![("extra", Json::i(1))]), Some(a));
    let ida = ra.approval.unwrap();
    decide(&mut r.k, ida, true, o);
    let rb2 = trial(&mut r.k, a);
    assert_eq!(
        rb2.code(),
        Some("approval_required"),
        "different arguments, different approval"
    );
    assert_ne!(rb2.approval.unwrap(), ida);
    assert_eq!(
        kind(&r.k, "approval.request").len(),
        5,
        "r1, the alt call, r4, the extra-args call, and the retry after its grant was spent"
    );
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn approvals_can_be_off_and_the_shell_needs_its_own_switch() {
    let mut r = rig("off", ApprovalPolicy::Off);
    let a = agent(&mut r.k, "forge");
    // With approvals off, dangerous calls run at once (and answer for real).
    assert_eq!(trial(&mut r.k, a).code(), Some("nothing_staged"));
    assert_eq!(promote(&mut r.k, a).code(), Some("nothing_staged"));
    assert!(kind(&r.k, "approval.request").is_empty());
    // The shell stays off even with approvals off, unless enabled.
    let mut cfg = config(&state_dir("shell"), ApprovalPolicy::Off);
    cfg.shell_enabled = true;
    let dir = cfg.state_dir.clone();
    let mut k = Kernel::open(
        cfg,
        Box::new(SimBridge::new(&board())),
        Arc::new(ManualClock::default()),
    )
    .unwrap();
    let (p, _) = k.pair(CODE, Role::Owner, "casey", None).unwrap();
    let o = p.session.id;
    let e = k.call(
        "shell.exec",
        Json::parse(r#"{"cmd":"echo hello > note.txt; echo done"}"#).unwrap(),
        Some(o),
    );
    assert!(e.ok, "{e:?}");
    assert_eq!(
        (
            e.result.int("status"),
            e.result.str("stdout").unwrap().trim()
        ),
        (Some(0), "done")
    );
    let listing = k.call("fs.list", Json::Null, Some(o));
    let files = listing.result.list("files").unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].as_str(), Some("note.txt"));
    let read =
        |k: &mut Kernel, p: &str| k.call("fs.read", Json::obj(vec![("path", Json::s(p))]), Some(o));
    assert_eq!(
        read(&mut k, "note.txt").result.str("content"),
        Some("hello\n")
    );
    let w = k.call(
        "fs.write",
        Json::obj(vec![
            ("path", Json::s("notes/a.md")),
            ("content", Json::s("# hi")),
        ]),
        Some(o),
    );
    assert_eq!(w.result.int("bytes"), Some(4));
    assert_eq!(
        read(&mut k, "notes/a.md").result.str("content"),
        Some("# hi")
    );
    assert_eq!(read(&mut k, "../../etc/passwd").code(), Some("denied"));
    assert_eq!(read(&mut k, "nope.txt").code(), Some("not_found"));
    assert_eq!(
        k.call(
            "fs.list",
            Json::obj(vec![("prefix", Json::s("notes"))]),
            Some(o)
        )
        .result
        .list("files")
        .unwrap()
        .len(),
        1
    );
    let _ = std::fs::remove_dir_all(&r.dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn state_survives_a_restart() {
    let mut r = rig("restart", ApprovalPolicy::Off);
    let o = r.owner;
    assert!(ship(&mut r.k, o, "1.0.0", 5_000).ok);
    let agent_id = agent(&mut r.k, "forge");
    let (room, owner, token, active) = (
        r.k.room_id.clone(),
        r.owner,
        r.owner_token.clone(),
        r.k.active.clone().unwrap(),
    );
    let len = r.k.log.len();
    drop(r.k);
    // A new daemon on the same directory: same room, same chain, same app, same sessions.
    let mut k = open(&r.dir, ApprovalPolicy::Off);
    assert_eq!(k.room_id, room);
    assert_eq!(
        k.log.get(len as u64).map(|e| e.seq),
        Some(len as u64),
        "the chain continues where it was verified"
    );
    assert!(k.log.recovered.is_none());
    assert_eq!(kind(&k, "room.open").len(), 1);
    let a = k.active.clone().unwrap();
    assert_eq!(
        (a.version.as_str(), a.digest.as_str(), a.slot),
        (active.version.as_str(), active.digest.as_str(), active.slot)
    );
    assert_eq!(k.resolve_token(&token), Some(owner));
    assert_eq!(k.sessions.len(), 2);
    let info = k.bridge.info();
    assert_eq!(
        (info.state, info.active),
        (McuState::Running, Some(Slot::A)),
        "the MCU is reconciled to the log"
    );
    assert_eq!(
        info.image.map(|h| qroom_core::codec::hex_encode(&h)),
        Some(a.digest.clone())
    );
    assert_eq!(k.watchdog.as_ref().unwrap().deadline_ms, 5_000);
    let rec = kind(&k, "mcu.reconcile");
    assert_eq!(rec.len(), 2, "one reconcile per open");
    assert_eq!(
        (
            rec[1].uint("flashed"),
            rec[1].bool("booted"),
            rec[1].str("active")
        ),
        (Some(1), Some(true), Some("blink"))
    );
    assert!(rec[1].list("missing").unwrap().is_empty());
    assert_eq!(
        k.call("session.whoami", Json::Null, Some(agent_id))
            .result
            .str("name"),
        Some("forge")
    );
    assert_eq!(
        k.call("app.list", Json::Null, Some(owner))
            .result
            .get("active")
            .unwrap()
            .str("version"),
        Some("1.0.0")
    );
    // The pairing code on file is the one the log remembers (the owner's pairing rotated it).
    let code = k.pairing_code().unwrap();
    assert_ne!(code, CODE);
    let (p, _) = k.pair(&code, Role::Client, "later", None).unwrap();
    assert_eq!(p.session.id, 3, "ids never repeat");
    assert!(len < k.log.len());
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn a_torn_log_is_repaired_and_reported() {
    let mut r = rig("torn", ApprovalPolicy::Off);
    let o = r.owner;
    assert!(ship(&mut r.k, o, "1.0.0", 5_000).ok);
    let (dir, room, digest) = (
        r.dir.clone(),
        r.k.room_id.clone(),
        r.k.active.clone().unwrap().digest,
    );
    let last = r.k.log.len();
    assert_eq!(
        r.k.log.get(last as u64).map(|e| e.kind.as_str()),
        Some("deploy.promote.commit")
    );
    drop(r.k);
    // A power cut mid-write: the last line is incomplete, so the promotion
    // never committed. The build is still staged and can be promoted again.
    let path = dir.join("events.log");
    let mut bytes = std::fs::read(&path).unwrap();
    let full = bytes.len();
    bytes.truncate(full - 20);
    std::fs::write(&path, &bytes).unwrap();
    let mut k = open(&dir, ApprovalPolicy::Off);
    let rec = k
        .log
        .recovered
        .clone()
        .map(|r| (r.kept, r.dropped, r.reason));
    assert_eq!(
        rec,
        Some((last - 1, 1, "partial trailing line".to_string()))
    );
    let repaired = kind(&k, "log.repaired");
    assert_eq!(
        (
            repaired.len(),
            repaired[0].uint("kept"),
            repaired[0].uint("dropped")
        ),
        (1, Some(last as u32 - 1), Some(1))
    );
    assert_eq!(k.room_id, room);
    assert!(
        k.active.is_none() && k.pending_promotion.is_none(),
        "an intent without its commit never happened"
    );
    assert_eq!(k.staged.as_ref().unwrap().digest, digest);
    assert_eq!(k.bridge.info().state, McuState::Running);
    // The trial of that exact build is still on record: promote works at once.
    let p = promote(&mut k, o);
    assert!(p.ok, "{p:?}");
    assert_eq!(k.active.as_ref().unwrap().digest, digest);
    assert_eq!(
        k.call("log.head", Json::Null, Some(o))
            .result
            .bool("verified"),
        Some(true)
    );
    drop(k);
    // Tampering with a verified line stops replay there; what follows is not trusted.
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[40] = if bytes[40] == b'X' { b'Y' } else { b'X' };
    std::fs::write(&path, &bytes).unwrap();
    let k = open(&dir, ApprovalPolicy::Off);
    let rec = k.log.recovered.clone().unwrap();
    assert_eq!(
        (rec.kept, rec.reason.as_str()),
        (0, "hash mismatch: the line or an earlier one was changed")
    );
    assert_ne!(
        k.room_id, room,
        "nothing of the old chain is trusted, so a new room opens"
    );
    assert!(k.active.is_none() && k.apps.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn vitality_rings_once_per_band_and_hot_rooms_defer_work() {
    let mut r = rig("vitality", ApprovalPolicy::Off);
    let a = agent(&mut r.k, "forge");
    let bands = [
        (40.0, None),
        (70.0, Some(Band::Warm)),
        (74.0, Some(Band::Hot)),
        (73.0, None),
        (80.0, Some(Band::Critical)),
        (73.0, Some(Band::Warm)),
    ];
    let mut expected = Vec::new();
    for (t, b) in bands {
        let got = r.k.vitality_sample(vitality(t)).unwrap();
        assert_eq!(got, b, "at {t} °C");
        if let Some(band) = b {
            expected.push(band.name().0);
        }
        if got.is_some() {
            assert_eq!(
                r.k.call("vitality.read", Json::Null, Some(a))
                    .result
                    .str("band"),
                Some(b.unwrap().name().0)
            );
        }
    }
    let band_events = kind(&r.k, "vitality.band");
    let names: Vec<&str> = band_events.iter().map(|e| e.str("name").unwrap()).collect();
    assert_eq!(
        names, expected,
        "one event per change, none for a sample inside the hysteresis"
    );
    assert_eq!(names, vec!["warm", "hot", "critical", "warm"]);
    assert_eq!(r.k.vitality.changes(), 4);
    assert_eq!(
        r.k.call("vitality.read", Json::Null, Some(a))
            .result
            .int("changes"),
        Some(4)
    );
    assert_eq!(band_events[0].get("temp_c"), Some(&Json::n(70.0)));
    // A hot room defers the forge; a critical one refuses it; cool room resumes.
    let m: Arc<ScriptedModel> = Arc::new(ScriptedModel::new("scripted", Vec::new()));
    assert_eq!(
        r.k.vitality_sample(vitality(74.0)).unwrap(),
        Some(Band::Hot)
    );
    fn read(k: &mut Kernel, a: u64) -> Json {
        k.call("vitality.read", Json::Null, Some(a)).result
    }
    assert_eq!(read(&mut r.k, a).str("directive"), Some("defer"));
    let e = r.k.forge(&task("3.0.0"), Some(m.clone()), a).unwrap_err();
    assert_eq!(e.code(), Some("forge_deferred"));
    r.k.vitality_sample(vitality(85.0)).unwrap();
    assert_eq!(read(&mut r.k, a).str("directive"), Some("refuse"));
    let e = r.k.forge(&task("3.0.0"), Some(m.clone()), a).unwrap_err();
    assert_eq!(e.code(), Some("forge_refused"));
    assert_eq!(m.asks(), 0, "no model call is spent on refused work");
    r.k.vitality_sample(vitality(30.0)).unwrap();
    assert_eq!(read(&mut r.k, a).str("directive"), Some("continue"));
    assert_eq!(r.k.vitality.changes(), 7);
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn a_forge_run_builds_trials_and_promotes() {
    let mut r = rig("forge", ApprovalPolicy::Off);
    let a = agent(&mut r.k, "forge");
    let m = Arc::new(ScriptedModel::new(
        "scripted",
        vec![PLAN.into(), BUILD.into()],
    ));
    let t = r.k.forge(&task("4.0.0"), Some(m.clone()), a).unwrap();
    assert_eq!(
        (t.outcome, t.reason.as_str()),
        (Outcome::Promoted, "promoted")
    );
    assert_eq!(
        (t.attempts, t.compile_errors.len(), t.tests.len()),
        (1, 0, 1)
    );
    assert_eq!(t.tests[0], ("button".to_string(), true));
    assert_eq!(
        t.caps.len(),
        3,
        "every capability the manifest declares, including rtos_sketch"
    );
    assert_eq!(t.model, "scripted");
    assert!(t.digest.is_some());
    assert_eq!(m.asks(), 2, "a plan, then a build");
    assert!(
        m.saw("uno-q") && m.saw("STM32U585") && m.saw("rtos_sketch"),
        "the model reads the machine"
    );
    assert!(m.saw("button") && m.saw("D2"), "and the operator's tests");
    let a2 = r.k.active.clone().unwrap();
    assert_eq!((a2.version.as_str(), a2.slot), ("4.0.0", Slot::A));
    assert_eq!(r.k.forge_runs, 1);
    assert_eq!(r.k.snapshot().get("forge_runs"), Some(&Json::i(1)));
    // The trace is tagged by capability, never by board.
    let traces = kind(&r.k, "forge.trace");
    assert_eq!(traces.len(), 1);
    assert_eq!(
        traces[0].str("tag"),
        Some("gpio_read+gpio_write+rtos_sketch")
    );
    assert_eq!(traces[0].str("outcome"), Some("promoted"));
    assert!(!traces[0].to_string().contains("uno-q"));
    let exp = r.k.experience.as_ref().unwrap();
    assert_eq!(exp.len(), 1);
    assert_eq!(
        exp.tags(),
        vec![("gpio_read+gpio_write+rtos_sketch".to_string(), 1, 0)]
    );
    // The installed manifest carries the operator's tests, never the model's.
    let installs = kind(&r.k, "app.install");
    let installed = installs[0].get("manifest").unwrap();
    let m2 = Manifest::from_json(installed).unwrap();
    assert_eq!(m2.health.as_ref().unwrap().tests[0].name, "button");
    assert_eq!(m2.health.as_ref().unwrap().tests[0].steps.len(), 5);
    // The log tells the whole story in order.
    let kinds: Vec<&str> = r.k.log.events().map(|e| e.kind.as_str()).collect();
    let pos = |k: &str| kinds.iter().position(|x| *x == k).unwrap();
    let order: Vec<usize> = [
        "forge.begin",
        "forge.plan",
        "app.install",
        "forge.generate",
        "deploy.trial.begin",
        "deploy.trial.end",
        "deploy.promote.intent",
        "deploy.promote.commit",
        "forge.trace",
    ]
    .iter()
    .map(|k| pos(k))
    .collect();
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn the_model_is_shown_its_diagnostics_and_the_tests_come_from_the_operator() {
    let mut r = rig("forge-diag", ApprovalPolicy::Off);
    let a = agent(&mut r.k, "forge");
    let m = Arc::new(ScriptedModel::new(
        "scripted",
        vec![PLAN.into(), BROKEN_BUILD.into(), BUILD.into()],
    ));
    let t = r.k.forge(&task("4.1.0"), Some(m.clone()), a).unwrap();
    assert_eq!(t.outcome, Outcome::Promoted);
    assert_eq!(t.attempts, 2);
    assert_eq!(t.compile_errors.len(), 1);
    assert!(
        t.compile_errors[0].contains("D99"),
        "{}",
        t.compile_errors[0]
    );
    assert_eq!(m.asks(), 3);
    let last = m.prompts()[2].1.clone();
    assert!(
        last.contains("Diagnostics from earlier attempts") && last.contains("D99"),
        "the second attempt sees the first one's diagnostics: {last}"
    );
    let gens = kind(&r.k, "forge.generate");
    assert_eq!(
        (gens.len(), gens[0].bool("ok"), gens[1].bool("ok")),
        (2, Some(false), Some(true))
    );
    // A model that cannot build anything leaves a NotBuilt trace, and nothing is staged.
    let m = Arc::new(ScriptedModel::new(
        "scripted",
        vec![
            PLAN.into(),
            BROKEN_BUILD.into(),
            BROKEN_BUILD.into(),
            BROKEN_BUILD.into(),
        ],
    ));
    let t = r.k.forge(&task("4.2.0"), Some(m.clone()), a).unwrap();
    assert_eq!(
        (t.outcome, t.attempts, t.compile_errors.len()),
        (Outcome::NotBuilt, 3, 3)
    );
    assert!(t.digest.is_none());
    assert_eq!(r.k.forge_runs, 2);
    let exp = r.k.experience.as_ref().unwrap();
    assert_eq!(
        (
            exp.len(),
            exp.to_json().get("outcomes").unwrap().uint("not_built")
        ),
        (2, Some(1)),
        "a failure is remembered"
    );
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn a_forge_needs_approval_off_and_the_right_permissions() {
    let mut r = rig("forge-gate", ApprovalPolicy::Required);
    let a = agent(&mut r.k, "forge");
    let m = Arc::new(ScriptedModel::new(
        "scripted",
        vec![PLAN.into(), BUILD.into()],
    ));
    let e = r.k.forge(&task("5.0.0"), Some(m.clone()), a).unwrap_err();
    assert_eq!(e.code(), Some("forge_needs_approval_off"));
    assert_eq!(m.asks(), 0);
    // Without promote, the forge is forbidden even with approvals off.
    let dir = state_dir("forge-perm");
    let mut k = open(&dir, ApprovalPolicy::Off);
    let (p, _) = k.pair(CODE, Role::Client, "phone", None).unwrap();
    let e = k
        .forge(&task("5.0.0"), Some(m.clone()), p.session.id)
        .unwrap_err();
    assert_eq!(e.code(), Some("forbidden"));
    let e = k.forge(&task("5.0.0"), Some(m.clone()), 999).unwrap_err();
    assert_eq!(e.code(), Some("unauthenticated"));
    // An owner may forge: owners have every permission.
    let (owner, _) = k
        .pair(&k.pairing_code().unwrap(), Role::Owner, "casey", None)
        .unwrap();
    // A kernel with a model of its own: model.infer works and the forge can use it.
    k.set_model(Some(m.clone()));
    let inf = k.call(
        "model.infer",
        Json::parse(r#"{"system":"be brief","user":"say hi"}"#).unwrap(),
        Some(owner.session.id),
    );
    assert!(inf.ok, "{inf:?}");
    assert_eq!(inf.result.str("model"), Some("scripted"));
    assert_eq!(
        inf.result.str("text"),
        Some(PLAN),
        "the kernel's model answered"
    );
    let e = k.forge(&task("5.2.0"), None, 999).unwrap_err();
    assert_eq!(e.code(), Some("unauthenticated"));
    let e = k.forge(&task("5.2.0"), None, p.session.id).unwrap_err();
    assert_eq!(e.code(), Some("forbidden"));
    let empty = state_dir("forge-nomodel");
    let mut k2 = open(&empty, ApprovalPolicy::Off);
    let (o2, _) = k2.pair(CODE, Role::Owner, "casey", None).unwrap();
    let e = k2.forge(&task("5.2.0"), None, o2.session.id).unwrap_err();
    assert_eq!(e.code(), Some("no_model"));
    let inf = k2.call(
        "model.infer",
        Json::parse(r#"{"system":"s","user":"u"}"#).unwrap(),
        Some(o2.session.id),
    );
    assert_eq!(inf.code(), Some("no_model"));
    let _ = std::fs::remove_dir_all(&empty);
    let fresh: Arc<ScriptedModel> = Arc::new(ScriptedModel::new(
        "scripted",
        vec![PLAN.into(), BUILD.into()],
    ));
    let t = k
        .forge(&task("5.1.0"), Some(fresh.clone()), owner.session.id)
        .unwrap();
    assert_eq!(t.outcome, Outcome::Promoted);
    assert_eq!(fresh.asks(), 2);
    let _ = std::fs::remove_dir_all(&r.dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pairing_rotates_locks_and_never_logs_the_code() {
    let mut r = rig("pairing", ApprovalPolicy::Off);
    let o = r.owner;
    let code = r.k.pairing_code().unwrap();
    assert_ne!(code, CODE, "the code rotates with every pairing");
    assert_eq!(code.len(), 6);
    assert!(code.bytes().all(|b| b.is_ascii_digit()));
    let (p, seq) = r.k.pair(&code, Role::Client, "phone", None).unwrap();
    assert_eq!(
        r.k.log.get(seq).map(|e| e.kind.as_str()),
        Some("session.open")
    );
    assert_ne!(r.k.pairing_code().unwrap(), code, "and again");
    // The log holds hashes, never the code; the file is 0600.
    let text = std::fs::read_to_string(r.dir.join("events.log")).unwrap();
    assert!(
        text.contains(&qroom_core::codec::hex_encode(&qroom_core::codec::sha256(
            CODE.as_bytes()
        )))
    );
    assert!(
        !text.contains(CODE) && !text.contains(code.as_str()) && !text.contains(&p.token),
        "neither codes nor tokens are logged"
    );
    assert_eq!(p.token.len(), 43, "32 random bytes, base64url, no padding");
    let meta = std::fs::metadata(r.dir.join("pairing.code")).unwrap();
    #[cfg(unix)]
    assert_eq!(
        {
            use std::os::unix::fs::PermissionsExt;
            meta.permissions().mode() & 0o777
        },
        0o600
    );
    // Wrong codes lock pairing for ten seconds after five failures.
    for i in 1..=5 {
        let e = r.k.pair("000000", Role::Client, "x", None).unwrap_err();
        assert_eq!(e.0, "bad_code", "failure {i}");
    }
    let e =
        r.k.pair(&r.k.pairing_code().unwrap(), Role::Client, "x", None)
            .unwrap_err();
    assert_eq!(e.0, "locked");
    let good = r.k.pairing_code().unwrap();
    r.clock.advance_ms(10_001);
    let p2 = r.k.pair(&good, Role::Client, "phone2", None).unwrap();
    assert_ne!(p2.0.token, p.token);
    let failed = kind(&r.k, "pairing.failed");
    assert_eq!(
        failed.len(),
        6,
        "five wrong codes, then the right one while locked"
    );
    assert_eq!(
        (
            failed[0].get("why").unwrap().str("code"),
            failed[4].get("why").unwrap().str("code"),
            failed[3].uint("failures")
        ),
        (Some("bad_code"), Some("bad_code"), Some(4))
    );
    assert_eq!(
        (failed[4].uint("failures"), failed[4].uint("lock_until_ms")),
        (Some(0), Some(10_000)),
        "the fifth failure locks pairing for ten seconds"
    );
    assert_eq!(
        (
            failed[5].get("why").unwrap().str("code"),
            failed[5].get("why").unwrap().uint("lock_until_ms")
        ),
        (Some("locked"), Some(10_000))
    );
    // Bad names and the ceiling are refused.
    fn next_code(k: &mut Kernel) -> String {
        k.pairing_code().unwrap()
    }
    let c = next_code(&mut r.k);
    assert_eq!(
        r.k.pair(&c, Role::Client, "bad\tname", None).unwrap_err().0,
        "bad_name",
        "control characters are refused"
    );
    assert_eq!(
        r.k.pair(&c, Role::Client, &"x".repeat(33), None)
            .unwrap_err()
            .0,
        "bad_name",
        "and so are names over 32 characters"
    );
    let c = next_code(&mut r.k);
    assert_eq!(
        r.k.pair(&c, Role::Client, "phone3", Some(vec!["manage"]))
            .unwrap_err()
            .0,
        "perms_too_wide"
    );
    let c = next_code(&mut r.k);
    assert_eq!(
        r.k.pair(&c, Role::Agent, "forge", Some(vec!["manage"]))
            .unwrap_err()
            .0,
        "perms_too_wide"
    );
    // A second owner is allowed: the role is what was asked, the ceiling is what it allows.
    let c = next_code(&mut r.k);
    let (p3, _) = r.k.pair(&c, Role::Owner, "second", None).unwrap();
    assert_eq!(p3.session.role, Role::Owner);
    assert_ne!(p3.session.id, o);
    assert_eq!(r.k.sessions.len(), 4);
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn the_kernel_thread_serves_calls_and_stops_cleanly() {
    let dir = state_dir("thread");
    let cfg = config(&dir, ApprovalPolicy::Off);
    let h = qroom_forge::kernel::spawn(cfg, Box::new(SimBridge::new(&board()))).unwrap();
    assert_eq!(h.room_id.len(), 12);
    assert_eq!(h.state_dir, dir);
    let (p, _) = h.pair(CODE, Role::Owner, "casey", None).unwrap();
    let sid = h.resolve(&p.token).unwrap();
    let r = h.call("board.profile", Json::Null, Some(sid));
    assert!(r.ok, "{r:?}");
    assert_eq!(r.result.str("model"), Some("uno-q"));
    let (sub, rx, snap) = h.subscribe().unwrap();
    assert!(
        snap.get("log").unwrap().uint("events") >= Some(7),
        "{}",
        snap.get("log").unwrap()
    );
    assert!(
        rx.try_recv().is_err(),
        "the snapshot is taken with the subscription; nothing before it"
    );
    h.call("vitality.read", Json::Null, Some(sid));
    // Only observation frames may arrive here: the sim tape is an additive
    // stream on the same subscription. Room events move only when the log
    // moves, and vitality.read moves neither.
    let mut room_events = 0;
    let started = std::time::Instant::now();
    while let Ok(f) = rx.recv_timeout(std::time::Duration::from_millis(300)) {
        if f.bool("observation") != Some(true) {
            room_events += 1;
        }
        if started.elapsed().as_millis() > 600 {
            break;
        }
    }
    assert_eq!(room_events, 0, "vitality.read appends nothing to the room");
    assert_eq!(
        h.snapshot().unwrap().get("room"),
        Some(&Json::s(h.room_id.clone()))
    );
    assert_eq!(h.health().unwrap().bool("ok"), Some(true));
    assert_eq!(h.pairing_code().unwrap().len(), 6);
    h.unsubscribe(sub);
    assert!(
        matches!(
            rx.recv_timeout(std::time::Duration::from_millis(300)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        ),
        "unsubscribed streams end"
    );
    h.vitality(vitality(75.0));
    assert!(h.shutdown());
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(
        h.call("board.profile", Json::Null, Some(sid)).code(),
        Some("kernel_gone")
    );
    // It stopped where the log says.
    let k = open(&dir, ApprovalPolicy::Off);
    let stops = kind(&k, "kernel.stop");
    assert_eq!((stops.len(), stops[0].str("reason")), (1, Some("shutdown")));
    let starts = kind(&k, "kernel.start");
    assert_eq!((starts.len(), starts[0].str("approval")), (1, Some("off")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn actions_are_listed_with_their_terms() {
    assert_eq!(ACTIONS.len(), 24);
    assert_eq!(
        ACTIONS
            .iter()
            .map(|a| a.name)
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        24,
        "names are unique"
    );
    for a in ACTIONS {
        assert!(!a.doc.is_empty(), "{}", a.name);
        let spec = action_spec(a.name).unwrap();
        assert_eq!((spec.perm, spec.dangerous), (a.perm, a.dangerous));
    }
    let dangerous: Vec<&str> = ACTIONS
        .iter()
        .filter(|a| a.dangerous)
        .map(|a| a.name)
        .collect();
    assert_eq!(
        dangerous,
        vec!["app.trial", "app.promote", "app.rollback", "shell.exec"]
    );
    assert!(action_spec("app.explode").is_none());
    let r = rig("actions", ApprovalPolicy::Off);
    let snap = r.k.snapshot();
    let actions = snap.list("actions").unwrap();
    assert_eq!(actions.len(), 24);
    assert_eq!(
        (
            actions[0].str("name"),
            actions[18].str("name"),
            actions[18].bool("dangerous"),
            actions[18].str("perm")
        ),
        (
            Some("board.profile"),
            Some("shell.exec"),
            Some(true),
            Some("shell_exec")
        )
    );
    assert_eq!(
        (actions[20].str("name"), actions[20].str("perm")),
        (Some("approval.decide"), Some("manage"))
    );
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn receipts_map_to_http_and_wire() {
    let mut r = rig("receipt", ApprovalPolicy::Off);
    let o = r.owner;
    let d99 = Json::obj(vec![("pin", Json::s("D99"))]);
    let cases: Vec<(Receipt, u16)> = vec![
        (r.k.call("board.profile", Json::Null, Some(o)), 200),
        (r.k.call("nope", Json::Null, Some(o)), 404),
        (r.k.call("board.profile", Json::Null, None), 401),
        (r.k.call("app.install", Json::Null, None), 401),
        (r.k.call("hal.read", Json::Null, Some(o)), 400),
        (r.k.call("hal.read", d99.clone(), Some(o)), 500),
    ];
    for (rec, status) in cases {
        assert_eq!(rec.http_status(), status, "{rec:?}");
        let j = rec.to_json();
        assert_eq!(j.bool("ok"), Some(rec.ok));
        assert_eq!(j.uint("seq"), Some(rec.seq as u32));
        assert_eq!(j.uint("approval_required"), None);
        if rec.ok {
            assert_eq!(j.get("error"), Some(&Json::Null));
            assert_eq!(j.get("result"), Some(&rec.result));
        } else {
            assert_eq!(j.get("error").unwrap().str("code"), rec.code());
            assert_eq!(j.get("error").unwrap().str("message"), rec.err().as_deref());
        }
    }
    let hal = r.k.call("hal.read", d99, Some(o));
    assert_eq!((hal.code(), hal.http_status()), (Some("hal"), 500));
    let who = r.k.call("session.whoami", Json::Null, Some(o));
    assert_eq!(
        (who.seq, who.result.str("name"), who.result.str("role")),
        (r.k.log.len() as u64, Some("casey"), Some("owner"))
    );
    assert_eq!(
        who.result.list("perms").unwrap().len(),
        11,
        "the owner holds every permission"
    );
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// Witnessed red on a live `qroomd serve` (Thor, 2026-12-31): the kernel
/// thread ticks the watchdog against `bridge.info().tick`, but the
/// simulator only advances its heartbeat when something calls
/// `Bridge::advance`, and nothing does while the room is idle. About
/// `watchdog_ms` after a promotion the watchdog rolls the freshly promoted
/// app back with `heartbeat silent` even though nothing faulted. Every
/// existing watchdog test drives a `ManualClock` and calls `tick()` by hand,
/// so the `spawn()` + `SystemClock` path that `serve` actually runs has no
/// coverage of the idle loop. This test pins the behaviour serve must have
/// — a promoted app that never faults stays active — and fails until the
/// simulation time source is decided (production checklist).
#[test]
fn a_promoted_app_stays_active_while_the_room_is_idle() {
    let dir = state_dir("idle-heartbeat");
    let mut cfg = config(&dir, ApprovalPolicy::Off);
    cfg.pairing_code = Some(CODE.into());
    let h = qroom_forge::kernel::spawn(cfg, Box::new(SimBridge::new(&board()))).unwrap();
    let (p, _) = h.pair(CODE, Role::Owner, "casey", None).unwrap();
    let o = p.session.id;
    let mut args = Json::obj(vec![("manifest", manifest("9.9.9", 2_000))]);
    args.set_in_place("sketch", button_led());
    let r = h.call("app.install", args, Some(o));
    assert!(r.ok, "install: {r:?}");
    let r = h.call("app.trial", Json::Null, Some(o));
    assert!(r.ok && r.result.bool("pass") == Some(true), "trial: {r:?}");
    let r = h.call("app.promote", Json::Null, Some(o));
    assert!(r.ok, "promote: {r:?}");
    // Idle: no HIL, no fault, no new calls. Well past watchdog_ms (2 s), the
    // kernel thread has ticked on the real clock ~16 times.
    std::thread::sleep(std::time::Duration::from_millis(5_000));
    let apps = h
        .snapshot()
        .unwrap()
        .get("apps")
        .cloned()
        .unwrap_or(Json::Null);
    let active = apps
        .get("active")
        .and_then(|a| a.str("app"))
        .unwrap_or("nothing")
        .to_string();
    let _ = h.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        active, "blink",
        "the promoted app must survive an idle room: a simulated heartbeat that never advances is not a fault"
    );
}

/// The frozen-clock complement of the idle test: with `SimClock::Frozen` —
/// the 0.1 artifact, kept honest behind `--sim-clock frozen` — the same
/// spawned room starves the watchdog and rolls a healthy app back. Together
/// the two tests prove the spawned-clock watchdog discriminates on the
/// heartbeat, not on the wall: live ticks survive past `watchdog_ms`, frozen
/// silence does not, and the rollback names the reason.
#[test]
fn a_frozen_sim_clock_still_starves_the_watchdog_on_the_spawned_clock() {
    let dir = state_dir("idle-heartbeat-frozen");
    let mut cfg = config(&dir, ApprovalPolicy::Off);
    cfg.pairing_code = Some(CODE.into());
    cfg.sim_clock = SimClock::Frozen;
    let h = qroom_forge::kernel::spawn(cfg, Box::new(SimBridge::new(&board()))).unwrap();
    let (p, _) = h.pair(CODE, Role::Owner, "casey", None).unwrap();
    let o = p.session.id;
    let mut args = Json::obj(vec![("manifest", manifest("9.9.9", 1_500))]);
    args.set_in_place("sketch", button_led());
    assert!(h.call("app.install", args, Some(o)).ok);
    let r = h.call("app.trial", Json::Null, Some(o));
    assert!(r.ok && r.result.bool("pass") == Some(true), "trial: {r:?}");
    assert!(h.call("app.promote", Json::Null, Some(o)).ok, "promote");
    std::thread::sleep(std::time::Duration::from_millis(4_000));
    let apps = h
        .snapshot()
        .unwrap()
        .get("apps")
        .cloned()
        .unwrap_or(Json::Null);
    let active = apps
        .get("active")
        .and_then(|a| a.str("app"))
        .unwrap_or("nothing")
        .to_string();
    let log = h.call("log.read", Json::obj(vec![("since", Json::i(0))]), Some(o));
    let _ = h.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        active, "nothing",
        "a frozen simulated clock must starve the watchdog: the rollback is the point of this leg"
    );
    let events = log.result.list("events").unwrap_or(&[]);
    let rb = events
        .iter()
        .find(|e| e.str("kind") == Some("deploy.rollback"))
        .expect("the frozen clock must produce a deploy.rollback");
    assert_eq!(rb.str("actor"), Some("watchdog"));
    assert!(
        rb.get("data")
            .and_then(|d| d.str("reason"))
            .unwrap_or("")
            .contains("heartbeat silent"),
        "the rollback must name heartbeat silence: {rb:?}"
    );
}

/// The kill condition QB9 wrote for the sim clock: "clock advances without
/// updating `mcu.tick`". A promoted blink on the live sim clock must grow
/// its heartbeat while the room is idle — no trial, no HIL step — and the
/// MCU must still report `running` with the app active.
#[test]
fn the_live_sim_clock_grows_the_heartbeat_while_the_room_is_idle() {
    let dir = state_dir("idle-heartbeat-ticks");
    let mut cfg = config(&dir, ApprovalPolicy::Off);
    cfg.pairing_code = Some(CODE.into());
    let h = qroom_forge::kernel::spawn(cfg, Box::new(SimBridge::new(&board()))).unwrap();
    let (p, _) = h.pair(CODE, Role::Owner, "casey", None).unwrap();
    let o = p.session.id;
    let mut args = Json::obj(vec![("manifest", manifest("9.9.9", 5_000))]);
    args.set_in_place("sketch", button_led());
    assert!(h.call("app.install", args, Some(o)).ok);
    let tr = h.call("app.trial", Json::Null, Some(o));
    assert!(
        tr.ok && tr.result.bool("pass") == Some(true),
        "trial: {tr:?}"
    );
    assert!(h.call("app.promote", Json::Null, Some(o)).ok);
    let before = h
        .snapshot()
        .unwrap()
        .get("mcu")
        .and_then(|m| m.uint("tick"))
        .unwrap_or(0);
    std::thread::sleep(std::time::Duration::from_millis(1_200));
    let snap = h.snapshot().unwrap();
    let after = snap.get("mcu").and_then(|m| m.uint("tick")).unwrap_or(0);
    let state = snap
        .get("mcu")
        .and_then(|m| m.str("state"))
        .unwrap_or("?")
        .to_string();
    let active = snap
        .get("apps")
        .and_then(|a| a.get("active"))
        .and_then(|a| a.str("app"))
        .unwrap_or("nothing")
        .to_string();
    let _ = h.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(state, "running", "the simulated MCU must stay running");
    assert_eq!(
        active, "blink",
        "a ticking heartbeat must not be rolled back"
    );
    assert!(
        after > before,
        "the idle sim clock must move mcu.tick: before {before}, after {after}"
    );
}

// ---------------------------------------------------------------------------
// P1: the log adversarial battery at kernel level + per-event hashes on the
// wire. The core battery (qroom-core/tests/log_battery.rs) attacks bytes
// directly; these pin what the room must do with the same attacks: keep the
// room when `room.open` survives, refuse to trust anything past the break,
// continue cleanly — and never let a client guess whether it is current.
// ---------------------------------------------------------------------------

#[test]
fn a_mid_log_tamper_keeps_the_room_and_drops_only_what_follows() {
    let mut r = rig("mid-tamper", ApprovalPolicy::Off);
    let o = r.owner;
    assert!(ship(&mut r.k, o, "1.0.0", 5_000).ok);
    let install_seq =
        r.k.log
            .events()
            .find(|e| e.kind == "app.install")
            .unwrap()
            .seq;
    let (dir, room) = (r.dir.clone(), r.k.room_id.clone());
    drop(r.k);
    let path = dir.join("events.log");
    let mut lines: Vec<String> = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    // Edit history mid-chain: the install becomes a self-grant-shaped kind.
    lines[install_seq as usize - 1] =
        lines[install_seq as usize - 1].replace("app.install", "app.SELFGRANT");
    let mut text = lines.join("\n");
    text.push('\n');
    std::fs::write(&path, text).unwrap();
    let mut k = open(&dir, ApprovalPolicy::Off);
    let rec = k.log.recovered.clone().unwrap();
    assert_eq!(rec.kept, install_seq as usize - 1);
    assert!(rec.reason.contains("hash mismatch"), "{:?}", rec.reason);
    assert_eq!(
        k.room_id, room,
        "room.open sits in the kept prefix, so this stays the same room"
    );
    assert!(
        k.apps.is_empty() && k.active.is_none(),
        "an install that is not trusted never happened"
    );
    let repaired = kind(&k, "log.repaired");
    assert_eq!(repaired.len(), 1, "the cut is reported once");
    assert_eq!(repaired[0].uint("kept"), Some(rec.kept as u32));
    assert_eq!(
        k.call("log.head", Json::Null, Some(o))
            .result
            .bool("verified"),
        Some(true),
        "the repaired chain verifies"
    );
    // The room lives on: a clean arc chains off the cut.
    assert!(ship(&mut k, o, "2.0.0", 5_000).ok);
    let n = k.log.len();
    assert_eq!(k.log.get(n as u64).unwrap().kind, "deploy.promote.commit");
    assert!(k.log.verify());
    drop(k);
    let again = open(&dir, ApprovalPolicy::Off);
    assert_eq!(again.room_id, room, "restart after repair keeps the room");
    assert!(again.log.verify());
    assert_eq!(
        again.active.as_ref().map(|a| a.app.as_str()),
        Some("blink"),
        "the app promoted after the repair survives the next restart"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_stale_suffix_replay_is_cut_when_the_kernel_opens() {
    let mut r = rig("stale-replay", ApprovalPolicy::Off);
    let o = r.owner;
    assert!(ship(&mut r.k, o, "1.0.0", 5_000).ok);
    let (dir, room) = (r.dir.clone(), r.k.room_id.clone());
    let last_seq = r.k.log.len();
    let path = dir.join("events.log");
    let stale = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .nth(4)
        .unwrap()
        .to_string(); // seq 5: the app.install line
    drop(r.k);
    // Attack: re-emerge an old valid record after the head, unchanged — the
    // bytes are authentic, the position is not. It must not re-open a second
    // install, and it must not poison the head.
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{text}{stale}\n")).unwrap();
    let mut k = open(&dir, ApprovalPolicy::Off);
    let rec = k.log.recovered.clone().unwrap();
    assert_eq!(rec.kept, last_seq, "the appended stale line is not trusted");
    assert!(rec.reason.contains("hash mismatch"), "{:?}", rec.reason);
    assert_eq!(
        k.room_id, room,
        "the prefix is intact, so the room is the room"
    );
    assert_eq!(
        k.active.as_ref().map(|a| a.app.as_str()),
        Some("blink"),
        "state folds from the trusted prefix only"
    );
    let repaired = kind(&k, "log.repaired");
    assert_eq!(repaired[0].uint("kept"), Some(last_seq as u32));
    // A replayed install must not double-count: exactly one app.install lives
    // in the log the kernel trusts.
    assert_eq!(kind(&k, "app.install").len(), 1);
    assert!(ship_reset(&mut k, o, "3.0.0").ok, "the room continues");
    assert!(k.log.verify());
    let _ = std::fs::remove_dir_all(&dir);
}

/// install + trial only (no promote): the fresh arc after a repair, keeping
/// the stale-replay test focused on the cut itself.
fn ship_reset(k: &mut Kernel, sid: u64, version: &str) -> Receipt {
    let r = install(k, sid, &manifest(version, 5_000), &button_led());
    assert!(r.ok, "{r:?}");
    let r = trial(k, sid);
    assert!(r.ok && r.result.bool("pass") == Some(true), "{r:?}");
    r
}

#[test]
fn wire_events_carry_their_chain_hash_and_seq() {
    let mut r = rig("wire-hash", ApprovalPolicy::Off);
    let o = r.owner;
    let (sub, rx, _snap) = r.k.subscribe();
    let before = r.k.log.head();
    r.k.emit("note", Json::obj(vec![("n", Json::i(1))]))
        .unwrap();
    let ev = rx.try_recv().expect("the subscriber event arrived");
    // The number on the wire equals the number in the file, recomputed here
    // independently of EventLog: hash_line(prev, body).
    let text = std::fs::read_to_string(r.dir.join("events.log")).unwrap();
    let line = text.lines().last().unwrap();
    let (body, hex) = line.rsplit_once(' ').unwrap();
    assert_eq!(ev.str("hash"), Some(hex), "the wire hash is the file hash");
    assert_eq!(
        ev.uint("seq"),
        Some(r.k.log.len() as u32),
        "seq rides along"
    );
    let recomputed =
        qroom_core::codec::hex_encode(&qroom_core::log::hash_line(&before, body.as_bytes()));
    assert_eq!(hex, recomputed, "and the chain step is right");
    // log.read ships the same shape for every historical line.
    let rec =
        r.k.call("log.read", Json::obj(vec![("since", Json::i(0))]), Some(o));
    let events = rec.result.list("events").unwrap();
    let all: Vec<&str> = text
        .lines()
        .map(|l| l.rsplit_once(' ').unwrap().1)
        .collect();
    assert_eq!(events.len(), all.len());
    for (i, e) in events.iter().enumerate() {
        assert_eq!(
            e.str("hash"),
            Some(all[i]),
            "event {} carries its line hash",
            i + 1
        );
        assert_eq!(e.uint("seq"), Some((i + 1) as u32));
    }
    // A body is unchanged: wire fields = body fields + hash (old clients
    // ignore the new key; nothing moved or vanished).
    assert_eq!(
        (ev.str("kind"), ev.str("actor")),
        (Some("note"), Some("system"))
    );
    r.k.unsubscribe(sub);
    let _ = std::fs::remove_dir_all(&r.dir);
}
