//! Sim profiles: named hardware-zoo boards the simulator can become.
//!
//! A profile is committed data (`profiles/*.json` in the repo, embedded here
//! at build time): a board description plus what the room needs beyond pins
//! — which pins are actuators with declared ranges, which pipeline stages
//! exist, which acts are danger-gated, and what is declared but unverified.
//! `qroomd serve --sim-profile NAME` boots one profile per room; one piece
//! is one `qroomd` and one state directory.
//!
//! Everything here is SIMULATION data: labels say so, `board.source` is
//! `sim`, and facts a real board would have to prove live under
//! `unverified`. A profile is 0.1 data — a profile change that alters the
//! caps or the danger list is a contract change, pinned by digest in tests.

use qroom_core::board::{BoardProfile, Mcu, Source};
use qroom_core::json::Json;

use crate::sim::{Device, SimBridge};

/// The schema name every profile file must carry.
pub const PROFILE_SCHEMA: &str = "qroom-sim-profile/v0";

/// One actuator: a pin the room can drive, with its declared duty range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActuatorSpec {
    /// Pin label on the profile's board.
    pub pin: String,
    /// "pwm" or "digital".
    pub kind: String,
    /// Human label.
    pub label: String,
    /// Lowest accepted duty (digital: 0).
    pub min: u32,
    /// Highest accepted duty (digital: 1).
    pub max: u32,
    /// Declared mechanical span in degrees, for the visual layer; the angle
    /// is a drawing of duty, never an encoder reading.
    pub span_deg: Option<u32>,
}

/// A sensor the profile declares; `quiet: true` means it is absent by
/// design (the missing-heartbeat shape: reads fail, sketches hold their
/// last value, and the absence is what the room demonstrates).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensorSpec {
    /// "i2c_temp" or "digital".
    pub kind: String,
    /// Bus unit (i2c_temp only).
    pub bus: u8,
    /// Device address (i2c_temp only).
    pub addr: u8,
    /// Human label.
    pub label: String,
    /// True when the sensor is absent by profile design.
    pub quiet: bool,
}

/// The danger surface: which operates wait for the owner, which stages are
/// gated, which are ungated by law, and the latch/key shape for estop rooms.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Danger {
    /// Operate (hal.write / hal.pwm / stage ops) on these pins waits for the
    /// owner's approval and is refused while the room is latched.
    pub gate_operate_on: Vec<String>,
    /// Stages that wait for approval even when their ops look tame.
    pub gated_stages: Vec<String>,
    /// Stages that are never gated (the estop stage: safety law).
    pub ungated_stages: Vec<String>,
    /// Stages that need the key pin driven high first (sim-key: a pin
    /// sequence honestly labeled, not a physical key switch).
    pub keyed_stages: Vec<String>,
    /// The key pin for `keyed_stages`.
    pub key_pin: Option<String>,
    /// A pipeline.stage event naming this stage latches the room.
    pub latch_on_stage: Option<String>,
    /// A pipeline.stage event naming this stage clears the latch.
    pub latch_clear_stage: Option<String>,
}

/// A named simulated board: the zoo piece.
#[derive(Debug, Clone, PartialEq)]
pub struct SimProfile {
    /// Schema name (`PROFILE_SCHEMA`).
    pub schema: String,
    /// Profile id, e.g. `arm-6dof`.
    pub id: String,
    /// Human label.
    pub label: String,
    /// The standing honest label ("SIMULATION - ...").
    pub sim: String,
    /// The board this profile is.
    pub board: BoardProfile,
    /// Declared actuators.
    pub actuators: Vec<ActuatorSpec>,
    /// Declared sensors.
    pub sensors: Vec<SensorSpec>,
    /// Pipeline stage names, in order.
    pub pipeline: Vec<String>,
    /// The danger surface.
    pub danger: Danger,
    /// Documented failure modes the profile can demonstrate.
    pub failure_modes: Vec<String>,
    /// What this profile declares but has not measured.
    pub unverified: Vec<String>,
}

