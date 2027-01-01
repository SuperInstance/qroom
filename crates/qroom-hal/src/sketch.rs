//! The sketch compiler: a model's decision becomes a deterministic table.
//!
//! A sketch is JSON an agent can write and a machine can check:
//!
//! ```json
//! { "name": "button-led", "tick_ms": 50,
//!   "inputs": [ {"name": "btn", "digital": {"pin": "D2"}},
//!               {"name": "temp", "i2c": {"bus": 1, "addr": 72, "scale": 0.25, "offset": 0}} ],
//!   "rules": [ {"id": "on",  "when": {"input": "btn", "op": "rise"}, "then": [{"set": {"pin": "LED", "level": "high"}}]},
//!              {"id": "hot", "when": {"input": "temp", "op": ">", "value": 30}, "then": [{"pwm": {"pin": "D9", "duty": 200}}]} ] }
//! ```
//!
//! Every pin is checked against the board profile the sketch will run on —
//! the label must exist *and* have the needed function — so an agent that
//! invents a pin or a PWM channel gets a diagnostic, not a crash. The output
//! [`Image`] can only be constructed here; the MCU re-checks its claims at
//! boot. After that, the model is not involved: the table runs tick by tick.

use std::collections::BTreeSet;
use std::fmt;

use qroom_core::board::{BoardProfile, Level, PinFn};
use qroom_core::cap::{Cap, Caps};
use qroom_core::codec::{hex_encode, sha256};
use qroom_core::json::{Json, JsonError};

use crate::bridge::Hash;

const NAME_MAX: usize = 32;
const INPUTS_MAX: usize = 16;
const RULES_MAX: usize = 128;
const ACTS_MAX: usize = 8;

/// Where a rule's input comes from.
#[derive(Debug, Clone, PartialEq)]
pub enum InputKind {
    /// A digital input pin, read as 1.0 (high) or 0.0 (low).
    Digital {
        /// Pin label.
        pin: String,
    },
    /// An I²C register, read as `raw * scale + offset`.
    I2c {
        /// Bus unit.
        bus: u8,
        /// Device address.
        addr: u8,
        /// Multiplier for the raw register.
        scale: f64,
        /// Added after scaling.
        offset: f64,
    },
}

/// One input the table reads every tick.
#[derive(Debug, Clone, PartialEq)]
pub struct Input {
    /// Name rules refer to.
    pub name: String,
    /// Where it comes from.
    pub kind: InputKind,
}

/// The comparison a rule makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// Greater than.
    Gt,
    /// Greater than or equal.
    Ge,
    /// Less than.
    Lt,
    /// Less than or equal.
    Le,
    /// Equal.
    Eq,
    /// Not equal.
    Ne,
    /// Was low, is now high.
    Rise,
    /// Was high, is now low.
    Fall,
}

impl Op {
    /// Wire name.
    pub fn name(self) -> &'static str {
        match self {
            Op::Gt => ">",
            Op::Ge => ">=",
            Op::Lt => "<",
            Op::Le => "<=",
            Op::Eq => "==",
            Op::Ne => "!=",
            Op::Rise => "rise",
            Op::Fall => "fall",
        }
    }

    /// Parse a wire name.
    pub fn parse(s: &str) -> Option<Op> {
        match s {
            ">" => Some(Op::Gt),
            ">=" => Some(Op::Ge),
            "<" => Some(Op::Lt),
            "<=" => Some(Op::Le),
            "==" => Some(Op::Eq),
            "!=" => Some(Op::Ne),
            "rise" => Some(Op::Rise),
            "fall" => Some(Op::Fall),
            _ => None,
        }
    }

    /// Whether the op compares against a constant.
    pub fn needs_value(self) -> bool {
        !matches!(self, Op::Rise | Op::Fall)
    }

    fn holds(self, now: f64, prev: f64, value: f64) -> bool {
        match self {
            Op::Gt => now > value,
            Op::Ge => now >= value,
            Op::Lt => now < value,
            Op::Le => now <= value,
            Op::Eq => now == value,
            Op::Ne => now != value,
            Op::Rise => prev < 0.5 && now >= 0.5,
            Op::Fall => prev >= 0.5 && now < 0.5,
        }
    }
}

/// What a rule does when its condition holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    /// Drive a digital output.
    Set {
        /// Pin label.
        pin: String,
        /// Level to drive.
        level: Level,
    },
    /// Drive a PWM output.
    Pwm {
        /// Pin label.
        pin: String,
        /// Duty 0..=255.
        duty: u8,
    },
}

/// One rule: when `input op value`, do `then`, otherwise do `otherwise`.
#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    /// Unique id.
    pub id: String,
    /// Index into the table's inputs.
    pub input: usize,
    /// Comparison.
    pub op: Op,
    /// Constant side of the comparison.
    pub value: f64,
    /// Applied when the condition holds; later rules override earlier ones.
    pub then: Vec<Act>,
    /// Applied otherwise.
    pub otherwise: Vec<Act>,
}

/// The compiled table: everything the MCU needs, nothing it does not.
#[derive(Debug, Clone, PartialEq)]
pub struct RuleTable {
    /// Sketch name.
    pub name: String,
    /// Milliseconds per tick, 5..=1000.
    pub tick_ms: u32,
    /// Inputs read each tick.
    pub inputs: Vec<Input>,
    /// Rules, evaluated in order every tick.
    pub rules: Vec<Rule>,
    /// The table in its wire form; this is the "flash" the image takes.
    pub bytes: Vec<u8>,
}

impl RuleTable {
    /// The actions one tick produces, in order. `prev` is updated in place
    /// to this tick's readings. `read` fetches an input's current value.
    pub fn evaluate(&self, prev: &mut [f64], now: &[f64]) -> Vec<Act> {
        let mut out = Vec::new();
        for r in &self.rules {
            let p = prev[r.input];
            let n = now[r.input];
            if r.op.holds(n, p, r.value) {
                out.extend(r.then.iter().cloned());
            } else {
                out.extend(r.otherwise.iter().cloned());
            }
        }
        for (p, n) in prev.iter_mut().zip(now) {
            *p = *n;
        }
        out
    }
}

