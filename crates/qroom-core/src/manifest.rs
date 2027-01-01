//! An app's manifest: what the app claims to need, and the rule the kernel
//! lives by — *an app cannot claim hardware the board does not have.*
//!
//! A manifest is validated on its own ([`Manifest::validate`]) before it is
//! ever compared with a board ([`Manifest::fit`]). Validation is about
//! internal consistency (ids, budgets, health checks, widget arguments);
//! fit is about the machine.

use std::collections::BTreeSet;
use std::fmt;

use crate::board::{BoardProfile, Level};
use crate::cap::{Cap, Caps};
use crate::json::{Json, JsonError};

/// Longest an app id may be.
pub const APP_ID_MAX: usize = 16;

/// A part of an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Component {
    /// A panel in the room page, built from widgets that call kernel
    /// primitives. Declarative: no arbitrary code runs on the MPU.
    Ui,
    /// A sketch compiled to a rule table, running on the MCU.
    Mcu,
    /// A model bundle.
    Model {
        /// Bundle name.
        name: String,
        /// Bundle size in MB.
        mb: u32,
    },
}

impl Component {
    /// Wire name.
    pub fn name(&self) -> &'static str {
        match self {
            Component::Ui => "ui",
            Component::Mcu => "mcu",
            Component::Model { .. } => "model",
        }
    }
}

/// What a widget looks like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidgetKind {
    /// A button that fires its action when pressed.
    Button,
    /// A switch that writes one of two levels.
    Toggle,
    /// A bar for a reading between `min` and `max`.
    Gauge,
    /// The latest reading, as text.
    Value,
}

impl WidgetKind {
    /// Wire name.
    pub fn name(self) -> &'static str {
        match self {
            WidgetKind::Button => "button",
            WidgetKind::Toggle => "toggle",
            WidgetKind::Gauge => "gauge",
            WidgetKind::Value => "value",
        }
    }

    /// Parse a wire name.
    pub fn parse(s: &str) -> Option<WidgetKind> {
        match s {
            "button" => Some(WidgetKind::Button),
            "toggle" => Some(WidgetKind::Toggle),
            "gauge" => Some(WidgetKind::Gauge),
            "value" => Some(WidgetKind::Value),
            _ => None,
        }
    }
}

/// One widget of a UI panel.
#[derive(Debug, Clone, PartialEq)]
pub struct Widget {
    /// Presentation.
    pub kind: WidgetKind,
    /// Text shown.
    pub label: String,
    /// Kernel primitive the widget calls (`hal.write`, `sensor.read`, ...).
    pub action: String,
    /// Arguments for the action; also `min`/`max` for gauges.
    pub args: Json,
}

/// One thing a hardware-in-the-loop test does.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Drive an input pin (a button press, in simulation).
    Set {
        /// Pin label.
        pin: String,
        /// Level to drive.
        level: Level,
    },
    /// Wait before the next step.
    Wait {
        /// Milliseconds.
        ms: u32,
    },
    /// Fail unless `pin` reads `level` within `within_ms`.
    Expect {
        /// Pin label.
        pin: String,
        /// Level required.
        level: Level,
        /// Deadline in milliseconds.
        within_ms: u32,
    },
    /// Fail unless the PWM duty on `pin` is within `±within` of the target duty
    /// given in the manifest as `duty`.
    ExpectPwm {
        /// Pin label.
        pin: String,
        /// Target duty, 0..=255.
        duty: u8,
        /// Tolerance.
        within: u8,
    },
    /// Make the simulated I²C sensor at `bus`/`addr` read `c` °C.
    Sensor {
        /// Bus unit.
        bus: u8,
        /// Device address.
        addr: u8,
        /// Temperature in °C.
        c: f64,
    },
}

impl Step {
    /// Pins this step touches.
    pub fn pins(&self) -> Vec<&str> {
        match self {
            Step::Set { pin, .. } | Step::Expect { pin, .. } | Step::ExpectPwm { pin, .. } => {
                vec![pin.as_str()]
            }
            Step::Wait { .. } | Step::Sensor { .. } => vec![],
        }
    }
}

/// A named sequence of steps.
#[derive(Debug, Clone, PartialEq)]
pub struct TestCase {
    /// Name, unique within a manifest.
    pub name: String,
    /// Steps, at least one.
    pub steps: Vec<Step>,
}

/// How the kernel decides a staged app is healthy, written before deploy.
#[derive(Debug, Clone, PartialEq)]
pub struct Health {
    /// Settling time after boot, before tests run.
    pub settle_ms: u32,
    /// The sketch must advance its tick at least this often.
    pub heartbeat_ms: u32,
    /// After promotion, a silent sketch for this long is rolled back.
    pub watchdog_ms: u32,
    /// The tests; all must pass.
    pub tests: Vec<TestCase>,
}