fn strings(v: Option<&[Json]>) -> Option<Vec<String>> {
    v?.iter().map(|x| x.as_str().map(str::to_string)).collect()
}

impl SimProfile {
    /// Parse; `None` on a missing or malformed field.
    pub fn from_json(v: &Json) -> Option<SimProfile> {
        let schema = v.str("schema")?.to_string();
        if schema != PROFILE_SCHEMA {
            return None;
        }
        let board = BoardProfile::from_json(v.get("board")?)?;
        let actuators = v
            .list("actuators")?
            .iter()
            .map(|a| {
                Some(ActuatorSpec {
                    pin: a.str("pin")?.to_string(),
                    kind: a.str("kind")?.to_string(),
                    label: a.str("label")?.to_string(),
                    min: a.uint("min")?,
                    max: a.uint("max")?,
                    span_deg: match a.get("span_deg") {
                        Some(j) if !j.is_null() => Some(a.uint("span_deg")?),
                        _ => None,
                    },
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let sensors = v
            .list("sensors")?
            .iter()
            .map(|s| {
                Some(SensorSpec {
                    kind: s.str("kind")?.to_string(),
                    bus: s.uint("bus")? as u8,
                    addr: s.uint("addr")? as u8,
                    label: s.str("label")?.to_string(),
                    quiet: s.bool("quiet").unwrap_or(false),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let danger_json = v.get("danger")?;
        let danger = Danger {
            gate_operate_on: strings(danger_json.list("gate_operate_on"))?,
            gated_stages: strings(danger_json.list("gated_stages"))?,
            ungated_stages: strings(danger_json.list("ungated_stages"))?,
            keyed_stages: strings(danger_json.list("keyed_stages"))?,
            key_pin: danger_json.str("key_pin").map(str::to_string),
            latch_on_stage: danger_json.str("latch_on_stage").map(str::to_string),
            latch_clear_stage: danger_json.str("latch_clear_stage").map(str::to_string),
        };
        let p = SimProfile {
            schema,
            id: v.str("id")?.to_string(),
            label: v.str("label")?.to_string(),
            sim: v.str("sim")?.to_string(),
            board,
            actuators,
            sensors,
            pipeline: strings(v.list("pipeline"))?,
            danger,
            failure_modes: strings(v.list("failure_modes"))?,
            unverified: strings(v.list("unverified"))?,
        };
        p.validate().ok()?;
        Some(p)
    }

    /// Serialize.
    pub fn to_json(&self) -> Json {
        Json::obj(vec![
            ("schema", Json::s(self.schema.clone())),
            ("id", Json::s(self.id.clone())),
            ("label", Json::s(self.label.clone())),
            ("sim", Json::s(self.sim.clone())),
            ("board", self.board.to_json()),
            (
                "actuators",
                Json::arr(
                    self.actuators
                        .iter()
                        .map(|a| {
                            Json::obj(vec![
                                ("pin", Json::s(a.pin.clone())),
                                ("kind", Json::s(a.kind.clone())),
                                ("label", Json::s(a.label.clone())),
                                ("min", Json::i(a.min as i64)),
                                ("max", Json::i(a.max as i64)),
                                (
                                    "span_deg",
                                    a.span_deg.map_or(Json::Null, |s| Json::i(s as i64)),
                                ),
                            ])
                        })
                        .collect(),
                ),
            ),
            (
                "sensors",
                Json::arr(
                    self.sensors
                        .iter()
                        .map(|s| {
                            Json::obj(vec![
                                ("kind", Json::s(s.kind.clone())),
                                ("bus", Json::i(s.bus as i64)),
                                ("addr", Json::i(s.addr as i64)),
                                ("label", Json::s(s.label.clone())),
                                ("quiet", Json::Bool(s.quiet)),
                            ])
                        })
                        .collect(),
                ),
            ),
            (
                "pipeline",
                Json::arr(self.pipeline.iter().map(|s| Json::s(s.clone())).collect()),
            ),
            (
                "danger",
                Json::obj(vec![
                    (
                        "gate_operate_on",
                        Json::arr(
                            self.danger
                                .gate_operate_on
                                .iter()
                                .map(|p| Json::s(p.clone()))
                                .collect(),
                        ),
                    ),
                    (
                        "gated_stages",
                        Json::arr(
                            self.danger
                                .gated_stages
                                .iter()
                                .map(|p| Json::s(p.clone()))
                                .collect(),
                        ),
                    ),
                    (
                        "ungated_stages",
                        Json::arr(
                            self.danger
                                .ungated_stages
                                .iter()
                                .map(|p| Json::s(p.clone()))
                                .collect(),
                        ),
                    ),
                    (
                        "keyed_stages",
                        Json::arr(
                            self.danger
                                .keyed_stages
                                .iter()
                                .map(|p| Json::s(p.clone()))
                                .collect(),
                        ),
                    ),
                    (
                        "key_pin",
                        self.danger
                            .key_pin
                            .as_ref()
                            .map_or(Json::Null, |k| Json::s(k.clone())),
                    ),
                    (
                        "latch_on_stage",
                        self.danger
                            .latch_on_stage
                            .as_ref()
                            .map_or(Json::Null, |k| Json::s(k.clone())),
                    ),
                    (
                        "latch_clear_stage",
                        self.danger
                            .latch_clear_stage
                            .as_ref()
                            .map_or(Json::Null, |k| Json::s(k.clone())),
                    ),
                ]),
            ),
            (
                "failure_modes",
                Json::arr(
                    self.failure_modes
                        .iter()
                        .map(|m| Json::s(m.clone()))
                        .collect(),
                ),
            ),
            (
                "unverified",
                Json::arr(self.unverified.iter().map(|m| Json::s(m.clone())).collect()),
            ),
        ])
    }

    /// Internal consistency; the error names what is wrong.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema != PROFILE_SCHEMA {
            return Err(format!("schema must be {PROFILE_SCHEMA}"));
        }
        if self.id.is_empty() || self.label.is_empty() || self.sim.is_empty() {
            return Err("id, label and sim must be non-empty".into());
        }
        if self.board.source != Source::Sim {
            return Err(format!(
                "profile {} has board source {}, must be sim",
                self.id,
                self.board.source.name()
            ));
        }
        let mcu: &Mcu = self
            .board
            .mcu
            .as_ref()
            .ok_or("profile board has no MCU header")?;
        for a in &self.actuators {
            if mcu.pin(&a.pin).is_none() {
                return Err(format!(
                    "actuator pin {} is not on board {}",
                    a.pin, self.id
                ));
            }
            if a.min > a.max {
                return Err(format!("actuator {} has min above max", a.pin));
            }
        }
        if self.pipeline.is_empty() {
            return Err("pipeline needs at least one stage".into());
        }
        let mut seen = std::collections::BTreeSet::new();
        for s in &self.pipeline {
            if s.is_empty() || !seen.insert(s) {
                return Err(format!("pipeline stage {s:?} is empty or a duplicate"));
            }
        }
        for pin in &self.danger.gate_operate_on {
            if mcu.pin(pin).is_none() {
                return Err(format!(
                    "gate_operate_on names {} which is not on board {}",
                    pin, self.id
                ));
            }
        }
        for s in self
            .danger
            .gated_stages
            .iter()
            .chain(self.danger.ungated_stages.iter())
            .chain(self.danger.keyed_stages.iter())
        {
            if !self.pipeline.iter().any(|p| p == s) {
                return Err(format!(
                    "danger names stage {s:?} which is not in the pipeline"
                ));
            }
        }
        let overlap: Vec<&String> = self
            .danger
            .gated_stages
            .iter()
            .filter(|s| self.danger.ungated_stages.contains(s))
            .collect();
        if !overlap.is_empty() {
            return Err(format!("stages are both gated and ungated: {:?}", overlap));
        }
        if !self.danger.keyed_stages.is_empty() && self.danger.key_pin.is_none() {
            return Err("keyed stages need a key_pin".into());
        }
        if let Some(k) = &self.danger.key_pin {
            if mcu.pin(k).is_none() {
                return Err(format!("key pin {k:?} is not on board {}", self.id));
            }
        }
        for l in [&self.danger.latch_on_stage, &self.danger.latch_clear_stage]
            .into_iter()
            .flatten()
        {
            if !self.pipeline.iter().any(|p| p == l) {
                return Err(format!(
                    "latch names stage {l:?} which is not in the pipeline"
                ));
            }
        }
        Ok(())
    }

    /// Whether an operate on `pin` waits for the owner.
    pub fn gates_pin(&self, pin: &str) -> bool {
        self.danger.gate_operate_on.iter().any(|p| p == pin)
    }

    /// The declared duty range of an actuator pin.
    pub fn range_of(&self, pin: &str) -> Option<(u32, u32)> {
        self.actuators
            .iter()
            .find(|a| a.pin == pin)
            .map(|a| (a.min, a.max))
    }

    /// Whether `stage` is in the pipeline.
    pub fn has_stage(&self, stage: &str) -> bool {
        self.pipeline.iter().any(|s| s == stage)
    }

    /// The stage index within the pipeline (0-based).
    pub fn stage_index(&self, stage: &str) -> Option<usize> {
        self.pipeline.iter().position(|s| s == stage)
    }

    /// Whether this stage never waits for approval (safety law).
    pub fn stage_ungated(&self, stage: &str) -> bool {
        self.danger.ungated_stages.iter().any(|s| s == stage)
    }

    /// Whether this stage waits for approval.
    pub fn stage_gated(&self, stage: &str) -> bool {
        self.danger.gated_stages.iter().any(|s| s == stage)
    }

    /// Whether this stage needs the key pin driven high first.
    pub fn stage_keyed(&self, stage: &str) -> bool {
        self.danger.keyed_stages.iter().any(|s| s == stage)
    }

    /// The embedded profiles, by id.
    pub fn builtin(name: &str) -> Result<SimProfile, String> {
        let text: &str = match name {
            "uno-q" => include_str!("../../../profiles/uno-q.json"),
            "arm-6dof" => include_str!("../../../profiles/arm-6dof.json"),
            "rover-2wd" => include_str!("../../../profiles/rover-2wd.json"),
            "forge-line" => include_str!("../../../profiles/forge-line.json"),
            "gantry-estop" => include_str!("../../../profiles/gantry-estop.json"),
            other => {
                return Err(format!(
                    "no sim profile {other:?}; the zoo is: {}",
                    builtin_names().join(", ")
                ))
            }
        };
        let v = Json::parse(text).map_err(|e| format!("profile {name:?} is not JSON: {e}"))?;
        SimProfile::from_json(&v).ok_or_else(|| format!("profile {name:?} is malformed"))
    }

    /// The profile as a `SimBridge`: the pin map, plus a device per
    /// non-quiet `i2c_temp` sensor (quiet sensors stay absent — that is the
    /// missing-heartbeat shape, decided by the data, not by a hook).
    pub fn bridge(&self) -> SimBridge {
        let mut b = SimBridge::with_mcu(self.board.mcu.clone().unwrap_or_else(|| Mcu {
            name: "none".into(),
            core: "none".into(),
            mhz: 0,
            flash_kb: 0,
            ram_kb: 0,
            rtos: "none".into(),
            pins: vec![],
            buses: vec![],
        }));
        b.set_devices(
            self.sensors
                .iter()
                .filter(|s| s.kind == "i2c_temp" && !s.quiet)
                .map(|s| Device {
                    bus: s.bus,
                    addr: s.addr,
                    temp_c: 21.0,
                    quantum: 0.25,
                })
                .collect(),
        );
        b
    }
}

/// The ids of the embedded profiles, in launch-set order.
pub fn builtin_names() -> &'static [&'static str] {
    &[
        "uno-q",
        "arm-6dof",
        "rover-2wd",
        "forge-line",
        "gantry-estop",
    ]
}