/// What an image says it will touch. The MCU checks these at boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claims {
    /// Pins read as digital inputs.
    pub inputs: Vec<String>,
    /// Pins driven as digital outputs.
    pub outputs: Vec<String>,
    /// Pins driven as PWM.
    pub pwm: Vec<String>,
    /// Hardware capabilities the sketch uses.
    pub caps: Caps,
    /// Buses used, as `(kind, unit)`.
    pub buses: Vec<(Cap, u8)>,
}

/// A compiled sketch. Constructible only by [`compile`].
#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub(crate) table: RuleTable,
    pub(crate) claims: Claims,
    pub(crate) digest: Hash,
}

impl Image {
    /// SHA-256 of the table's wire form.
    pub fn digest(&self) -> Hash {
        self.digest
    }

    /// The digest as hex.
    pub fn digest_hex(&self) -> String {
        hex_encode(&self.digest)
    }

    /// Flash the image takes, in bytes (the table's wire form).
    pub fn size_bytes(&self) -> usize {
        self.table.bytes.len()
    }

    /// Flash the image takes, rounded up to whole kB.
    pub fn flash_kb(&self) -> u32 {
        (self.table.bytes.len() as u32).div_ceil(1024).max(1)
    }

    /// What the image will touch.
    pub fn claims(&self) -> &Claims {
        &self.claims
    }

    /// The compiled table.
    pub fn table(&self) -> &RuleTable {
        &self.table
    }

    /// Everything the kernel records about an image.
    pub fn to_json(&self) -> Json {
        let c = &self.claims;
        let strs = |v: &[String]| Json::arr(v.iter().map(|s| Json::s(s.clone())).collect());
        Json::obj(vec![
            ("name", Json::s(self.table.name.clone())),
            ("digest", Json::s(self.digest_hex())),
            ("bytes", Json::i(self.size_bytes() as i64)),
            ("flash_kb", Json::i(self.flash_kb() as i64)),
            ("tick_ms", Json::i(self.table.tick_ms as i64)),
            ("rules", Json::i(self.table.rules.len() as i64)),
            (
                "claims",
                Json::obj(vec![
                    ("inputs", strs(&c.inputs)),
                    ("outputs", strs(&c.outputs)),
                    ("pwm", strs(&c.pwm)),
                    ("caps", c.caps.to_json()),
                    (
                        "buses",
                        Json::arr(
                            c.buses
                                .iter()
                                .map(|(k, u)| {
                                    Json::obj(vec![
                                        ("kind", Json::s(k.name())),
                                        ("unit", Json::i(*u as i64)),
                                    ])
                                })
                                .collect(),
                        ),
                    ),
                ]),
            ),
        ])
    }
}

/// The image in a form that can be stored and loaded again (the table's wire
/// form plus its claims); the digest is recomputed on load, never trusted.
impl Image {
    /// Serialize for the image store.
    pub fn to_store_json(&self) -> Json {
        let doc =
            Json::parse(std::str::from_utf8(&self.table.bytes).expect("table bytes are utf-8"))
                .expect("table is json");
        let strs = |v: &[String]| Json::arr(v.iter().map(|s| Json::s(s.clone())).collect());
        let c = &self.claims;
        Json::obj(vec![
            ("table", doc),
            (
                "claims",
                Json::obj(vec![
                    ("inputs", strs(&c.inputs)),
                    ("outputs", strs(&c.outputs)),
                    ("pwm", strs(&c.pwm)),
                    ("caps", c.caps.to_json()),
                    (
                        "buses",
                        Json::arr(
                            c.buses
                                .iter()
                                .map(|(k, u)| {
                                    Json::obj(vec![
                                        ("kind", Json::s(k.name())),
                                        ("unit", Json::i(*u as i64)),
                                    ])
                                })
                                .collect(),
                        ),
                    ),
                ]),
            ),
        ])
    }

    /// Load from the image store; `Err` if anything is malformed.
    pub fn from_store_json(v: &Json) -> Result<Image, String> {
        let doc = v.get("table").cloned().ok_or("table missing")?;
        let mut table = table_from_wire(&doc)?;
        let c = v.get("claims").ok_or("claims missing")?;
        let strs = |k: &str| -> Result<Vec<String>, String> {
            let items = c.list(k).ok_or_else(|| format!("claims.{k} missing"))?;
            items
                .iter()
                .map(|x| {
                    x.as_str()
                        .map(str::to_string)
                        .ok_or_else(|| format!("claims.{k} not strings").to_string())
                })
                .collect()
        };
        let mut buses = Vec::new();
        for b in c.list("buses").ok_or("claims.buses missing")? {
            buses.push((
                Cap::parse(b.str("kind").ok_or_else(|| "bus kind".to_string())?)
                    .ok_or_else(|| "bus kind unknown".to_string())?,
                b.uint("unit").ok_or_else(|| "bus unit".to_string())? as u8,
            ));
        }
        let claims = Claims {
            inputs: strs("inputs")?,
            outputs: strs("outputs")?,
            pwm: strs("pwm")?,
            caps: Caps::from_json(c.get("caps").ok_or("claims.caps missing")?)
                .ok_or("claims.caps malformed")?,
            buses,
        };
        table = with_wire_form(table);
        if table.bytes != doc.to_string().into_bytes() {
            return Err("stored table is not in canonical form".into());
        }
        let digest = sha256(&table.bytes);
        Ok(Image {
            table,
            claims,
            digest,
        })
    }
}

