//! The forge: the loop that makes an agent *learn the board* instead of
//! hallucinating it.
//!
//! ```text
//! read the machine → remember what worked → plan → generate → compile
//!      → stage → run on the MCU → promote or leave it → write a trace
//! ```
//!
//! Three rules make the loop honest. The agent writes against the Room
//! Device API (a sketch checked against the board profile), never against
//! registers. The acceptance tests are the operator's — the model cannot
//! write, weaken or replace them; the forge stamps them into the manifest.
//! And the verdict comes from the board: a build that compiles is nothing
//! until it survives its trial on the MCU.

use std::collections::VecDeque;

use qroom_core::cap::Caps;
use qroom_core::json::Json;
use qroom_core::manifest::{Component, Health, Manifest};
use qroom_core::time::Stamp;

use crate::experience::{Outcome, Recall, Trace};
use crate::kernel::Kernel;

/// A language model the forge may spend calls on.
pub trait Model {
    /// One completion. `system` is the contract; `user` is the situation.
    fn complete(&self, system: &str, user: &str) -> Result<String, ModelError>;
    /// Name for traces.
    fn name(&self) -> &str;
}

/// Why a model call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelError {
    /// Transport or service failure.
    Io(String),
    /// The model answered something unusable.
    BadReply(String),
}

impl std::fmt::Display for ModelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ModelError::Io(m) => write!(f, "model call failed: {m}"),
            ModelError::BadReply(m) => write!(f, "model reply unusable: {m}"),
        }
    }
}

type Script = (VecDeque<String>, Vec<(String, String)>);

/// A model that says exactly what a script told it to, and remembers what
/// it was asked. For tests, benches and offline demos.
pub struct ScriptedModel {
    name: String,
    inner: std::sync::Mutex<Script>,
}

impl std::fmt::Debug for ScriptedModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptedModel")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl ScriptedModel {
    /// A model that will answer with `replies`, in order.
    pub fn new(name: &str, replies: Vec<String>) -> ScriptedModel {
        ScriptedModel {
            name: name.into(),
            inner: std::sync::Mutex::new((replies.into(), Vec::new())),
        }
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Script> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// How many calls it has taken.
    pub fn asks(&self) -> usize {
        self.inner().1.len()
    }

    /// Whether any prompt so far contained `needle`.
    pub fn saw(&self, needle: &str) -> bool {
        self.inner()
            .1
            .iter()
            .any(|(s, u)| s.contains(needle) || u.contains(needle))
    }

    /// The latest user prompt.
    pub fn last_user(&self) -> Option<String> {
        self.inner().1.last().map(|(_, u)| u.clone())
    }

    /// Every `(system, user)` it was asked, in order.
    pub fn prompts(&self) -> Vec<(String, String)> {
        self.inner().1.clone()
    }
}

impl Model for ScriptedModel {
    fn complete(&self, system: &str, user: &str) -> Result<String, ModelError> {
        let mut inner = self.inner();
        inner.1.push((system.to_string(), user.to_string()));
        inner
            .0
            .pop_front()
            .ok_or_else(|| ModelError::Io(format!("{} has no more replies", self.name)))
    }

    fn name(&self) -> &str {
        &self.name
    }
}

/// What the operator asked for, with the tests the build must pass.
#[derive(Debug, Clone, PartialEq)]
pub struct ForgeTask {
    /// App id.
    pub app: String,
    /// Version to stamp.
    pub version: String,
    /// Title.
    pub title: String,
    /// The requirement, in plain words.
    pub brief: String,
    /// The acceptance tests. Set by the operator; never by the model.
    pub health: Health,
    /// RAM the app may claim (MB).
    pub ram_mb: u32,
    /// Storage the app may claim (MB).
    pub storage_mb: u32,
    /// Flash the image may take (kB); the manifest must state at least this.
    pub flash_kb: u32,
    /// Generate attempts before giving up (1..=8).
    pub max_attempts: u32,
}

/// Most attempts a task may ask for.
pub const MAX_ATTEMPTS: u32 = 8;
/// Longest brief, in characters.
pub const BRIEF_MAX: usize = 4_000;