/// The app manifest.
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    /// Short id: `[a-z0-9-_]`, at most [`APP_ID_MAX`] characters.
    pub app: String,
    /// Version string.
    pub version: String,
    /// Human title.
    pub title: String,
    /// Components, each at most once.
    pub components: Vec<Component>,
    /// Capabilities the app needs.
    pub needs: Caps,
    /// RAM it will take on the MPU in MB.
    pub ram_mb: u32,
    /// Storage it will take in MB.
    pub storage_mb: u32,
    /// Flash its sketch image takes in kB (must be stated, and not less than
    /// the compiled image).
    pub flash_kb: u32,
    /// Health checks; required with an MCU component.
    pub health: Option<Health>,
    /// Widgets; required with a UI component.
    pub ui: Vec<Widget>,
}

/// Why a manifest was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestError {
    /// Malformed JSON, or a field of the wrong type.
    Json(String),
    /// A rule of the contract, by code.
    Rule {
        /// Short code, e.g. `app_id`.
        code: &'static str,
        /// What is wrong.
        detail: String,
    },
}

impl From<JsonError> for ManifestError {
    fn from(e: JsonError) -> Self {
        ManifestError::Json(e.to_string())
    }
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ManifestError::Json(e) => write!(f, "manifest: not JSON-shaped: {e}"),
            ManifestError::Rule { code, detail } => write!(f, "manifest: {code}: {detail}"),
        }
    }
}

impl std::error::Error for ManifestError {}

fn rule(code: &'static str, detail: impl Into<String>) -> ManifestError {
    ManifestError::Rule {
        code,
        detail: detail.into(),
    }
}

fn need<'a, T>(
    v: &'a Json,
    key: &str,
    f: impl Fn(&'a Json) -> Option<T>,
) -> Result<T, ManifestError> {
    match v.get(key) {
        Some(x) => {
            f(x).ok_or_else(|| ManifestError::Json(format!("field {key:?} has the wrong type")))
        }
        None => Err(ManifestError::Json(format!("field {key:?} is missing"))),
    }
}

const PRIMITIVES: [&str; 5] = [
    "hal.write",
    "hal.toggle",
    "hal.read",
    "sensor.read",
    "vitality.read",
];

impl Manifest {
    /// Parse a manifest document.
    pub fn from_json(v: &Json) -> Result<Manifest, ManifestError> {
        let app = need(v, "app", |x| x.as_str())?.to_string();
        let version = need(v, "version", |x| x.as_str())?.to_string();
        let needs = need(v, "needs", Caps::from_json)?;
        let mut components: Vec<Component> = Vec::new();
        for c in need(v, "components", |x| x.as_arr())? {
            let comp = match c {
                Json::Str(s) if s == "ui" => Component::Ui,
                Json::Str(s) if s == "mcu" => Component::Mcu,
                Json::Obj(_) => {
                    let m = c.get("model").ok_or_else(|| {
                        ManifestError::Json("component object must be {\"model\":{..}}".into())
                    })?;
                    Component::Model {
                        name: need(m, "name", |x| x.as_str())?.to_string(),
                        mb: need(m, "mb", |x| x.as_u32())?,
                    }
                }
                _ => {
                    return Err(ManifestError::Json(
                        "component must be \"ui\", \"mcu\" or {\"model\":{..}}".into(),
                    ))
                }
            };
            if components.iter().any(|x| x.name() == comp.name()) {
                return Err(rule(
                    "component_dup",
                    format!("component {} listed twice", comp.name()),
                ));
            }
            components.push(comp);
        }
        let health = match v.get("health") {
            Some(h) if !h.is_null() => Some(Health::from_json(h)?),
            _ => None,
        };
        let mut ui: Vec<Widget> = Vec::new();
        if let Some(items) = v.list("ui") {
            for w in items {
                ui.push(Widget {
                    kind: need(w, "kind", |x| x.as_str().and_then(WidgetKind::parse))?,
                    label: need(w, "label", |x| x.as_str())?.to_string(),
                    action: need(w, "action", |x| x.as_str())?.to_string(),
                    args: w.get("args").cloned().unwrap_or(Json::obj(vec![])),
                });
            }
        }
        Ok(Manifest {
            app,
            version,
            title: v.str("title").unwrap_or_default().to_string(),
            components,
            needs,
            ram_mb: v.uint("ram_mb").unwrap_or(0),
            storage_mb: v.uint("storage_mb").unwrap_or(0),
            flash_kb: v.uint("flash_kb").unwrap_or(0),
            health,
            ui,
        })
    }