/// Rebuild the typed table from its wire form.
fn table_from_wire(doc: &Json) -> Result<RuleTable, String> {
    let e = |what: &str| format!("image table: {what} malformed");
    let mut inputs = Vec::new();
    for i in doc.list("inputs").ok_or_else(|| e("inputs"))? {
        let name = i.str("name").ok_or_else(|| e("input name"))?.to_string();
        let kind = if let Some(d) = i.get("digital") {
            InputKind::Digital {
                pin: d.str("pin").ok_or_else(|| e("digital pin"))?.to_string(),
            }
        } else if let Some(x) = i.get("i2c") {
            InputKind::I2c {
                bus: x.uint("bus").ok_or_else(|| e("i2c bus"))? as u8,
                addr: x.uint("addr").ok_or_else(|| e("i2c addr"))? as u8,
                scale: x.num("scale").unwrap_or(1.0),
                offset: x.num("offset").unwrap_or(0.0),
            }
        } else {
            return Err(e("input kind"));
        };
        inputs.push(Input { name, kind });
    }
    let mut rules = Vec::new();
    for r in doc.list("rules").ok_or_else(|| e("rules"))? {
        let input_name = r.str("input").ok_or_else(|| e("rule input"))?;
        let input = inputs
            .iter()
            .position(|i| i.name == input_name)
            .ok_or_else(|| e("rule input name"))?;
        let op = Op::parse(r.str("op").ok_or_else(|| e("rule op"))?).ok_or_else(|| e("rule op"))?;
        let acts = |k: &str| -> Result<Vec<Act>, String> {
            let mut out = Vec::new();
            for a in r.list(k).ok_or_else(|| e("rule acts"))? {
                if let Some(st) = a.get("set") {
                    out.push(Act::Set {
                        pin: st.str("pin").ok_or_else(|| e("act pin"))?.to_string(),
                        level: Level::parse(st.str("level").ok_or_else(|| e("act level"))?)
                            .ok_or_else(|| e("act level"))?,
                    });
                } else if let Some(pw) = a.get("pwm") {
                    out.push(Act::Pwm {
                        pin: pw.str("pin").ok_or_else(|| e("act pin"))?.to_string(),
                        duty: pw.uint("duty").ok_or_else(|| e("act duty"))? as u8,
                    });
                } else {
                    return Err(e("act"));
                }
            }
            Ok(out)
        };
        rules.push(Rule {
            id: r.str("id").ok_or_else(|| e("rule id"))?.to_string(),
            input,
            op,
            value: r.num("value").unwrap_or(0.0),
            then: acts("then")?,
            otherwise: acts("else")?,
        });
    }
    Ok(RuleTable {
        name: doc.str("name").ok_or_else(|| e("name"))?.to_string(),
        tick_ms: doc.uint("tick_ms").ok_or_else(|| e("tick_ms"))?,
        inputs,
        rules,
        bytes: Vec::new(),
    })
}

/// Why a sketch did not compile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompileError {
    /// Short code, e.g. `pin_fn`.
    pub code: &'static str,
    /// What is wrong, naming the offending element.
    pub detail: String,
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "sketch: {}: {}", self.code, self.detail)
    }
}

impl std::error::Error for CompileError {}

impl CompileError {
    /// A code and a message, as the wire shows them.
    pub fn to_json(&self) -> Json {
        Json::obj(vec![
            ("code", Json::s(self.code)),
            ("message", Json::s(self.to_string())),
        ])
    }
}

fn bad(code: &'static str, detail: impl Into<String>) -> CompileError {
    CompileError {
        code,
        detail: detail.into(),
    }
}

fn id_ok(s: &str, max: usize, allow_dash: bool) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || (allow_dash && b == b'-')
        })
}

fn pin_fn_check(mcu: &qroom_core::board::Mcu, pin: &str, want: PinFn) -> Result<(), CompileError> {
    match mcu.pin(pin) {
        None => Err(bad(
            "pin_unknown",
            format!(
                "{pin} is not on the MCU header ({} pins: use labels like D2, A0, LED)",
                mcu.name
            ),
        )),
        Some(p) if p.funcs.contains(&want) => Ok(()),
        Some(p) => Err(bad(
            "pin_fn",
            format!(
                "{pin} cannot {}; it is only {}",
                verb(want),
                p.funcs
                    .iter()
                    .map(|f| f.name())
                    .collect::<Vec<_>>()
                    .join("/")
            ),
        )),
    }
}

fn verb(want: PinFn) -> &'static str {
    match want {
        PinFn::DigitalOut => "be driven as a digital output",
        PinFn::DigitalIn => "be read as a digital input",
        PinFn::Pwm => "do PWM",
        PinFn::AnalogIn => "be read as an analog input",
    }
}