impl ForgeTask {
    /// Parse a task document; the health block has the manifest's shape.
    pub fn from_json(v: &Json) -> Result<ForgeTask, String> {
        let e = |m: &str| format!("forge task: {m}");
        let mut m = Json::obj(vec![
            (
                "app",
                v.get("app").cloned().ok_or_else(|| e("app is missing"))?,
            ),
            (
                "version",
                v.get("version")
                    .cloned()
                    .ok_or_else(|| e("version is missing"))?,
            ),
            ("needs", Json::arr(vec![Json::s("rtos_sketch")])),
            (
                "flash_kb",
                v.get("flash_kb")
                    .cloned()
                    .ok_or_else(|| e("flash_kb is missing"))?,
            ),
        ]);
        m.set_in_place("components", Json::arr(vec![Json::s("mcu")]));
        m.set_in_place("ram_mb", v.get("ram_mb").cloned().unwrap_or(Json::i(0)));
        m.set_in_place(
            "storage_mb",
            v.get("storage_mb").cloned().unwrap_or(Json::i(1)),
        );
        m.set_in_place(
            "health",
            v.get("health")
                .cloned()
                .ok_or_else(|| e("health is missing"))?,
        );
        let manifest = Manifest::from_json(&m).map_err(|x| e(&x.to_string()))?;
        manifest.validate().map_err(|x| e(&x.to_string()))?;
        let health = manifest.health.ok_or_else(|| e("health is missing"))?;
        let brief = v.str("brief").ok_or_else(|| e("brief is missing"))?;
        if brief.trim().is_empty() || brief.chars().count() > BRIEF_MAX {
            return Err(e("brief must be 1..=4000 characters"));
        }
        let max_attempts = v.uint("max_attempts").unwrap_or(3);
        if !(1..=MAX_ATTEMPTS).contains(&max_attempts) {
            return Err(e("max_attempts must be 1..=8"));
        }
        Ok(ForgeTask {
            app: v.str("app").ok_or_else(|| e("app is missing"))?.to_string(),
            version: v
                .str("version")
                .ok_or_else(|| e("version is missing"))?
                .to_string(),
            title: v.str("title").unwrap_or_default().to_string(),
            brief: brief.to_string(),
            health,
            ram_mb: manifest.ram_mb,
            storage_mb: manifest.storage_mb,
            flash_kb: manifest.flash_kb,
            max_attempts,
        })
    }

    /// Serialize.
    pub fn to_json(&self) -> Json {
        Json::obj(vec![
            ("app", Json::s(self.app.clone())),
            ("version", Json::s(self.version.clone())),
            ("title", Json::s(self.title.clone())),
            ("brief", Json::s(self.brief.clone())),
            ("ram_mb", Json::i(self.ram_mb as i64)),
            ("storage_mb", Json::i(self.storage_mb as i64)),
            ("flash_kb", Json::i(self.flash_kb as i64)),
            ("max_attempts", Json::i(self.max_attempts as i64)),
        ])
    }
}