    /// Serialize.
    pub fn to_json(&self) -> Json {
        let mut v = Json::obj(vec![
            ("app", Json::s(self.app.clone())),
            ("version", Json::s(self.version.clone())),
            ("title", Json::s(self.title.clone())),
            (
                "components",
                Json::arr(
                    self.components
                        .iter()
                        .map(|c| match c {
                            Component::Ui => Json::s("ui"),
                            Component::Mcu => Json::s("mcu"),
                            Component::Model { name, mb } => Json::obj(vec![(
                                "model",
                                Json::obj(vec![
                                    ("name", Json::s(name.clone())),
                                    ("mb", Json::i(*mb as i64)),
                                ]),
                            )]),
                        })
                        .collect(),
                ),
            ),
            ("needs", self.needs.to_json()),
            ("ram_mb", Json::i(self.ram_mb as i64)),
            ("storage_mb", Json::i(self.storage_mb as i64)),
            ("flash_kb", Json::i(self.flash_kb as i64)),
        ]);
        v.set_in_place(
            "health",
            self.health.as_ref().map_or(Json::Null, Health::to_json),
        );
        if !self.ui.is_empty() {
            v.set_in_place(
                "ui",
                Json::arr(self.ui.iter().map(widget_to_json).collect()),
            );
        }
        v
    }

    /// Whether the manifest has the given component.
    pub fn has(&self, want: &Component) -> bool {
        self.components.iter().any(|c| c.name() == want.name())
    }

    /// Every pin a health test or widget references.
    pub fn pins(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        if let Some(h) = &self.health {
            for t in &h.tests {
                for s in &t.steps {
                    for p in s.pins() {
                        out.insert(p.to_string());
                    }
                }
            }
        }
        for w in &self.ui {
            if let Some(p) = w.args.str("pin") {
                out.insert(p.to_string());
            }
        }
        out
    }

    /// Check the manifest against the contract itself: ids, budgets, health,
    /// widget arguments. The board is not involved.
    pub fn validate(&self) -> Result<(), ManifestError> {
        if self.app.is_empty()
            || self.app.len() > APP_ID_MAX
            || !self
                .app
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        {
            return Err(rule(
                "app_id",
                format!(
                    "must be 1..={APP_ID_MAX} chars of [a-z0-9-_], got {:?}",
                    self.app
                ),
            ));
        }
        if self.version.is_empty()
            || self.version.len() > 32
            || !self
                .version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-_+".contains(&b))
        {
            return Err(rule(
                "version",
                format!(
                    "must be 1..=32 chars of [A-Za-z0-9.-_+], got {:?}",
                    self.version
                ),
            ));
        }
        if self.title.chars().count() > 64 {
            return Err(rule("title", "must be at most 64 characters"));
        }
        if self.components.is_empty() {
            return Err(rule("components", "an app has at least one component"));
        }
        if self.has(&Component::Mcu) {
            if !self.needs.has(Cap::RtosSketch) {
                return Err(rule(
                    "needs_rtos",
                    "an app with an MCU component must declare the rtos_sketch capability",
                ));
            }
            if self.flash_kb == 0 {
                return Err(rule(
                    "flash_claim",
                    "an app with an MCU component must state the kB of flash its image takes",
                ));
            }
            let h = self.health.as_ref().ok_or_else(|| {
                rule(
                    "health",
                    "an app with an MCU component must define health checks before deploy",
                )
            })?;
            self.validate_health(h)?;
        }
        if let Some(Component::Model { name, mb }) = self
            .components
            .iter()
            .find(|c| matches!(c, Component::Model { .. }))
        {
            if !self.needs.has(Cap::LocalModel) {
                return Err(rule(
                    "needs_model",
                    "a model component must declare the local_model capability",
                ));
            }
            if name.is_empty() || *mb == 0 {
                return Err(rule(
                    "model_bundle",
                    "a model component needs a name and a size",
                ));
            }
            if *mb > self.storage_mb {
                return Err(rule(
                    "storage_claim",
                    format!(
                        "model bundle is {mb} MB but the app claims {mb2} MB of storage",
                        mb2 = self.storage_mb
                    ),
                ));
            }
        }
        if self.has(&Component::Ui) {
            self.validate_ui()?;
        }
        if !self.has(&Component::Ui) && !self.ui.is_empty() {
            return Err(rule(
                "widgets_without_ui",
                "widgets are listed but there is no ui component",
            ));
        }
        Ok(())
    }