/// Compile a sketch against the board it will run on.
pub fn compile(sketch: &Json, board: &BoardProfile) -> Result<Image, CompileError> {
    let mcu = board
        .mcu
        .as_ref()
        .ok_or_else(|| bad("no_mcu", format!("the {} profile has no MCU", board.model)))?;
    let name = sketch
        .str("name")
        .ok_or_else(|| bad("name", "sketch needs a name"))?;
    if !id_ok(name, NAME_MAX, true) {
        return Err(bad(
            "name",
            format!("must be 1..={NAME_MAX} chars of [a-z0-9-_], got {name:?}"),
        ));
    }
    let tick_ms = sketch.uint("tick_ms").unwrap_or(50);
    if !(5..=1000).contains(&tick_ms) {
        return Err(bad("tick_ms", format!("must be 5..=1000, got {tick_ms}")));
    }

    let mut inputs = Vec::new();
    let mut input_names = BTreeSet::new();
    let mut caps = Caps::NONE;
    let mut buses = Vec::new();
    let items = sketch
        .list("inputs")
        .ok_or_else(|| bad("inputs", "sketch needs an inputs array"))?;
    if items.is_empty() || items.len() > INPUTS_MAX {
        return Err(bad(
            "inputs",
            format!("need 1..={INPUTS_MAX} inputs, got {}", items.len()),
        ));
    }
    for item in items {
        let n = item
            .str("name")
            .ok_or_else(|| bad("input_name", "every input needs a name"))?;
        if !id_ok(n, 16, false) {
            return Err(bad(
                "input_name",
                format!("input names are 1..=16 chars of [a-z0-9_], got {n:?}"),
            ));
        }
        if !input_names.insert(n.to_string()) {
            return Err(bad("input_dup", format!("input {n:?} is declared twice")));
        }
        let (digital, i2c) = (item.get("digital"), item.get("i2c"));
        let kind = match (digital.is_some(), i2c.is_some()) {
            (true, false) => {
                let d = digital.unwrap();
                let pin = need_str(d, "pin", format!("input {n:?}"))?;
                pin_fn_check(mcu, pin, PinFn::DigitalIn)?;
                caps.insert(Cap::GpioRead);
                InputKind::Digital {
                    pin: pin.to_string(),
                }
            }
            (false, true) => {
                let i = i2c.unwrap();
                let bus = need_u32(i, "bus", format!("input {n:?}"))? as u8;
                let addr = need_u32(i, "addr", format!("input {n:?}"))? as u8;
                let scale = i.num("scale").unwrap_or(1.0);
                let offset = i.num("offset").unwrap_or(0.0);
                if !(0x08..=0x77).contains(&addr) {
                    return Err(bad(
                        "i2c_addr",
                        format!("input {n:?}: address {addr:#04x} is outside 0x08..=0x77"),
                    ));
                }
                if scale == 0.0 || !scale.is_finite() || !offset.is_finite() {
                    return Err(bad(
                        "i2c_scale",
                        format!("input {n:?}: scale must be finite and nonzero, offset finite"),
                    ));
                }
                if mcu.bus(Cap::I2c, bus).is_none() {
                    return Err(bad(
                        "bus_unknown",
                        format!(
                            "input {n:?}: the MCU has no i2c bus {bus} (it has {})",
                            mcu.buses
                                .iter()
                                .map(|b| format!("{}={}", b.kind.name(), b.unit))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                    ));
                }
                if !buses.contains(&(Cap::I2c, bus)) {
                    buses.push((Cap::I2c, bus));
                }
                caps.insert(Cap::I2c);
                InputKind::I2c {
                    bus,
                    addr,
                    scale,
                    offset,
                }
            }
            _ => {
                return Err(bad(
                    "input_kind",
                    format!("input {n:?} must have exactly one of \"digital\" or \"i2c\""),
                ))
            }
        };
        inputs.push(Input {
            name: n.to_string(),
            kind,
        });
    }

    let items = sketch
        .list("rules")
        .ok_or_else(|| bad("rules", "sketch needs a rules array"))?;
    if items.is_empty() || items.len() > RULES_MAX {
        return Err(bad(
            "rules",
            format!("need 1..={RULES_MAX} rules, got {}", items.len()),
        ));
    }
    let mut rules = Vec::new();
    let mut rule_ids = BTreeSet::new();
    let mut outputs = BTreeSet::new();
    let mut pwm_pins = BTreeSet::new();
    for item in items {
        let id = item
            .str("id")
            .ok_or_else(|| bad("rule_id", "every rule needs an id"))?;
        if !id_ok(id, 32, true) {
            return Err(bad(
                "rule_id",
                format!("rule ids are 1..=32 chars of [a-z0-9-_], got {id:?}"),
            ));
        }
        if !rule_ids.insert(id.to_string()) {
            return Err(bad("rule_dup", format!("rule {id:?} is declared twice")));
        }
        let when = item
            .get("when")
            .ok_or_else(|| bad("rule_when", format!("rule {id:?} needs a \"when\"")))?;
        let input_name = need_str(when, "input", format!("rule {id:?}"))?;
        let input = inputs
            .iter()
            .position(|i| i.name == input_name)
            .ok_or_else(|| {
                bad(
                    "input_unknown",
                    format!("rule {id:?} reads input {input_name:?}, which is not declared"),
                )
            })?;
        let op_name = need_str(when, "op", format!("rule {id:?}"))?;
        let op = Op::parse(op_name).ok_or_else(|| {
            bad(
                "op",
                format!("rule {id:?}: op {op_name:?} is not one of > >= < <= == != rise fall"),
            )
        })?;
        let value = match when.get("value") {
            Some(v) => v.as_f64().filter(|x| x.is_finite()).ok_or_else(|| {
                bad(
                    "value",
                    format!("rule {id:?}: \"value\" must be a finite number"),
                )
            })?,
            None if op.needs_value() => {
                return Err(bad(
                    "value",
                    format!("rule {id:?}: op {} needs a \"value\"", op.name()),
                ))
            }
            None => 0.0,
        };
        let then = parse_acts(item.get("then"), mcu, id, &mut outputs, &mut pwm_pins)?;
        let otherwise = parse_acts(item.get("else"), mcu, id, &mut outputs, &mut pwm_pins)?;
        if then.is_empty() && otherwise.is_empty() {
            return Err(bad(
                "rule_empty",
                format!("rule {id:?} does nothing: give it a \"then\" or an \"else\""),
            ));
        }
        rules.push(Rule {
            id: id.to_string(),
            input,
            op,
            value,
            then,
            otherwise,
        });
    }

    // A pin cannot be both read and driven by one sketch.
    for i in &inputs {
        if let InputKind::Digital { pin } = &i.kind {
            if outputs.contains(pin) || pwm_pins.contains(pin) {
                return Err(bad(
                    "pin_conflict",
                    format!("{pin} is both read and driven"),
                ));
            }
        }
    }
    if !outputs.is_empty() {
        caps.insert(Cap::GpioWrite);
    }
    if !pwm_pins.is_empty() {
        caps.insert(Cap::Pwm);
    }

    let table = RuleTable {
        name: name.to_string(),
        tick_ms,
        inputs,
        rules,
        bytes: Vec::new(),
    };
    let table = with_wire_form(table);
    let digest = sha256(&table.bytes);
    let claims = Claims {
        inputs: table
            .inputs
            .iter()
            .filter_map(|i| match &i.kind {
                InputKind::Digital { pin } => Some(pin.clone()),
                _ => None,
            })
            .collect(),
        outputs: outputs.into_iter().collect(),
        pwm: pwm_pins.into_iter().collect(),
        caps,
        buses,
    };
    Ok(Image {
        table,
        claims,
        digest,
    })
}

/// Pin labels are borrowed from the input strings, which live as long as the
/// table; this is the one place the `Act` lifetimes are resolved.
#[allow(clippy::too_many_arguments)]
fn parse_acts(
    v: Option<&Json>,
    mcu: &qroom_core::board::Mcu,
    id: &str,
    outputs: &mut BTreeSet<String>,
    pwm: &mut BTreeSet<String>,
) -> Result<Vec<Act>, CompileError> {
    let items = match v {
        None => &[],
        Some(Json::Null) => &[],
        Some(x) => x.as_arr().ok_or_else(|| {
            bad(
                "acts",
                format!("rule {id:?}: \"then\"/\"else\" must be an array"),
            )
        })?,
    };
    if items.len() > ACTS_MAX {
        return Err(bad(
            "acts",
            format!(
                "rule {id:?}: at most {ACTS_MAX} actions per branch, got {}",
                items.len()
            ),
        ));
    }
    items
        .iter()
        .map(|a| {
            let (set, pw) = (a.get("set"), a.get("pwm"));
            match (set.is_some(), pw.is_some()) {
                (true, false) => {
                    let s = set.unwrap();
                    let pin = need_str(s, "pin", format!("rule {id:?}"))?;
                    let level_name = need_str(s, "level", format!("rule {id:?}"))?;
                    let level = Level::parse(level_name).ok_or_else(|| bad("level", format!("rule {id:?}: level {level_name:?} is not low|high|float")))?;
                    pin_fn_check(mcu, pin, PinFn::DigitalOut)?;
                    outputs.insert(pin.to_string());
                    Ok(Act::Set { pin: pin.to_string(), level })
                }
                (false, true) => {
                    let p = pw.unwrap();
                    let pin = need_str(p, "pin", format!("rule {id:?}"))?;
                    let duty = need_u32(p, "duty", format!("rule {id:?}"))?;
                    if duty > 255 {
                        return Err(bad("duty", format!("rule {id:?}: duty {duty} is outside 0..=255")));
                    }
                    pin_fn_check(mcu, pin, PinFn::Pwm)?;
                    pwm.insert(pin.to_string());
                    Ok(Act::Pwm { pin: pin.to_string(), duty: duty as u8 })
                }
                _ => Err(bad("act", format!("rule {id:?}: every action is {{\"set\":{{..}}}} or {{\"pwm\":{{..}}}}, exactly one"))),
            }
        })
        .collect()
}

fn need_str<'a>(v: &'a Json, key: &str, what: String) -> Result<&'a str, CompileError> {
    v.str(key)
        .ok_or_else(|| bad("field", format!("{what}: needs a string {key:?}")))
}