/// The contract every model is given: what a sketch is, what a manifest must
/// declare, and what is checked.
pub const SYSTEM_PROMPT: &str = "\
You write firmware for an Arduino UNO Q family board as JSON. You never invent \
hardware: use only the pins, buses and capabilities listed in BOARD.
Reply with ONE JSON object and nothing else:
{\"needs\": [capabilities], \"sketch\": { ... }}
SKETCH: {\"name\": \"kebab-case\", \"tick_ms\": 5..1000, \"inputs\": [...], \"rules\": [...]}
  input: {\"name\": \"word\", \"digital\": {\"pin\": \"D2\"}} or
          {\"name\": \"word\", \"i2c\": {\"bus\": 1, \"addr\": 72, \"scale\": 0.25, \"offset\": 0}}
  rule:  {\"id\": \"word\", \"when\": {\"input\": name, \"op\": \"> >= < <= == != rise fall\", \"value\": number},
          \"then\": [actions], \"else\": [actions]}
  action: {\"set\": {\"pin\": \"D5\", \"level\": \"low|high|float\"}} or {\"pwm\": {\"pin\": \"D9\", \"duty\": 0..255}}
Rules are evaluated every tick, in order; a later action on the same pin wins. \
\"rise\" is true only on the tick an input goes from low to high. The LED is \
pin LED. PWM works only on pins that list pwm. A pin is either read or driven, \
never both.
NEEDS must list every capability the sketch uses: gpio_read (a digital input), \
gpio_write (set), pwm, i2c, and always rtos_sketch. The kernel checks NEEDS \
against the sketch and refuses the build if anything is missing.
The acceptance tests are fixed by the operator; you are shown them so the \
sketch passes them. Diagnostics from earlier attempts tell you exactly what \
was wrong; fix that, do not repeat it.";

/// The part of the board the model may see: the hardware, not the whole log.
pub fn prompt_profile(board: &qroom_core::board::BoardProfile) -> String {
    let mcu = board.mcu.as_ref();
    let pins: Vec<String> = mcu
        .map(|m| {
            m.pins
                .iter()
                .map(|p| {
                    format!(
                        "{}:{}",
                        p.id,
                        p.funcs
                            .iter()
                            .map(|f| f.name())
                            .collect::<Vec<_>>()
                            .join("/")
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let buses: Vec<String> = mcu
        .map(|m| {
            m.buses
                .iter()
                .map(|b| format!("{} bus {} ({})", b.kind.name(), b.unit, b.label))
                .collect()
        })
        .unwrap_or_default();
    format!(
        "BOARD: {} ({}), MCU {:?}, caps [{}]\nPINS: {}\nBUSES: {}\nRAM {} MB, storage {} MB\n",
        board.model,
        board.source.name(),
        mcu.map(|m| m.name.as_str()).unwrap_or("none"),
        board
            .caps
            .iter()
            .map(|c| c.name())
            .collect::<Vec<_>>()
            .join(", "),
        pins.join(", "),
        buses.join(", "),
        board.ram_mb.map_or("?".to_string(), |v| v.to_string()),
        board.storage_mb.map_or("?".to_string(), |v| v.to_string()),
    )
}

fn recall_text(r: &Recall) -> String {
    let mut out = String::new();
    if !r.skills.is_empty() {
        out.push_str("SKILLS that passed the board's tests before (same capabilities):\n");
        for t in &r.skills {
            out.push_str(&format!(
                "- app {} version {}: sketch {}\n",
                t.app,
                t.version,
                t.sketch.as_ref().map_or("(none)".into(), |s| s.to_string())
            ));
        }
    }
    if !r.failures.is_empty() {
        out.push_str("FAILED before on this hardware; do not repeat:\n");
        for t in &r.failures {
            out.push_str(&format!(
                "- app {} attempt {} failed: {}\n",
                t.app, t.attempts, t.reason
            ));
        }
    }
    out
}

fn tests_text(h: &Health) -> String {
    let mut out = format!("ACCEPTANCE TESTS (fixed by the operator; settle {} ms, heartbeat {} ms, watchdog {} ms):\n", h.settle_ms, h.heartbeat_ms, h.watchdog_ms);
    for t in &h.tests {
        out.push_str(&format!("- {}", t.name));
        for s in &t.steps {
            out.push_str(&format!(" {s:?}"));
        }
        out.push('\n');
    }
    out
}

/// Pull the outermost JSON object out of a reply that may have prose or
/// fences around it.
pub fn extract_json(text: &str) -> Result<Json, String> {
    let (start, end) = (
        text.find('{').ok_or("no object in the reply")?,
        text.rfind('}').ok_or("no closing brace in the reply")?,
    );
    if end <= start {
        return Err("no object in the reply".into());
    }
    Json::parse(&text[start..=end]).map_err(|e| e.to_string())
}

/// What a valid reply must contain.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    /// Declared capabilities.
    pub needs: Caps,
    /// The sketch.
    pub sketch: Json,
}

/// Parse and check a reply against the contract (not against the board: the
/// compiler does that, with better diagnostics).
pub fn parse_reply(text: &str) -> Result<Reply, String> {
    let v = extract_json(text)?;
    let needs = Caps::from_json(v.get("needs").ok_or("needs is missing")?)
        .ok_or("needs must be an array of known capability names")?;
    if !needs.has(qroom_core::cap::Cap::RtosSketch) {
        return Err("needs must include rtos_sketch".into());
    }
    let sketch = v.get("sketch").cloned().ok_or("sketch is missing")?;
    if !sketch.as_obj().map(|o| !o.is_empty()).unwrap_or(false) {
        return Err("sketch must be an object".into());
    }
    Ok(Reply { needs, sketch })
}

/// Run one forge task to the end and return its trace (which is also recorded).
pub fn forge_run(k: &mut Kernel, task: &ForgeTask, model: &dyn Model, session: u64) -> Trace {
    let started_ms = k.now_ms();
    let actor = format!("forge#{session}");
    let _ = k.emit_as(&actor, "forge.begin", task.to_json());
    let now_trace = |k: &Kernel| Stamp::now(k.clock.as_ref()).iso8601();
    let profile = prompt_profile(&k.board);
    let recall = k
        .experience
        .as_ref()
        .map(|e| e.recent(2))
        .unwrap_or_default();
    let mut trace = Trace {
        app: task.app.clone(),
        version: task.version.clone(),
        digest: None,
        caps: vec![],
        outcome: Outcome::NotBuilt,
        attempts: 0,
        compile_errors: Vec::new(),
        tests: Vec::new(),
        duration_ms: 0,
        reason: String::new(),
        model: model.name().to_string(),
        at: now_trace(k),
        sketch: None,
        brief: task.brief.clone(),
    };
    // 1–3. Read the machine, remember, plan.
    let situation = format!(
        "TASK: build app {:?} version {:?}: {}\n{}\n{}\n{}",
        task.app,
        task.version,
        task.brief,
        profile,
        recall_text(&recall),
        tests_text(&task.health)
    );
    let plan = match model.complete(SYSTEM_PROMPT, &situation) {
        Ok(p) => p,
        Err(e) => {
            trace.reason = format!("planning failed: {e}");
            finish(k, &mut trace, started_ms, &actor);
            return trace;
        }
    };
    let _ = k.emit_as(
        &actor,
        "forge.plan",
        Json::obj(vec![(
            "plan",
            Json::s(plan.chars().take(4_000).collect::<String>()),
        )]),
    );
    // 4. Build, with diagnostics fed back.
    let mut built: Option<Json> = None;
    while trace.attempts < task.max_attempts {
        trace.attempts += 1;
        let feedback = if trace.compile_errors.is_empty() {
            "No previous attempt.".to_string()
        } else {
            format!(
                "Diagnostics from earlier attempts:\n{}",
                trace.compile_errors.join("\n")
            )
        };
        let reply = match model.complete(
            SYSTEM_PROMPT,
            &format!(
                "{plan}\n\nAttempt {} of {}.\n{feedback}",
                trace.attempts, task.max_attempts
            ),
        ) {
            Ok(r) => r,
            Err(e) => {
                trace.compile_errors.push(format!(
                    "attempt {}: model call failed: {e}",
                    trace.attempts
                ));
                continue;
            }
        };
        let parsed = parse_reply(&reply);
        let outcome = match &parsed {
            Ok(p) => {
                let manifest = Manifest {
                    app: task.app.clone(),
                    version: task.version.clone(),
                    title: task.title.clone(),
                    components: vec![Component::Mcu],
                    needs: p.needs.clone(),
                    ram_mb: task.ram_mb,
                    storage_mb: task.storage_mb,
                    flash_kb: task.flash_kb,
                    health: Some(task.health.clone()),
                    ui: Vec::new(),
                };
                let mut args = Json::obj(vec![("manifest", manifest.to_json())]);
                args.set_in_place("sketch", p.sketch.clone());
                match manifest.validate() {
                    Err(e) => Err(format!("manifest: {e}")),
                    Ok(()) => {
                        let r = k.call("app.install", args, Some(session));
                        if r.ok {
                            trace.digest = r.result.str("digest").map(str::to_string);
                            trace.caps = p.needs.iter().collect();
                            trace.sketch = Some(p.sketch.clone());
                            built = Some(p.sketch.clone());
                            Ok(())
                        } else {
                            Err(format!(
                                "app.install refused: {}",
                                r.err().unwrap_or_else(|| "refused".into())
                            ))
                        }
                    }
                }
            }
            Err(e) => Err(format!("reply is not a valid build: {e}")),
        };
        let _ = k.emit_as(
            &actor,
            "forge.generate",
            Json::obj(vec![
                ("attempt", Json::i(trace.attempts as i64)),
                ("ok", Json::Bool(outcome.is_ok())),
            ]),
        );
        if outcome.is_ok() {
            break;
        }
        trace.compile_errors.push(format!(
            "attempt {}: {}",
            trace.attempts,
            outcome.unwrap_err()
        ));
    }
    let _ = built.take();
    if trace.digest.is_none() {
        trace.reason = format!(
            "no buildable app after {} attempt(s); last: {}",
            trace.attempts,
            trace.compile_errors.last().cloned().unwrap_or_default()
        );
        finish(k, &mut trace, started_ms, &actor);
        return trace;
    }
    // 5. Try it on the board.
    let trial = k.call("app.trial", Json::Null, Some(session));
    let report = trial.result.clone();
    let passed = trial.ok && report.bool("pass") == Some(true);
    if let Some(cases) = report.list("cases") {
        trace.tests = cases
            .iter()
            .map(|c| {
                (
                    c.str("name").unwrap_or("?").to_string(),
                    c.bool("ok").unwrap_or(false),
                )
            })
            .collect();
    }
    // 6. Promote, or leave it staged.
    let promote = if passed {
        Some(k.call("app.promote", Json::Null, Some(session)))
    } else {
        None
    };
    match promote {
        Some(p) if p.ok => {
            trace.outcome = Outcome::Promoted;
            trace.reason = "promoted".into();
        }
        Some(p) => {
            trace.outcome = Outcome::TrialFailed;
            trace.reason = format!(
                "trial passed but promotion was refused: {}",
                p.err().unwrap_or_default()
            );
        }
        None => {
            trace.outcome = Outcome::TrialFailed;
            trace.reason = if trial.ok {
                let failing: Vec<String> = report
                    .list("cases")
                    .map(|c| {
                        c.iter()
                            .filter(|c| c.bool("ok") == Some(false))
                            .map(|c| {
                                format!(
                                    "{}: {}",
                                    c.str("name").unwrap_or("?"),
                                    c.str("detail").unwrap_or("")
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                format!("trial failed on the board: {}", failing.join("; "))
            } else {
                format!("trial could not run: {}", trial.err().unwrap_or_default())
            };
        }
    }
    finish(k, &mut trace, started_ms, &actor);
    trace
}

fn finish(k: &mut Kernel, trace: &mut Trace, started_ms: u64, actor: &str) {
    trace.duration_ms = k.now_ms().saturating_sub(started_ms);
    let t = trace.clone();
    let _ = k.record_trace(&t, actor);
}

#[cfg(test)]
mod tests {
    use super::*;
    use qroom_core::board::prior_uno_q;
    use qroom_core::manifest::Step;

    fn health() -> Health {
        Health {
            settle_ms: 100,
            heartbeat_ms: 500,
            watchdog_ms: 5_000,
            tests: vec![qroom_core::manifest::TestCase {
                name: "on".into(),
                steps: vec![
                    Step::Set {
                        pin: "D2".into(),
                        level: qroom_core::board::Level::High,
                    },
                    Step::Expect {
                        pin: "LED".into(),
                        level: qroom_core::board::Level::High,
                        within_ms: 300,
                    },
                ],
            }],
        }
    }

    fn task_json() -> Json {
        let m = Manifest::from_json(&Json::parse(r#"{"app":"blink","version":"0.1.0","components":["mcu"],"needs":["rtos_sketch"],"flash_kb":4,"health":{"settle_ms":100,"heartbeat_ms":500,"watchdog_ms":5000,"tests":[{"name":"on","steps":[{"set":{"pin":"D2","level":"high"}},{"expect":{"pin":"LED","level":"high","within_ms":300}}]}]}}"#).unwrap()).unwrap();
        let mut v = Json::obj(vec![
            ("app", Json::s("blink")),
            ("version", Json::s("0.1.0")),
            ("brief", Json::s("LED follows the button")),
            ("flash_kb", Json::i(4)),
        ]);
        v.set_in_place("health", m.to_json().get("health").unwrap().clone());
        v
    }

    #[test]
    fn tasks_parse_and_are_validated_like_manifests() {
        let t = ForgeTask::from_json(&task_json()).unwrap();
        assert_eq!(
            (
                t.app.as_str(),
                t.flash_kb,
                t.max_attempts,
                t.health.tests.len()
            ),
            ("blink", 4, 3, 1)
        );
        assert_eq!(t.to_json().str("brief"), Some("LED follows the button"));
        let mut bad = task_json();
        bad.set_in_place("max_attempts", Json::i(9));
        assert!(ForgeTask::from_json(&bad)
            .unwrap_err()
            .contains("max_attempts"));
        bad.set_in_place("max_attempts", Json::Null);
        bad.set_in_place("brief", Json::s("  "));
        assert!(ForgeTask::from_json(&bad).unwrap_err().contains("brief"));
        bad.set_in_place("brief", Json::s("ok"));
        bad.as_obj_mut().unwrap().retain(|(k, _)| k != "health");
        assert!(ForgeTask::from_json(&bad).unwrap_err().contains("health"));
        bad.set_in_place("flash_kb", Json::i(0));
        assert!(ForgeTask::from_json(&Json::parse("{}").unwrap())
            .unwrap_err()
            .contains("app"));
        let _ = health();
    }

    #[test]
    fn replies_are_parsed_and_checked() {
        let ok = "Here you go:\n```json\n{\"needs\":[\"rtos_sketch\",\"gpio_read\"],\"sketch\":{\"name\":\"x\"}}\n```";
        let r = parse_reply(ok).unwrap();
        assert!(
            r.needs.has(qroom_core::cap::Cap::GpioRead)
                && r.needs.has(qroom_core::cap::Cap::RtosSketch)
        );
        assert_eq!(
            parse_reply("{\"needs\":[\"gpio_read\"],\"sketch\":{\"name\":\"x\"}}").unwrap_err(),
            "needs must include rtos_sketch"
        );
        assert_eq!(
            parse_reply("{\"needs\":[\"magic\"],\"sketch\":{}}").unwrap_err(),
            "needs must be an array of known capability names"
        );
        assert_eq!(
            parse_reply("{\"needs\":[\"rtos_sketch\"]}").unwrap_err(),
            "sketch is missing"
        );
        assert!(parse_reply("no braces here")
            .unwrap_err()
            .contains("no object"));
        assert!(parse_reply("}{").is_err());
        assert!(parse_reply("{\"needs\":[\"rtos_sketch\"],\"sketch\":5}")
            .unwrap_err()
            .contains("sketch must be an object"));
        assert!(parse_reply("{\"needs\":[] \"sketch\":{}}")
            .unwrap_err()
            .contains("expected"));
    }

    #[test]
    fn the_prompt_shows_the_machine_and_what_happened_before() {
        let p = prompt_profile(&prior_uno_q());
        assert!(
            p.contains("uno-q")
                && p.contains("D9:digital_in/digital_out/pwm")
                && p.contains("i2c bus 1 (qwiic)")
                && p.contains("STM32U585"),
            "{p}"
        );
        assert!(p.contains("RAM ? MB"));
        let h = health();
        let t = tests_text(&h);
        assert!(
            t.contains("Set { pin: \"D2\"") && t.contains("watchdog 5000 ms"),
            "{t}"
        );
        let empty = recall_text(&Recall::default());
        assert_eq!(empty, "");
        let tr = Trace {
            app: "a".into(),
            version: "1".into(),
            digest: None,
            caps: vec![],
            outcome: Outcome::Promoted,
            attempts: 1,
            compile_errors: vec![],
            tests: vec![],
            duration_ms: 0,
            reason: "x".into(),
            model: "m".into(),
            at: String::new(),
            sketch: Some(Json::parse("{\"name\":\"x\"}").unwrap()),
            brief: "b".into(),
        };
        let r = Recall {
            skills: vec![tr.clone()],
            failures: vec![tr.clone()],
        };
        let text = recall_text(&r);
        assert!(
            text.contains("SKILLS")
                && text.contains("FAILED")
                && text.contains("app a version 1")
                && text.contains("attempt 1 failed: x")
        );
        let m = ScriptedModel::new("t", vec!["one".into()]);
        assert_eq!(m.complete("s", "u").unwrap(), "one");
        assert_eq!(m.asks(), 1);
        assert!(m.saw("u") && m.saw("s"));
        assert_eq!(m.last_user().as_deref(), Some("u"));
        assert_eq!(
            m.complete("s", "u").unwrap_err(),
            ModelError::Io("t has no more replies".into())
        );
        assert_eq!(m.name(), "t");
        assert_eq!(
            ModelError::BadReply("b".into()).to_string(),
            "model reply unusable: b"
        );
        assert!(
            SYSTEM_PROMPT.contains("never invent")
                && SYSTEM_PROMPT.contains("acceptance tests are fixed")
        );
        let rec = Recall {
            skills: vec![tr.clone()],
            failures: vec![tr.clone()],
        };
        assert_eq!((rec.skills.len(), rec.failures.len()), (1, 1));
    }
}
