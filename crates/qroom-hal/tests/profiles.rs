//! The zoo profiles as data: the five launch pieces parse, validate, and
//! their digests are pinned (a profile change that alters caps or the danger
//! list is a contract change). Every refusal names what it refused.

use qroom_core::codec::{hex_encode, sha256};
use qroom_core::json::Json;
use qroom_hal::bridge::HalError;
use qroom_hal::{builtin_names, Bridge, SimProfile, PROFILE_SCHEMA};

fn profile_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../profiles")
}

#[test]
fn the_five_launch_pieces_parse_and_validate() {
    assert_eq!(
        builtin_names(),
        &[
            "uno-q",
            "arm-6dof",
            "rover-2wd",
            "forge-line",
            "gantry-estop"
        ]
    );
    for name in builtin_names() {
        let p = SimProfile::builtin(name).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(p.id, *name);
        assert_eq!(p.schema, PROFILE_SCHEMA);
        assert!(p.sim.starts_with("SIMULATION"), "{name}");
        assert!(!p.pipeline.is_empty());
        p.validate().unwrap_or_else(|e| panic!("{name}: {e}"));
        // round-trips
        let back = SimProfile::from_json(&p.to_json()).unwrap();
        assert_eq!(back, p, "{name}");
    }
    let e = SimProfile::builtin("quadruped").unwrap_err();
    assert!(e.contains("quadruped") && e.contains("arm-6dof"), "{e}");
}

#[test]
fn profile_digests_are_pinned_contracts() {
    // sha256 of the committed file bytes. Change caps, pins, or the danger
    // list and this test says so before CI does.
    let pinned: [(&str, &str); 5] = [
        (
            "uno-q",
            "3af31d1d288fc22e23db1a772ea0d5b3725de1b4f3958ffd793778480f048b37",
        ),
        (
            "arm-6dof",
            "8174ef703867cc17136bc592d0d0cf0d53504a59d05b5e6d7dc8fbf9915e9f38",
        ),
        (
            "rover-2wd",
            "661bdc8cfd0049ecd20fa24897b40a14c2f748612f764fb884f121a6d7a22ed1",
        ),
        (
            "forge-line",
            "a50e10e58b97605fbed988c8534b11570c8a3dcbba91fef3ed6412201ff5357e",
        ),
        (
            "gantry-estop",
            "403e7264e85f46fb4132f3cb0a9bd737a81b9e74f87378ca8d5436a142f9df26",
        ),
    ];
    for (name, want) in pinned {
        let bytes = std::fs::read(profile_dir().join(format!("{name}.json"))).unwrap();
        assert_eq!(hex_encode(&sha256(&bytes)), want, "{name} digest moved");
    }
}

#[test]
fn uno_q_profile_is_the_stock_board_plus_the_quiet_sensor() {
    let p = SimProfile::builtin("uno-q").unwrap();
    let b = &p.board;
    assert_eq!(b.model, "uno-q");
    assert_eq!(b.source.name(), "sim");
    let mcu = b.mcu.as_ref().unwrap();
    assert_eq!(mcu.pins.len(), 21, "the classic UNO header + LED");
    let m = qroom_hal::sim_board("uno-q", 2048, 16384);
    assert_eq!(b.caps, m.caps);
    assert_eq!(b.unverified, m.unverified);
    // The profile's bridge: the declared sensor answers; the quiet one is
    // absent by data, and a sketch reading it holds its last value. That is
    // the missing-heartbeat shape, not a test hook.
    let mut b = p.bridge();
    b.idle().unwrap();
    assert_eq!(
        b.sensor(1, 72),
        Ok(84.0),
        "TC74 at 0x48 reads 21 C at 0.25 C steps"
    );
    assert_eq!(
        b.sensor(1, 73),
        Err(HalError::NoDevice { bus: 1, addr: 73 })
    );
    assert_eq!(b.mcu().pins.len(), 21);
}

#[test]
fn every_bridge_refuses_unknown_pins_naming_the_pin() {
    // The L1 gate: a call naming a pin the profile does not have is refused
    // with the pin named. All five pieces.
    for name in builtin_names() {
        let p = SimProfile::builtin(name).unwrap();
        let mut b = p.bridge();
        let e = b.write("Z99", qroom_hal::Level::High).unwrap_err();
        assert_eq!(e, HalError::NoSuchPin("Z99".into()), "{name}");
        let e = b.read("J7").unwrap_err();
        assert!(e.to_string().contains("J7"), "{name}");
    }
}

#[test]
fn arm_and_gantry_boards_carry_their_danger_shapes() {
    let arm = SimProfile::builtin("arm-6dof").unwrap();
    assert_eq!(
        arm.pipeline,
        vec!["home", "approach", "grip", "lift", "move", "place", "release"]
    );
    assert!(arm.gates_pin("J0") && arm.gates_pin("GRIP") && !arm.gates_pin("LED"));
    assert_eq!(arm.range_of("J1"), Some((20, 235)));
    assert_eq!(arm.range_of("J0"), Some((0, 250)));
    assert_eq!(arm.stage_index("release"), Some(6));
    assert!(arm.stage_ungated("grip"));
    let g = SimProfile::builtin("gantry-estop").unwrap();
    assert!(
        g.stage_ungated("estop"),
        "estop is never gated - safety law"
    );
    assert!(g.stage_keyed("reset"));
    assert_eq!(g.danger.key_pin.as_deref(), Some("KEY"));
    assert_eq!(g.danger.latch_on_stage.as_deref(), Some("estop"));
    assert_eq!(g.danger.latch_clear_stage.as_deref(), Some("reset"));
    let rover = SimProfile::builtin("rover-2wd").unwrap();
    assert_eq!(rover.range_of("L_PWM"), Some((0, 220)));
    let line = SimProfile::builtin("forge-line").unwrap();
    assert!(line.gates_pin("ST_PRESS") && line.stage_gated("press"));
}

#[test]
fn validate_refuses_danger_named_pins_that_are_not_on_the_board() {
    let mut p = SimProfile::builtin("arm-6dof").unwrap();
    p.danger.gate_operate_on.push("J9".into());
    let e = p.validate().unwrap_err();
    assert!(e.contains("J9") && e.contains("not on board"), "{e}");
    // A stage outside the pipeline cannot be gated. Unknown schema refused.
    let mut p = SimProfile::builtin("arm-6dof").unwrap();
    p.danger.gated_stages.push("launch".into());
    assert!(p.validate().unwrap_err().contains("launch"));
    let mut v = SimProfile::builtin("uno-q").unwrap().to_json();
    v.set_in_place("schema", Json::s("qroom-sim-profile/v1"));
    assert!(SimProfile::from_json(&v).is_none());
    // An actuator min above its max is a data bug, refused at load.
    let mut p = SimProfile::builtin("rover-2wd").unwrap();
    p.actuators[0].min = 999;
    assert!(p.validate().unwrap_err().contains("min above max"));
}