fn need_u32(v: &Json, key: &str, what: String) -> Result<u32, CompileError> {
    v.uint(key).ok_or_else(|| {
        bad(
            "field",
            format!("{what}: needs a non-negative integer {key:?}"),
        )
    })
}

/// The table's wire form: a deterministic JSON document built from the
/// typed table (never from the source), so two sketches that mean the same
/// thing are the same image.
fn with_wire_form(mut t: RuleTable) -> RuleTable {
    let act = |a: &Act| match a {
        Act::Set { pin, level } => Json::obj(vec![(
            "set",
            Json::obj(vec![
                ("pin", Json::s(pin.as_str())),
                ("level", Json::s(level.name())),
            ]),
        )]),
        Act::Pwm { pin, duty } => Json::obj(vec![(
            "pwm",
            Json::obj(vec![
                ("pin", Json::s(pin.as_str())),
                ("duty", Json::i(*duty as i64)),
            ]),
        )]),
    };
    let doc = Json::obj(vec![
        ("qroom-image", Json::i(1)),
        ("name", Json::s(t.name.clone())),
        ("tick_ms", Json::i(t.tick_ms as i64)),
        (
            "inputs",
            Json::arr(
                t.inputs
                    .iter()
                    .map(|i| {
                        let (kind, spec) = match &i.kind {
                            InputKind::Digital { pin } => {
                                ("digital", Json::obj(vec![("pin", Json::s(pin.clone()))]))
                            }
                            InputKind::I2c {
                                bus,
                                addr,
                                scale,
                                offset,
                            } => (
                                "i2c",
                                Json::obj(vec![
                                    ("bus", Json::i(*bus as i64)),
                                    ("addr", Json::i(*addr as i64)),
                                    ("scale", Json::n(*scale)),
                                    ("offset", Json::n(*offset)),
                                ]),
                            ),
                        };
                        Json::obj(vec![("name", Json::s(i.name.clone())), (kind, spec)])
                    })
                    .collect(),
            ),
        ),
        (
            "rules",
            Json::arr(
                t.rules
                    .iter()
                    .map(|r| {
                        Json::obj(vec![
                            ("id", Json::s(r.id.clone())),
                            ("input", Json::s(t.inputs[r.input].name.clone())),
                            ("op", Json::s(r.op.name())),
                            (
                                "value",
                                if r.op.needs_value() {
                                    Json::n(r.value)
                                } else {
                                    Json::Null
                                },
                            ),
                            ("then", Json::arr(r.then.iter().map(act).collect())),
                            ("else", Json::arr(r.otherwise.iter().map(act).collect())),
                        ])
                    })
                    .collect(),
            ),
        ),
    ]);
    t.bytes = doc.to_string().into_bytes();
    t
}