    fn validate_health(&self, h: &Health) -> Result<(), ManifestError> {
        if h.heartbeat_ms == 0
            || h.watchdog_ms < h.heartbeat_ms
            || h.settle_ms > 60_000
            || h.watchdog_ms > 86_400_000
        {
            return Err(rule("health_window", "need heartbeat_ms >= 1, watchdog_ms >= heartbeat_ms, settle_ms <= 60000, watchdog_ms <= 86400000"));
        }
        if h.tests.is_empty() || h.tests.len() > 64 {
            return Err(rule("health_tests", "need between 1 and 64 test cases"));
        }
        let mut names = BTreeSet::new();
        for t in &h.tests {
            if t.name.is_empty() || t.name.chars().count() > 64 || !names.insert(t.name.clone()) {
                return Err(rule(
                    "test_name",
                    format!(
                        "test names must be 1..=64 chars and unique, got {:?}",
                        t.name
                    ),
                ));
            }
            if t.steps.is_empty() || t.steps.len() > 64 {
                return Err(rule(
                    "test_steps",
                    format!("test {:?} needs 1..=64 steps", t.name),
                ));
            }
            for s in &t.steps {
                match s {
                    Step::Set { pin, .. }
                    | Step::Expect { pin, .. }
                    | Step::ExpectPwm { pin, .. }
                        if pin.is_empty() =>
                    {
                        return Err(rule(
                            "test_pin",
                            format!("test {:?} names an empty pin", t.name),
                        ));
                    }
                    Step::Wait { ms } if *ms > 60_000 => {
                        return Err(rule(
                            "test_wait",
                            format!("test {:?} waits more than 60000 ms in one step", t.name),
                        ))
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn validate_ui(&self) -> Result<(), ManifestError> {
        if self.ui.is_empty() || self.ui.len() > 32 {
            return Err(rule(
                "widgets",
                "a UI component needs between 1 and 32 widgets",
            ));
        }
        for w in &self.ui {
            if w.label.is_empty() || w.label.chars().count() > 64 {
                return Err(rule(
                    "widget_label",
                    "widget labels must be 1..=64 characters",
                ));
            }
            if !PRIMITIVES.contains(&w.action.as_str()) {
                return Err(rule(
                    "widget_action",
                    format!(
                        "widget {:?} calls {:?}, which is not a kernel primitive",
                        w.label, w.action
                    ),
                ));
            }
            match w.action.as_str() {
                "hal.write" | "hal.toggle" => {
                    if w.args.str("pin").filter(|p| !p.is_empty()).is_none() {
                        return Err(rule(
                            "widget_args",
                            format!("widget {:?}: hal.write needs a pin", w.label),
                        ));
                    }
                    if w.kind == WidgetKind::Button
                        && w.action == "hal.write"
                        && w.args.str("level").and_then(Level::parse).is_none()
                    {
                        return Err(rule(
                            "widget_args",
                            format!("widget {:?}: hal.write needs level low|high|float", w.label),
                        ));
                    }
                    if !self.needs.has(Cap::GpioWrite) {
                        return Err(rule(
                            "needs_gpio_write",
                            format!(
                                "widget {:?} writes a pin but gpio_write is not declared",
                                w.label
                            ),
                        ));
                    }
                }
                "hal.read" => {
                    if w.args.str("pin").filter(|p| !p.is_empty()).is_none() {
                        return Err(rule(
                            "widget_args",
                            format!("widget {:?}: hal.read needs a pin", w.label),
                        ));
                    }
                    if !self.needs.has(Cap::GpioRead) {
                        return Err(rule(
                            "needs_gpio_read",
                            format!(
                                "widget {:?} reads a pin but gpio_read is not declared",
                                w.label
                            ),
                        ));
                    }
                }
                "sensor.read" => {
                    if w.args.uint("bus").is_none() || w.args.uint("addr").is_none() {
                        return Err(rule(
                            "widget_args",
                            format!("widget {:?}: sensor.read needs bus and addr", w.label),
                        ));
                    }
                    if !self.needs.has(Cap::I2c) {
                        return Err(rule(
                            "needs_i2c",
                            format!(
                                "widget {:?} reads a sensor but i2c is not declared",
                                w.label
                            ),
                        ));
                    }
                }
                _ => {}
            }
            if w.kind == WidgetKind::Gauge
                && (w.args.num("min").is_none() || w.args.num("max").is_none())
            {
                return Err(rule(
                    "widget_args",
                    format!("gauge {:?} needs min and max", w.label),
                ));
            }
        }
        Ok(())
    }

    /// Check the manifest against a board: capabilities, budgets, pins.
    pub fn fit(&self, board: &BoardProfile) -> FitReport {
        let mut r = FitReport::default();
        for c in board.caps.missing(&self.needs) {
            r.issue("cap_missing", format!("{c} is not on {}", board.model));
        }
        if let Some(have) = board.ram_mb {
            if self.ram_mb > have {
                r.issue(
                    "ram_over",
                    format!("app takes {} MB, board has {have} MB", self.ram_mb),
                );
            }
        }
        if let Some(have) = board.storage_mb {
            if self.storage_mb > have {
                r.issue(
                    "storage_over",
                    format!("app takes {} MB, board has {have} MB", self.storage_mb),
                );
            }
        }
        if let (Some(mcu), true) = (&board.mcu, self.has(&Component::Mcu)) {
            if self.flash_kb > mcu.flash_kb {
                r.issue(
                    "flash_over",
                    format!(
                        "sketch claims {} kB, MCU has {} kB",
                        self.flash_kb, mcu.flash_kb
                    ),
                );
            }
        }
        for pin in self.pins() {
            match board.mcu.as_ref().and_then(|m| m.pin(&pin)) {
                Some(_) => r.pins.push(pin),
                None => r.issue(
                    "pin_unknown",
                    format!("{pin} is not on the MCU header of {}", board.model),
                ),
            }
        }
        r
    }
}

fn widget_to_json(w: &Widget) -> Json {
    let mut v = Json::obj(vec![
        ("kind", Json::s(w.kind.name())),
        ("label", Json::s(w.label.clone())),
        ("action", Json::s(w.action.clone())),
    ]);
    if !w.args.as_obj().map(|o| o.is_empty()).unwrap_or(false) {
        v.set_in_place("args", w.args.clone());
    }
    v
}

impl Health {
    fn from_json(v: &Json) -> Result<Health, ManifestError> {
        let mut tests = Vec::new();
        for t in need(v, "tests", |x| x.as_arr())? {
            let mut steps = Vec::new();
            for s in need(t, "steps", |x| x.as_arr())? {
                steps.push(step_from_json(s)?);
            }
            tests.push(TestCase {
                name: need(t, "name", |x| x.as_str())?.to_string(),
                steps,
            });
        }
        Ok(Health {
            settle_ms: v.uint("settle_ms").unwrap_or(250),
            heartbeat_ms: need(v, "heartbeat_ms", |x| x.as_u32())?,
            watchdog_ms: need(v, "watchdog_ms", |x| x.as_u32())?,
            tests,
        })
    }

    fn to_json(&self) -> Json {
        Json::obj(vec![
            ("settle_ms", Json::i(self.settle_ms as i64)),
            ("heartbeat_ms", Json::i(self.heartbeat_ms as i64)),
            ("watchdog_ms", Json::i(self.watchdog_ms as i64)),
            (
                "tests",
                Json::arr(
                    self.tests
                        .iter()
                        .map(|t| {
                            Json::obj(vec![
                                ("name", Json::s(t.name.clone())),
                                (
                                    "steps",
                                    Json::arr(t.steps.iter().map(step_to_json).collect()),
                                ),
                            ])
                        })
                        .collect(),
                ),
            ),
        ])
    }
}

fn step_to_json(s: &Step) -> Json {
    match s {
        Step::Set { pin, level } => Json::obj(vec![(
            "set",
            Json::obj(vec![
                ("pin", Json::s(pin.clone())),
                ("level", Json::s(level.name())),
            ]),
        )]),
        Step::Wait { ms } => {
            Json::obj(vec![("wait", Json::obj(vec![("ms", Json::i(*ms as i64))]))])
        }
        Step::Expect {
            pin,
            level,
            within_ms,
        } => Json::obj(vec![(
            "expect",
            Json::obj(vec![
                ("pin", Json::s(pin.clone())),
                ("level", Json::s(level.name())),
                ("within_ms", Json::i(*within_ms as i64)),
            ]),
        )]),
        Step::ExpectPwm { pin, duty, within } => Json::obj(vec![(
            "expect_pwm",
            Json::obj(vec![
                ("pin", Json::s(pin.clone())),
                ("duty", Json::i(*duty as i64)),
                ("within", Json::i(*within as i64)),
            ]),
        )]),
        Step::Sensor { bus, addr, c } => Json::obj(vec![(
            "sensor",
            Json::obj(vec![
                ("bus", Json::i(*bus as i64)),
                ("addr", Json::i(*addr as i64)),
                ("c", Json::n(*c)),
            ]),
        )]),
    }
}

fn step_from_json(s: &Json) -> Result<Step, ManifestError> {
    let pairs = s
        .as_obj()
        .ok_or_else(|| ManifestError::Json("step must be an object".into()))?;
    if pairs.len() != 1 {
        return Err(ManifestError::Json(
            "a step has exactly one operation".into(),
        ));
    }
    let (op, a) = &pairs[0];
    Ok(match op.as_str() {
        "set" => Step::Set {
            pin: need(a, "pin", |x| x.as_str())?.to_string(),
            level: need(a, "level", |x| x.as_str().and_then(Level::parse))?,
        },
        "wait" => Step::Wait {
            ms: need(a, "ms", |x| x.as_u32())?,
        },
        "expect" => Step::Expect {
            pin: need(a, "pin", |x| x.as_str())?.to_string(),
            level: need(a, "level", |x| x.as_str().and_then(Level::parse))?,
            within_ms: need(a, "within_ms", |x| x.as_u32())?,
        },
        "expect_pwm" => Step::ExpectPwm {
            pin: need(a, "pin", |x| x.as_str())?.to_string(),
            duty: need(a, "duty", |x| x.as_u32()).map(|d| d as u8)?,
            within: need(a, "within", |x| x.as_u32()).map(|d| d as u8)?,
        },
        "sensor" => Step::Sensor {
            bus: need(a, "bus", |x| x.as_u32()).map(|b| b as u8)?,
            addr: need(a, "addr", |x| x.as_u32()).map(|b| b as u8)?,
            c: need(a, "c", |x| x.as_f64())?,
        },
        _ => return Err(ManifestError::Json(format!("unknown step {op:?}"))),
    })
}

impl std::fmt::Display for Manifest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_json().to_string())
    }
}

/// The verdict of [`Manifest::fit`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FitReport {
    /// Pins the app uses that the board does have, in order.
    pub pins: Vec<String>,
    issues: Vec<(&'static str, String)>,
}

impl FitReport {
    fn issue(&mut self, code: &'static str, detail: String) {
        self.issues.push((code, detail));
    }

    /// Whether the app fits.
    pub fn ok(&self) -> bool {
        self.issues.is_empty()
    }

    /// The problems found, as `(code, detail)`.
    pub fn issues(&self) -> &[(&'static str, String)] {
        &self.issues
    }

    /// The codes of the problems found.
    pub fn codes(&self) -> Vec<&'static str> {
        self.issues.iter().map(|(c, _)| *c).collect()
    }

    /// Serialize: `{"ok":bool,"pins":[..],"issues":[{"code","detail"}]}`.
    pub fn to_json(&self) -> Json {
        Json::obj(vec![
            ("ok", Json::Bool(self.ok())),
            (
                "pins",
                Json::arr(self.pins.iter().map(|p| Json::s(p.clone())).collect()),
            ),
            (
                "issues",
                Json::arr(
                    self.issues
                        .iter()
                        .map(|(c, d)| {
                            Json::obj(vec![("code", Json::s(*c)), ("detail", Json::s(d.clone()))])
                        })
                        .collect(),
                ),
            ),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{prior_uno_q, prior_ventuno_q, Source};

    fn mcu_manifest() -> Manifest {
        Manifest::from_json(
            &Json::parse(
                r#"{"app":"blink","version":"0.1.0","title":"Blink","components":["mcu"],"needs":["rtos_sketch","gpio_read","gpio_write"],
                "flash_kb":4,"ram_mb":0,"storage_mb":1,
                "health":{"settle_ms":100,"heartbeat_ms":500,"watchdog_ms":5000,"tests":[{"name":"button","steps":[
                  {"set":{"pin":"D2","level":"high"}},{"expect":{"pin":"LED","level":"high","within_ms":300}},{"set":{"pin":"D2","level":"low"}},
                  {"wait":{"ms":50}},{"expect":{"pin":"LED","level":"low","within_ms":300}}]}]}}"#,
            )
            .unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn a_sound_manifest_validates_and_fits() {
        let m = mcu_manifest();
        assert_eq!(m.validate(), Ok(()));
        let r = m.fit(&prior_uno_q());
        assert!(r.ok(), "{:?}", r.issues());
        assert_eq!(r.pins, vec!["D2", "LED"]);
        let back = Manifest::from_json(&Json::parse(&m.to_string()).unwrap()).unwrap();
        assert_eq!(back, m);
    }

    #[test]
    fn an_app_cannot_claim_what_the_board_lacks() {
        let mut m = mcu_manifest();
        m.needs.insert(Cap::CanFd);
        let r = m.fit(&prior_uno_q());
        assert_eq!(r.codes(), vec!["cap_missing"]);
        assert!(!r.ok());
        // VENTUNO Q runs Ubuntu, not Debian — and neither board has CAN-FD.
        m.needs = Caps::of(&[Cap::RtosSketch, Cap::Debian, Cap::CanFd]);
        assert_eq!(
            m.fit(&prior_ventuno_q()).codes(),
            vec!["cap_missing", "cap_missing"]
        );
        // Unknown RAM is not a refusal: unknown is not zero.
        m.needs = Caps::of(&[Cap::RtosSketch]);
        m.ram_mb = 9000;
        assert!(m.fit(&prior_uno_q()).ok());
        let mut board = prior_uno_q();
        board.ram_mb = Some(2048);
        assert_eq!(m.fit(&board).codes(), vec!["ram_over"]);
        m.ram_mb = 0;
        m.flash_kb = 4096;
        assert_eq!(m.fit(&board).codes(), vec!["flash_over"]);
        m.flash_kb = 4;
        let j = m.to_string();
        let mut pins = m.health.as_mut().unwrap().tests.clone();
        pins[0].steps.push(Step::Expect {
            pin: "D99".into(),
            level: Level::High,
            within_ms: 10,
        });
        m.health.as_mut().unwrap().tests = pins;
        assert_eq!(m.fit(&board).codes(), vec!["pin_unknown"]);
        assert!(!j.contains("ui"));
    }

    #[test]
    fn rules_are_enforced_locally() {
        let good = mcu_manifest();
        let mut m = good.clone();
        m.app = "Bad App".into();
        assert_eq!(
            m.validate().unwrap_err().to_string(),
            "manifest: app_id: must be 1..=16 chars of [a-z0-9-_], got \"Bad App\""
        );
        m = good.clone();
        m.needs = Caps::of(&[Cap::GpioRead]);
        assert_eq!(m.validate().unwrap_err().to_string(), "manifest: needs_rtos: an app with an MCU component must declare the rtos_sketch capability");
        m = good.clone();
        m.flash_kb = 0;
        assert_eq!(m.validate().unwrap_err().to_string(), "manifest: flash_claim: an app with an MCU component must state the kB of flash its image takes");
        m = good.clone();
        m.health = None;
        assert!(m
            .validate()
            .unwrap_err()
            .to_string()
            .contains("health checks before deploy"));
        m = good.clone();
        m.version = String::new();
        assert!(m.validate().unwrap_err().to_string().contains("version"));
        m = good.clone();
        m.components.clear();
        assert!(m.validate().is_err());
        m = good.clone();
        m.ui.push(Widget {
            kind: WidgetKind::Button,
            label: "x".into(),
            action: "hal.write".into(),
            args: Json::obj(vec![("pin", Json::s("D5")), ("level", Json::s("high"))]),
        });
        assert_eq!(
            m.validate().unwrap_err().to_string(),
            "manifest: widgets_without_ui: widgets are listed but there is no ui component"
        );
        m.components.push(Component::Ui);
        assert_eq!(m.validate(), Ok(()));
        m.ui[0].action = "shell.exec".into();
        assert!(m
            .validate()
            .unwrap_err()
            .to_string()
            .contains("not a kernel primitive"));
        m.ui[0].action = "hal.read".into();
        m.needs = Caps::of(&[Cap::RtosSketch, Cap::GpioWrite]);
        assert_eq!(
            m.validate().unwrap_err().to_string(),
            "manifest: needs_gpio_read: widget \"x\" reads a pin but gpio_read is not declared"
        );
        m.ui[0].action = "hal.write".into();
        m.ui[0].kind = WidgetKind::Toggle;
        m.ui[0].args = Json::obj(vec![("pin", Json::s("D5"))]);
        assert_eq!(m.validate(), Ok(()));
        m.ui[0].kind = WidgetKind::Button;
        assert!(m
            .validate()
            .unwrap_err()
            .to_string()
            .contains("needs level low|high|float"));
        m.ui[0].args = Json::obj(vec![("pin", Json::s("D5")), ("level", Json::s("high"))]);
        assert_eq!(m.validate(), Ok(()));
        m.ui[0].kind = WidgetKind::Gauge;
        assert!(m
            .validate()
            .unwrap_err()
            .to_string()
            .contains("needs min and max"));
        m.ui[0].kind = WidgetKind::Button;
        m.ui[0].action = "sensor.read".into();
        m.needs = Caps::of(&[Cap::RtosSketch, Cap::GpioWrite, Cap::I2c]);
        assert_eq!(
            m.validate().unwrap_err().to_string(),
            "manifest: widget_args: widget \"x\": sensor.read needs bus and addr"
        );
        m.ui[0].args = Json::obj(vec![("bus", Json::i(1)), ("addr", Json::i(72))]);
        m.needs = Caps::of(&[Cap::RtosSketch, Cap::GpioWrite]);
        assert_eq!(
            m.validate().unwrap_err().to_string(),
            "manifest: needs_i2c: widget \"x\" reads a sensor but i2c is not declared"
        );
        m.needs = Caps::of(&[Cap::RtosSketch, Cap::GpioWrite, Cap::I2c]);
        assert_eq!(m.validate(), Ok(()));
        let mut two = good.clone();
        two.components = vec![Component::Mcu, Component::Mcu];
        assert!(Manifest::from_json(&two.to_json())
            .unwrap_err()
            .to_string()
            .contains("twice"));
        assert_eq!(
            good.pins().into_iter().collect::<Vec<_>>(),
            vec!["D2", "LED"]
        );
        assert_eq!(
            Component::Model {
                name: "m".into(),
                mb: 1
            }
            .name(),
            "model"
        );
    }

    #[test]
    fn malformed_documents_are_named() {
        let e = Manifest::from_json(&Json::parse(r#"{"app":"x"}"#).unwrap()).unwrap_err();
        assert_eq!(
            e.to_string(),
            "manifest: not JSON-shaped: field \"version\" is missing"
        );
        let e =
            Manifest::from_json(&Json::parse(r#"{"app":"x","version":"1"}"#).unwrap()).unwrap_err();
        assert_eq!(
            e.to_string(),
            "manifest: not JSON-shaped: field \"needs\" is missing"
        );
        let e = Manifest::from_json(&Json::parse(r#"{"app":5}"#).unwrap()).unwrap_err();
        assert_eq!(
            e.to_string(),
            "manifest: not JSON-shaped: field \"app\" has the wrong type"
        );
        let e = Manifest::from_json(
            &Json::parse(r#"{"app":"x","version":"1","needs":[],"components":["gpu"]}"#).unwrap(),
        )
        .unwrap_err();
        assert!(e.to_string().contains("component must be"));
        let e = Manifest::from_json(
            &Json::parse(r#"{"app":"x","version":"1","needs":[],"components":["ui"],"health":7}"#)
                .unwrap(),
        )
        .unwrap_err();
        assert_eq!(
            e.to_string(),
            "manifest: not JSON-shaped: field \"tests\" is missing"
        );
        let e = Manifest::from_json(&Json::parse(r#"{"app":"x","version":"1","needs":["local_model"],"components":[{"name":"m","mb":1}]}"#).unwrap()).unwrap_err();
        assert!(e.to_string().contains("component object must be"));
        assert!(
            Manifest::from_json(&Json::parse(r#"{"app":"x","components":["ui"]}"#).unwrap())
                .is_err()
        );
        assert!(Manifest::from_json(
            &Json::parse(
                r#"{"app":"x","version":"1","components":["ui"],"needs":["can_fd","can_fd"]}"#
            )
            .unwrap()
        )
        .is_err());
    }

    #[test]
    fn unknown_board_refuses_every_claim() {
        let board = crate::board::BoardProfile::unknown("x86_64");
        assert_eq!(board.source, Source::Probed);
        let r = mcu_manifest().fit(&board);
        assert_eq!(
            r.codes(),
            vec![
                "cap_missing",
                "cap_missing",
                "cap_missing",
                "pin_unknown",
                "pin_unknown"
            ]
        );
        let mut free = mcu_manifest();
        free.needs = Caps::NONE;
        free.health = None;
        free.components = vec![Component::Model {
            name: "tiny".into(),
            mb: 4,
        }];
        free.storage_mb = 8;
        assert_eq!(
            free.validate().unwrap_err().to_string(),
            "manifest: needs_model: a model component must declare the local_model capability"
        );
        assert!(free
            .to_string()
            .contains("\"model\":{\"name\":\"tiny\",\"mb\":4}"));
    }

    #[test]
    fn step_json_round_trips() {
        let steps = [
            Step::Set {
                pin: "D2".into(),
                level: Level::High,
            },
            Step::Wait { ms: 500 },
            Step::Expect {
                pin: "LED".into(),
                level: Level::Low,
                within_ms: 300,
            },
            Step::ExpectPwm {
                pin: "D9".into(),
                duty: 128,
                within: 4,
            },
            Step::Sensor {
                bus: 1,
                addr: 72,
                c: 30.5,
            },
        ];
        for s in &steps {
            let back = step_from_json(&step_to_json(s)).unwrap();
            assert_eq!(back, s.clone());
        }
        assert_eq!(
            step_from_json(&Json::parse(r#"{"bogus":{}}"#).unwrap())
                .unwrap_err()
                .to_string(),
            "manifest: not JSON-shaped: unknown step \"bogus\""
        );
        assert_eq!(
            step_from_json(
                &Json::parse(r#"{"wait":{"ms":1},"set":{"pin":"D2","level":"high"}}"#).unwrap()
            )
            .unwrap_err()
            .to_string(),
            "manifest: not JSON-shaped: a step has exactly one operation"
        );
        assert!(step_from_json(&Json::parse(r#"[1]"#).unwrap()).is_err());
        assert_eq!(steps[0].pins(), vec!["D2"]);
        assert!(steps[1].pins().is_empty());
        let e = step_from_json(&Json::parse(r#"{"set":{"pin":"D2","level":"maybe"}}"#).unwrap())
            .unwrap_err();
        assert_eq!(
            e.to_string(),
            "manifest: not JSON-shaped: field \"level\" has the wrong type"
        );
    }
}