impl From<JsonError> for CompileError {
    fn from(e: JsonError) -> Self {
        bad("json", e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qroom_core::board::prior_uno_q;

    fn sketch(text: &str) -> Json {
        Json::parse(text).unwrap()
    }

    fn button_led() -> Json {
        sketch(
            r#"{"name":"button-led","tick_ms":50,"inputs":[{"name":"btn","digital":{"pin":"D2"}}],
               "rules":[{"id":"on","when":{"input":"btn","op":"rise"},"then":[{"set":{"pin":"LED","level":"high"}}],"else":[{"set":{"pin":"LED","level":"low"}}]}]}"#,
        )
    }

    #[test]
    fn compiles_against_the_board() {
        let board = prior_uno_q();
        let img = compile(&button_led(), &board).unwrap();
        assert_eq!(img.table().tick_ms, 50);
        assert_eq!(img.claims().inputs, vec!["D2"]);
        assert_eq!(img.claims().outputs, vec!["LED"]);
        assert!(img.claims().caps.has(Cap::GpioRead) && img.claims().caps.has(Cap::GpioWrite));
        assert!(!img.claims().caps.has(Cap::Pwm));
        assert_eq!(img.flash_kb(), 1);
        assert!(img.size_bytes() > 100);
        assert_eq!(img.digest_hex().len(), 64);
        let j = img.to_json().to_string();
        assert!(j.contains("\"digest\"") && j.contains("\"claims\""));
        // Same meaning, different whitespace and key order: same image.
        let reworded = compile(&sketch(r#"{"rules":[{"then":[{"set":{"level":"high","pin":"LED"}}],"else":[{"set":{"pin":"LED","level":"low"}}],"when":{"op":"rise","input":"btn"},"id":"on"}],"inputs":[{"digital":{"pin":"D2"},"name":"btn"}],"tick_ms":50,"name":"button-led"}"#), &board).unwrap();
        assert_eq!(reworded.digest(), img.digest());
        // Different meaning: different image.
        let mut changed = button_led();
        changed["rules"][0]["then"][0]["set"]["level"] = Json::s("low");
        assert_ne!(compile(&changed, &board).unwrap().digest(), img.digest());
        // The image store round-trips, and refuses anything that was edited.
        let stored = img.to_store_json();
        assert_eq!(Image::from_store_json(&stored).unwrap(), img);
        let mut edited = stored.clone();
        edited["table"]["name"] = Json::s("renamed");
        let renamed_img = Image::from_store_json(&edited).unwrap();
        assert_eq!(renamed_img.table().name, "renamed");
        assert_ne!(renamed_img.digest(), img.digest());
        // Key order is part of the canonical form: a reordered document is refused.
        let mut reordered = stored.clone();
        let mut pairs: Vec<(String, Json)> = reordered["table"].as_obj().unwrap().to_vec();
        let n = pairs.len();
        pairs.swap(0, n - 1);
        reordered["table"] = Json::Obj(pairs);
        assert_eq!(
            Image::from_store_json(&reordered).unwrap_err(),
            "stored table is not in canonical form"
        );
        let mut noname = stored.clone();
        noname["table"]
            .as_obj_mut()
            .unwrap()
            .retain(|(k, _)| k != "name");
        assert_eq!(
            Image::from_store_json(&noname).unwrap_err(),
            "image table: name malformed"
        );
        let mut corrupt = stored.clone();
        corrupt["claims"]["caps"] = Json::s("nope");
        assert!(Image::from_store_json(&corrupt).is_err());
        let mut orphan = stored.clone();
        orphan["table"]["rules"][0]["input"] = Json::s("ghost");
        assert_eq!(
            Image::from_store_json(&orphan).unwrap_err(),
            "image table: rule input name malformed"
        );
        let mut badop = stored.clone();
        badop["table"]["rules"][0]["op"] = Json::s("~");
        assert_eq!(
            Image::from_store_json(&badop).unwrap_err(),
            "image table: rule op malformed"
        );
        let mut noact = stored.clone();
        noact["table"]["rules"][0]["then"] =
            Json::arr(vec![Json::obj(vec![("blink", Json::Null)])]);
        assert_eq!(
            Image::from_store_json(&noact).unwrap_err(),
            "image table: act malformed"
        );
        let mut badinput = stored.clone();
        badinput["table"]["inputs"][0]
            .as_obj_mut()
            .unwrap()
            .retain(|(k, _)| k == "name");
        assert_eq!(
            Image::from_store_json(&badinput).unwrap_err(),
            "image table: input kind malformed"
        );
        assert!(Image::from_store_json(&Json::obj(vec![])).is_err());
        let fan = compile(&sketch(r#"{"name":"fan","inputs":[{"name":"t","i2c":{"bus":1,"addr":72,"scale":2,"offset":1}}],"rules":[{"id":"r","when":{"input":"t","op":">","value":1},"then":[{"pwm":{"pin":"D9","duty":9}}],"else":[{"set":{"pin":"LED","level":"high"}}]}]}"#), &board).unwrap();
        assert_eq!(Image::from_store_json(&fan.to_store_json()).unwrap(), fan);
    }

    #[test]
    fn i2c_input_claims_the_bus() {
        let board = prior_uno_q();
        let s = sketch(
            r#"{"name":"fan","tick_ms":100,"inputs":[{"name":"t","i2c":{"bus":1,"addr":72,"scale":0.25}}],
               "rules":[{"id":"hot","when":{"input":"t","op":">","value":30},"then":[{"pwm":{"pin":"D9","duty":200}}],"else":[{"pwm":{"pin":"D9","duty":0}}]}]}"#,
        );
        let img = compile(&s, &board).unwrap();
        assert_eq!(img.claims().buses, vec![(Cap::I2c, 1)]);
        assert!(img.claims().caps.has(Cap::I2c) && img.claims().caps.has(Cap::Pwm));
        assert_eq!(img.claims().pwm, vec!["D9"]);
        let InputKind::I2c { scale, offset, .. } = img.table().inputs[0].kind else {
            panic!()
        };
        assert_eq!((scale, offset), (0.25, 0.0));
    }

    #[test]
    fn diagnostics_name_the_offence() {
        let board = prior_uno_q();
        let base = r#"{"name":"x","inputs":[{"name":"b","digital":{"pin":"D2"}}],"rules":[{"id":"r","when":{"input":"b","op":">","value":0},"then":[%ACT%]}]}"#;
        let cases: [(&str, &str); 9] = [
            (r#"{"set":{"pin":"D99","level":"high"}}"#, "pin_unknown"),
            (r#"{"pwm":{"pin":"D4","duty":10}}"#, "pin_fn"),
            (r#"{"set":{"pin":"D2","level":"high"}}"#, "pin_conflict"),
            (r#"{"pwm":{"pin":"D9","duty":300}}"#, "duty"),
            (r#"{"set":{"pin":"LED","level":"maybe"}}"#, "level"),
            (r#"{"pwm":{"pin":"D9"}}"#, "field"),
            (
                r#"{"set":{"pin":"LED","level":"high"},"pwm":{"pin":"D9","duty":1}}"#,
                "act",
            ),
            (r#"{"set":{"pin":"A0","level":"high"}}"#, "pin_fn"),
            (r#"{"toggle":{"pin":"LED"}}"#, "act"),
        ];
        for (act, code) in cases {
            let e = compile(&sketch(&base.replace("%ACT%", act)), &board).unwrap_err();
            assert_eq!(e.code, code, "{act}: {e}");
        }
        assert_eq!(compile(&sketch(&base.replace("%ACT%", r#"{"set":{"pin":"D99","level":"high"}}"#)), &board).unwrap_err().to_string(), "sketch: pin_unknown: D99 is not on the MCU header (STM32U585 pins: use labels like D2, A0, LED)");
        assert!(compile(
            &sketch(&base.replace("%ACT%", r#"{"pwm":{"pin":"D4","duty":10}}"#)),
            &board
        )
        .unwrap_err()
        .to_string()
        .contains("cannot do PWM; it is only digital_in/digital_out"));
    }

    #[test]
    fn structure_is_checked() {
        let board = prior_uno_q();
        let good = button_led();
        let mut s = good.clone();
        s.set_in_place("tick_ms", Json::i(1));
        assert_eq!(compile(&s, &board).unwrap_err().code, "tick_ms");
        s = good.clone();
        s.set_in_place("name", Json::s("Bad Name"));
        assert_eq!(compile(&s, &board).unwrap_err().code, "name");
        s = good.clone();
        s.set_in_place("rules", Json::arr(vec![]));
        assert_eq!(compile(&s, &board).unwrap_err().code, "rules");
        s = good.clone();
        s.get_mut_rules()["when"]["input"] = Json::s("ghost");
        assert_eq!(compile(&s, &board).unwrap_err().code, "input_unknown");
        s = good.clone();
        s.get_mut_rules()["when"]["op"] = Json::s("~");
        assert_eq!(compile(&s, &board).unwrap_err().code, "op");
        s = good.clone();
        s.get_mut_rules()["when"] =
            Json::obj(vec![("input", Json::s("btn")), ("op", Json::s(">"))]);
        assert_eq!(compile(&s, &board).unwrap_err().code, "value");
        s = good.clone();
        s.get_mut_rules()["then"] = Json::arr(vec![]);
        s.get_mut_rules().set_in_place("else", Json::Null);
        assert_eq!(compile(&s, &board).unwrap_err().code, "rule_empty");
        s = good.clone();
        s.get_mut_rules().set_in_place("else", Json::i(7));
        assert_eq!(compile(&s, &board).unwrap_err().code, "acts");
        s = good.clone();
        s.get_mut_rules().set_in_place("when", Json::Null);
        assert_eq!(compile(&s, &board).unwrap_err().code, "field");
        s = good.clone();
        s.get_mut_rules()
            .as_obj_mut()
            .unwrap()
            .retain(|(k, _)| k != "when");
        assert_eq!(compile(&s, &board).unwrap_err().code, "rule_when");
        s = good.clone();
        s["inputs"][0]["digital"] = Json::obj(vec![("pin", Json::s("D2")), ("addr", Json::i(5))]);
        s["inputs"][0].set_in_place(
            "i2c",
            Json::obj(vec![("bus", Json::i(1)), ("addr", Json::i(72))]),
        );
        assert_eq!(compile(&s, &board).unwrap_err().code, "input_kind");
        s = good.clone();
        s.set_in_place(
            "inputs",
            Json::arr(vec![Json::obj(vec![
                ("name", Json::s("b")),
                (
                    "i2c",
                    Json::obj(vec![("bus", Json::i(7)), ("addr", Json::i(72))]),
                ),
            ])]),
        );
        assert_eq!(compile(&s, &board).unwrap_err().code, "bus_unknown");
        s["inputs"][0]["i2c"] = Json::obj(vec![("bus", Json::i(1)), ("addr", Json::i(200))]);
        assert_eq!(compile(&s, &board).unwrap_err().code, "i2c_addr");
        s["inputs"][0]["i2c"] = Json::obj(vec![
            ("bus", Json::i(1)),
            ("addr", Json::i(72)),
            ("scale", Json::n(0.0)),
        ]);
        assert_eq!(compile(&s, &board).unwrap_err().code, "i2c_scale");
        s = good.clone();
        s["inputs"][0].set_in_place(
            "i2c",
            Json::obj(vec![("bus", Json::i(1)), ("addr", Json::i(72))]),
        );
        assert_eq!(compile(&s, &board).unwrap_err().code, "input_kind");
        s = good.clone();
        let dup = s["inputs"][0].clone();
        s["inputs"].as_arr_mut().unwrap().push(dup);
        assert_eq!(compile(&s, &board).unwrap_err().code, "input_dup");
        s["inputs"].as_arr_mut().unwrap().pop();
        s["inputs"][0]["name"] = Json::s("b");
        s["inputs"][0]["digital"]["pin"] = Json::s("D3");
        s["rules"][0]["when"]["input"] = Json::s("b");
        assert!(
            compile(&s, &board).is_ok(),
            "renaming to the same name and moving a pin is legal"
        );
        s = good.clone();
        s["inputs"][0]["name"] = Json::s("Upper");
        assert_eq!(compile(&s, &board).unwrap_err().code, "input_name");
        s = good.clone();
        s["inputs"][0]["name"] = Json::Null;
        assert_eq!(compile(&s, &board).unwrap_err().code, "input_name");
        s = good.clone();
        s["inputs"][0]
            .as_obj_mut()
            .unwrap()
            .retain(|(k, _)| k == "name");
        assert_eq!(compile(&s, &board).unwrap_err().code, "input_kind");
        s = good.clone();
        s.set_in_place("inputs", Json::arr(vec![]));
        assert_eq!(compile(&s, &board).unwrap_err().code, "inputs");
        s.set_in_place("inputs", Json::Null);
        assert_eq!(compile(&s, &board).unwrap_err().code, "inputs");
        s = good.clone();
        s.set_in_place("name", Json::Null);
        assert_eq!(compile(&s, &board).unwrap_err().code, "name");
        s.set_in_place("rules", Json::i(3));
        s.set_in_place("name", Json::s("x"));
        assert_eq!(compile(&s, &board).unwrap_err().code, "rules");
        s = good.clone();
        s["rules"][0]["id"] = Json::s("Bad Id");
        assert_eq!(compile(&s, &board).unwrap_err().code, "rule_id");
        s["rules"][0]["id"] = Json::i(1);
        assert_eq!(compile(&s, &board).unwrap_err().code, "rule_id");
        s = good.clone();
        let r = s["rules"][0].clone();
        s["rules"].as_arr_mut().unwrap().push(r);
        assert_eq!(compile(&s, &board).unwrap_err().code, "rule_dup");
        s = good.clone();
        s["rules"][0]["then"][0].as_obj_mut().unwrap().clear();
        assert_eq!(compile(&s, &board).unwrap_err().code, "act");
        s["rules"][0]["then"][0] =
            Json::obj(vec![("set", Json::obj(vec![("level", Json::s("high"))]))]);
        assert_eq!(compile(&s, &board).unwrap_err().code, "field");
        s["rules"][0]["then"] = Json::i(1);
        assert_eq!(compile(&s, &board).unwrap_err().code, "acts");
        s["rules"][0]["then"] = Json::arr(vec![Json::obj(vec![(
            "pwm",
            Json::obj(vec![("pin", Json::s("D9")), ("duty", Json::s("x"))]),
        )])]);
        assert_eq!(compile(&s, &board).unwrap_err().code, "field");
        s["rules"][0]["then"] = Json::arr(vec![Json::obj(vec![(
            "pwm",
            Json::obj(vec![("pin", Json::s("D9")), ("duty", Json::n(-1.0))]),
        )])]);
        assert_eq!(compile(&s, &board).unwrap_err().code, "field");
        let too_many: Vec<Json> = (0..9)
            .map(|_| {
                Json::obj(vec![(
                    "set",
                    Json::obj(vec![("pin", Json::s("LED")), ("level", Json::s("high"))]),
                )])
            })
            .collect();
        s["rules"][0]["then"] = Json::arr(too_many);
        assert_eq!(compile(&s, &board).unwrap_err().code, "acts");
        for k in ["name", "inputs", "rules"] {
            let mut t = good.clone();
            t.as_obj_mut().unwrap().retain(|(key, _)| key != k);
            assert_eq!(compile(&t, &board).unwrap_err().code, k, "missing {k}");
        }
        let mut unnamed = good.clone();
        unnamed["rules"][0]
            .as_obj_mut()
            .unwrap()
            .retain(|(k, _)| k != "id");
        assert_eq!(compile(&unnamed, &board).unwrap_err().code, "rule_id");
        let mut noname = good.clone();
        noname["inputs"][0]
            .as_obj_mut()
            .unwrap()
            .retain(|(k, _)| k != "name");
        assert_eq!(compile(&noname, &board).unwrap_err().code, "input_name");
        assert_eq!(
            compile(&good, &qroom_core::board::BoardProfile::unknown("x86_64"))
                .unwrap_err()
                .code,
            "no_mcu"
        );
        assert_eq!(
            CompileError {
                code: "x",
                detail: "y".into()
            }
            .to_json()
            .to_string(),
            r#"{"code":"x","message":"sketch: x: y"}"#
        );
    }

    trait GetMut {
        fn get_mut_rules(&mut self) -> &mut Json;
    }

    impl GetMut for Json {
        fn get_mut_rules(&mut self) -> &mut Json {
            &mut self["rules"][0]
        }
    }

    #[test]
    fn evaluate_applies_rules_in_order() {
        let board = prior_uno_q();
        let s = sketch(
            r#"{"name":"t","inputs":[{"name":"b","digital":{"pin":"D2"}},{"name":"x","digital":{"pin":"D3"}}],
               "rules":[{"id":"a","when":{"input":"b","op":"rise"},"then":[{"set":{"pin":"LED","level":"high"}}]},
                        {"id":"c","when":{"input":"x","op":"==","value":1},"then":[{"set":{"pin":"LED","level":"low"}}],"else":[{"set":{"pin":"LED","level":"high"}}]}]}"#,
        );
        let t = compile(&s, &board).unwrap().table().clone();
        let mut prev = vec![0.0, 0.0];
        let acts = t.evaluate(&mut prev, &[0.0, 0.0]);
        let led = |l: Level| Act::Set {
            pin: "LED".to_string(),
            level: l,
        };
        assert_eq!(acts, vec![led(Level::High)]);
        let acts = t.evaluate(&mut prev, &[1.0, 0.0]);
        assert_eq!(acts, vec![led(Level::High), led(Level::High)]);
        let acts = t.evaluate(&mut prev, &[1.0, 0.0]);
        assert_eq!(acts, vec![led(Level::High)]);
        let acts = t.evaluate(&mut prev, &[1.0, 1.0]);
        assert_eq!(acts, vec![led(Level::Low)]);
        assert_eq!(prev, vec![1.0, 1.0]);
        for (op, a, p, v, want) in [
            (Op::Gt, 2.0, 0.0, 1.0, true),
            (Op::Ge, 1.0, 0.0, 1.0, true),
            (Op::Lt, 0.0, 2.0, 1.0, true),
            (Op::Le, 1.0, 0.0, 1.0, true),
            (Op::Eq, 1.0, 0.0, 1.0, true),
            (Op::Ne, 2.0, 0.0, 1.0, true),
            (Op::Rise, 1.0, 0.0, 0.0, true),
            (Op::Fall, 0.0, 1.0, 0.0, true),
            (Op::Gt, 1.0, 0.0, 1.0, false),
        ] {
            assert_eq!(op.holds(a, p, v), want, "{op:?}");
        }
        assert!(Op::Gt.needs_value() && !Op::Rise.needs_value());
    }
}
