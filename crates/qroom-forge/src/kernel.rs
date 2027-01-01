//! The kernel: one thread that owns the room.
//!
//! Every action goes through [`Kernel::call`]: the action is looked up in
//! [`ACTIONS`], the session's permissions are checked, dangerous actions wait
//! for the owner's approval, and only then does anything touch the MCU. The
//! app supervisor lives here too: a candidate is *installed* (validated,
//! fitted to the board, compiled, written to the stage slot), *tried*
//! (booted in the stage slot and exercised against real I/O), and only then
//! *promoted* to the inactive boot slot — or rolled back. A watchdog watches
//! the running sketch's heartbeat and rolls back to the previous app when it
//! goes silent, so a bad app can inconvenience a board but never brick it.
//!
//! Every mutation is an event appended first and applied second
//! ([`Kernel::emit`] then [`Kernel::apply`]); the same `apply` replays the
//! log at start, so state is a fold of the log and two kernels fed the same
//! log are the same room.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

use qroom_core::board::BoardProfile;
use qroom_core::codec::{hex_decode, hex_encode, random_bytes, sha256, sha256_parts};
use qroom_core::json::Json;
use qroom_core::log::{Event, EventLog};
use qroom_core::manifest::{Component, Health, Manifest, Step};
use qroom_core::perm::{Perm, Perms, Role};
use qroom_core::time::{Clock, Stamp};
use qroom_core::vitality::{directive, Band, Limits, Vitality, VitalityTracker};
use qroom_hal::{compile as compile_sketch, Bridge, HalError, Image, Level, Slot, Stimulus};

use crate::experience::{Experience, Trace};
use crate::forge::{forge_run, ForgeTask, Model};
use crate::session::{Pairing, Session, Sessions};
use crate::shell::{exec, MAX_TIMEOUT_MS};
use crate::workspace::Workspace;

const PAIRING_FILE: &str = "pairing.code";
const EXPERIENCE_FILE: &str = "experience.jsonl";

/// Whether dangerous actions wait for the owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalPolicy {
    /// Dangerous actions from non-owners wait for `approval.decide`.
    Required,
    /// Nobody waits. For unattended benches and simulators, opted into
    /// explicitly.
    Off,
}

impl ApprovalPolicy {
    /// Wire name.
    pub fn name(self) -> &'static str {
        match self {
            ApprovalPolicy::Required => "required",
            ApprovalPolicy::Off => "off",
        }
    }

    /// Parse a wire name.
    pub fn parse(s: &str) -> Option<ApprovalPolicy> {
        match s {
            "required" => Some(ApprovalPolicy::Required),
            "off" => Some(ApprovalPolicy::Off),
            _ => None,
        }
    }
}

/// The simulated MCU plane's clock.
///
/// `Live` is the production answer for a simulator: the kernel thread
/// advances the simulated plane by real elapsed time, so a promoted sketch
/// heartbeats on its own and the wall watchdog judges it the way it judges
/// hardware. `Frozen` keeps the 0.1 artifact — simulated time moves only
/// during trials — so a test can still witness a healthy app starve the
/// watchdog and prove the rollback leg of the same code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SimClock {
    /// The kernel thread advances a simulated plane by real elapsed time.
    #[default]
    Live,
    /// Simulated time moves only during trials (the 0.1 behavior).
    Frozen,
}

impl SimClock {
    /// Wire/cli name.
    pub fn name(self) -> &'static str {
        match self {
            SimClock::Live => "live",
            SimClock::Frozen => "frozen",
        }
    }

    /// Parse a wire/cli name.
    pub fn parse(s: &str) -> Option<SimClock> {
        match s {
            "live" => Some(SimClock::Live),
            "frozen" => Some(SimClock::Frozen),
            _ => None,
        }
    }
}

/// Everything the kernel needs to start.
#[derive(Clone)]
pub struct KernelConfig {
    /// Where the log, images, pairing code, workspace and traces live.
    pub state_dir: PathBuf,
    /// The board this kernel is responsible for (probed, prior, or simulated).
    pub board: BoardProfile,
    /// Whether dangerous actions wait for the owner.
    pub approval: ApprovalPolicy,
    /// How long an approval stays valid (kernel ms).
    pub approval_ttl_ms: u64,
    /// Whether each event is on disk before the call returns.
    pub sync_each: bool,
    /// The pairing code to use when none is on record (no file, or one whose
    /// hash is not the one last logged); generated when `None`.
    pub pairing_code: Option<String>,
    /// Vitality thresholds.
    pub limits: Limits,
    /// Whether `shell.exec` may run at all (it still needs approval).
    pub shell_enabled: bool,
    /// The model this kernel may spend calls on, for `model.infer` and the forge.
    pub model: Option<Arc<dyn Model + Send + Sync>>,
    /// Whether a simulated MCU plane ticks by real time (Live) or only during
    /// trials (Frozen, the 0.1 artifact).
    pub sim_clock: SimClock,
    /// A hardware-zoo sim profile: this room is one named simulated piece
    /// (`serve --sim-profile NAME`). None on the plain Q boards.
    pub sim_profile: Option<qroom_hal::SimProfile>,
    /// Whether the observation tape is written: sim pin/actuator frames,
    /// hash-chained like the log, in `observations.jsonl` beside the room
    /// log. A side tape, not the room.
    pub observe: bool,
}

impl KernelConfig {
    /// Defaults for a state directory and a board: approvals required, shell
    /// off, events synced.
    pub fn new(state_dir: impl Into<PathBuf>, board: BoardProfile) -> KernelConfig {
        KernelConfig {
            state_dir: state_dir.into(),
            board,
            approval: ApprovalPolicy::Required,
            approval_ttl_ms: 60_000,
            sync_each: true,
            pairing_code: None,
            limits: Limits::default(),
            shell_enabled: false,
            model: None,
            sim_clock: SimClock::default(),
            sim_profile: None,
            observe: true,
        }
    }
}

/// One action the kernel accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionSpec {
    /// Name, as on the wire.
    pub name: &'static str,
    /// The permission a session needs to call it.
    pub perm: Perm,
    /// Whether a non-owner must first obtain the owner's approval.
    pub dangerous: bool,
    /// One line for tool listings.
    pub doc: &'static str,
}

/// Every action, in listing order.
pub const ACTIONS: &[ActionSpec] = &[
    ActionSpec { name: "board.profile", perm: Perm::Read, dangerous: false, doc: "The board's hardware manifest: model, MCU, pins, buses, capabilities, limits." },
    ActionSpec { name: "vitality.read", perm: Perm::Read, dangerous: false, doc: "The machine's own state: temperature, load, memory, band, and what the band tells the scheduler." },
    ActionSpec { name: "mcu.info", perm: Perm::Read, dangerous: false, doc: "The MCU's state, slots, heartbeat tick and every pin." },
    ActionSpec { name: "hal.read", perm: Perm::Read, dangerous: false, doc: "One pin's mode, level and duty. args: {pin}" },
    ActionSpec { name: "hal.write", perm: Perm::Operate, dangerous: false, doc: "Drive an unowned pin from the page. args: {pin, level: low|high|float}" },
    ActionSpec { name: "hal.pwm", perm: Perm::Operate, dangerous: false, doc: "Drive an unowned PWM pin. args: {pin, duty: 0..=255}" },
    ActionSpec { name: "sensor.read", perm: Perm::Read, dangerous: false, doc: "Read an I²C sensor register. args: {bus, addr}" },
    ActionSpec { name: "app.list", perm: Perm::Read, dangerous: false, doc: "Installed apps and what is staged, running and on fallback." },
    ActionSpec { name: "app.install", perm: Perm::Stage, dangerous: false, doc: "Validate, fit, compile and write an app to the stage slot. Never runs it. args: {manifest, sketch?}" },
    ActionSpec { name: "app.trial", perm: Perm::Promote, dangerous: true, doc: "Boot the staged app in the stage slot and run its hardware-in-the-loop tests." },
    ActionSpec { name: "app.promote", perm: Perm::Promote, dangerous: true, doc: "Promote the staged app that passed its trial to the inactive boot slot." },
    ActionSpec { name: "app.rollback", perm: Perm::Rollback, dangerous: true, doc: "Fall back to the previous app, or stop the running one. args: {reason?}" },
    ActionSpec { name: "log.read", perm: Perm::Logs, dangerous: false, doc: "Events since a sequence number. args: {since?, limit?}" },
    ActionSpec { name: "log.head", perm: Perm::Read, dangerous: false, doc: "Event count and chain head." },
    ActionSpec { name: "fs.list", perm: Perm::Workspace, dangerous: false, doc: "List workspace files under a prefix. args: {prefix?}" },
    ActionSpec { name: "fs.read", perm: Perm::Workspace, dangerous: false, doc: "Read a workspace text file. args: {path}" },
    ActionSpec { name: "fs.write", perm: Perm::Workspace, dangerous: false, doc: "Write a workspace text file (<= 256 KB). args: {path, content}" },
    ActionSpec { name: "model.infer", perm: Perm::ModelInfer, dangerous: false, doc: "Spend a model call. args: {system, user}" },
    ActionSpec { name: "shell.exec", perm: Perm::ShellExec, dangerous: true, doc: "Run a shell command in the workspace with a scrubbed environment and a deadline. Off unless enabled. args: {cmd, timeout_ms?}" },
    ActionSpec { name: "approval.list", perm: Perm::Read, dangerous: false, doc: "Approvals waiting for the owner." },
    ActionSpec { name: "approval.decide", perm: Perm::Manage, dangerous: false, doc: "Grant or decline a pending approval. args: {id, approve}" },
    ActionSpec { name: "session.whoami", perm: Perm::Read, dangerous: false, doc: "The calling session." },
    ActionSpec { name: "session.close", perm: Perm::Read, dangerous: false, doc: "Close the calling session." },
    ActionSpec { name: "pipeline.stage", perm: Perm::Operate, dangerous: false, doc: "Record a zoo pipeline stage; ops run against the profile. args: {stage, note?, ops?}" },
];

/// Look an action up.
pub fn action_spec(name: &str) -> Option<&'static ActionSpec> {
    ACTIONS.iter().find(|a| a.name == name)
}

/// What a call produced.
#[derive(Debug, Clone, PartialEq)]
pub struct Receipt {
    /// The log sequence number after the call; `0` if nothing was appended.
    pub seq: u64,
    /// Whether the action ran.
    pub ok: bool,
    /// Its result, when `ok`.
    pub result: Json,
    /// `(code, message)`, when not `ok`.
    pub error: Option<(&'static str, String)>,
    /// The approval a dangerous call is waiting for, when it is.
    pub approval: Option<u64>,
}

impl Receipt {
    fn ok(seq: u64, result: Json) -> Receipt {
        Receipt {
            seq,
            ok: true,
            result,
            error: None,
            approval: None,
        }
    }

    fn fail(seq: u64, code: &'static str, message: impl Into<String>) -> Receipt {
        Receipt {
            seq,
            ok: false,
            result: Json::Null,
            error: Some((code, message.into())),
            approval: None,
        }
    }

    fn pending(seq: u64, approval: u64) -> Receipt {
        Receipt {
            seq,
            ok: false,
            result: Json::Null,
            error: Some((
                "approval_required",
                format!("waiting for the owner to approve #{approval}"),
            )),
            approval: Some(approval),
        }
    }

    /// The error code, if the call failed.
    pub fn code(&self) -> Option<&'static str> {
        self.error.as_ref().map(|(c, _)| *c)
    }

    /// The error message, if the call failed.
    pub fn err(&self) -> Option<String> {
        self.error.as_ref().map(|(_, m)| m.clone())
    }

    /// The wire shape.
    pub fn to_json(&self) -> Json {
        let mut j = Json::obj(vec![
            ("ok", Json::Bool(self.ok)),
            ("seq", Json::i(self.seq as i64)),
            (
                "result",
                if self.ok {
                    self.result.clone()
                } else {
                    Json::Null
                },
            ),
            (
                "error",
                match &self.error {
                    Some((code, msg)) => Json::obj(vec![
                        ("code", Json::s(*code)),
                        ("message", Json::s(msg.clone())),
                    ]),
                    None => Json::Null,
                },
            ),
            (
                "approval_required",
                self.approval.map_or(Json::Null, |a| Json::i(a as i64)),
            ),
        ]);
        // `code` and `message` also at the top: a model (or a shell one-liner)
        // should not have to dig for the one thing it needs to read next.
        if let Some((code, msg)) = &self.error {
            j.set_in_place("code", Json::s(*code));
            j.set_in_place("message", Json::s(msg.clone()));
        }
        j
    }

    /// The HTTP status the server answers with.
    pub fn http_status(&self) -> u16 {
        if self.ok {
            return 200;
        }
        if self.approval.is_some() {
            return 202;
        }
        match self.code().unwrap_or("") {
            "unauthenticated" => 401,
            "forbidden" | "approval_denied" => 403,
            "locked" => 429,
            "unknown_action" | "not_found" => 404,
            "busy" | "trial_in_progress" => 409,
            "io" | "hal" | "promote_failed" | "rollback_failed" | "kernel_gone"
            | "shell_failed" => 500,
            _ => 400,
        }
    }
}

type ActResult = Result<Json, (&'static str, String)>;

fn bad(code: &'static str, what: impl Into<String>) -> (&'static str, String) {
    (code, what.into())
}

fn hal_fail(e: HalError) -> (&'static str, String) {
    match e {
        HalError::Busy(m) => bad("busy", m),
        other => bad("hal", other.to_string()),
    }
}

/// An installed app, latest version.
#[derive(Debug, Clone, PartialEq)]
pub struct AppRecord {
    /// Its manifest.
    pub manifest: Manifest,
    /// Its sketch image digest, if it has an MCU component.
    pub digest: Option<String>,
    /// When it was installed (kernel ms).
    pub installed_ms: u64,
}

/// Something that occupies a slot.
#[derive(Debug, Clone, PartialEq)]
pub struct Deployed {
    /// App id.
    pub app: String,
    /// Version.
    pub version: String,
    /// Image digest.
    pub digest: String,
    /// The slot it lives in.
    pub slot: Slot,
    /// Its heartbeat silence limit, from its manifest.
    pub watchdog_ms: u32,
}

/// One test case's outcome.
#[derive(Debug, Clone, PartialEq)]
pub struct CaseResult {
    /// Case name.
    pub name: String,
    /// Whether it passed.
    pub ok: bool,
    /// What went wrong, if it did.
    pub detail: String,
}

/// What a trial found.
#[derive(Debug, Clone, PartialEq)]
pub struct TrialReport {
    /// App tried.
    pub app: String,
    /// Version tried.
    pub version: String,
    /// Build tried.
    pub digest: String,
    /// Whether every case passed and the heartbeat advanced.
    pub pass: bool,
    /// Each case.
    pub cases: Vec<CaseResult>,
    /// Whether the sketch advanced its tick during the trial.
    pub heartbeat_ok: bool,
    /// Ticks the sketch counted during the trial.
    pub ticks: u64,
    /// How long the trial took (bridge ms).
    pub duration_ms: u64,
    /// The fault that stopped it, if one did.
    pub fault: Option<String>,
}

impl TrialReport {
    /// Serialize.
    pub fn to_json(&self) -> Json {
        Json::obj(vec![
            ("app", Json::s(self.app.clone())),
            ("version", Json::s(self.version.clone())),
            ("digest", Json::s(self.digest.clone())),
            ("pass", Json::Bool(self.pass)),
            (
                "cases",
                Json::arr(
                    self.cases
                        .iter()
                        .map(|c| {
                            Json::obj(vec![
                                ("name", Json::s(c.name.clone())),
                                ("ok", Json::Bool(c.ok)),
                                ("detail", Json::s(c.detail.clone())),
                            ])
                        })
                        .collect(),
                ),
            ),
            ("heartbeat_ok", Json::Bool(self.heartbeat_ok)),
            ("ticks", Json::i(self.ticks as i64)),
            ("duration_ms", Json::i(self.duration_ms as i64)),
            ("fault", self.fault.clone().map_or(Json::Null, Json::s)),
        ])
    }

    fn from_json(v: &Json) -> Option<TrialReport> {
        Some(TrialReport {
            app: v.str("app")?.to_string(),
            version: v.str("version")?.to_string(),
            digest: v.str("digest")?.to_string(),
            pass: v.bool("pass")?,
            cases: v
                .list("cases")?
                .iter()
                .map(|x| {
                    Some(CaseResult {
                        name: x.str("name")?.to_string(),
                        ok: x.bool("ok")?,
                        detail: x.str("detail").unwrap_or_default().to_string(),
                    })
                })
                .collect::<Option<Vec<_>>>()?,
            heartbeat_ok: v.bool("heartbeat_ok").unwrap_or(false),
            ticks: v.uint("ticks").unwrap_or(0) as u64,
            duration_ms: v.uint("duration_ms").unwrap_or(0) as u64,
            fault: v.str("fault").map(str::to_string),
        })
    }
}

/// An approval waiting for, or given by, the owner.
#[derive(Debug, Clone, PartialEq)]
pub struct Approval {
    /// Id.
    pub id: u64,
    /// The action it covers.
    pub action: String,
    /// Hash of `action + args`; the approval covers exactly that call.
    pub digest: [u8; 32],
    /// Who asked.
    pub requester: u64,
    /// When it was asked (kernel ms).
    pub created_ms: u64,
    /// When it stops being valid (kernel ms).
    pub expires_ms: u64,
    /// `(approve, decider)` once the owner decided.
    pub decided: Option<(bool, u64)>,
}

fn approval_json(a: &Approval) -> Json {
    Json::obj(vec![
        ("id", Json::i(a.id as i64)),
        ("action", Json::s(a.action.clone())),
        ("requester", Json::i(a.requester as i64)),
        ("created_ms", Json::i(a.created_ms as i64)),
        ("expires_ms", Json::i(a.expires_ms as i64)),
        (
            "decided",
            a.decided.map_or(Json::Null, |(ok, by)| {
                Json::obj(vec![
                    ("approve", Json::Bool(ok)),
                    ("by", Json::i(by as i64)),
                ])
            }),
        ),
    ])
}

enum Gate {
    Allowed,
    Denied,
    Pending(u64),
    Failed(&'static str, String),
}

struct Subscriber {
    id: u64,
    tx: Sender<Json>,
}

struct ImageStore {
    dir: PathBuf,
}

impl ImageStore {
    fn new(root: &Path) -> io::Result<ImageStore> {
        let dir = root.join("images");
        std::fs::create_dir_all(&dir)?;
        Ok(ImageStore { dir })
    }

    fn path(&self, digest_hex: &str) -> PathBuf {
        self.dir.join(format!("{digest_hex}.json"))
    }

    fn put(&self, img: &Image) -> io::Result<()> {
        let tmp = self.path(&format!("{}-tmp", img.digest_hex()));
        std::fs::write(&tmp, img.to_store_json().to_string())?;
        std::fs::rename(&tmp, self.path(&img.digest_hex()))?;
        Ok(())
    }

    fn get(&self, digest_hex: &str) -> Option<Image> {
        let text = std::fs::read_to_string(self.path(digest_hex)).ok()?;
        Image::from_store_json(&Json::parse(&text).ok()?).ok()
    }
}

/// The watch over the running sketch's heartbeat.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Watchdog {
    /// How long the tick may be silent (kernel ms).
    pub deadline_ms: u64,
    /// When the tick last moved (kernel ms).
    pub last_advance_ms: u64,
    /// The tick value last seen.
    pub last_tick: u64,
}

/// The kernel. One instance, one thread; build it with [`Kernel::open`] and
/// hand it to [`spawn`], or drive it directly in tests.
pub struct Kernel {
    /// Its configuration.
    pub cfg: KernelConfig,
    /// The event log: the only source of truth.
    pub log: EventLog,
    /// Random id of this room.
    pub room_id: String,
    /// The board.
    pub board: BoardProfile,
    /// The real-time plane.
    pub bridge: Box<dyn Bridge>,
    images: ImageStore,
    /// Installed apps by id.
    pub apps: BTreeMap<String, AppRecord>,
    /// What sits in the stage slot.
    pub staged: Option<Deployed>,
    /// What is running.
    pub active: Option<Deployed>,
    /// What the watchdog falls back to.
    pub previous: Option<Deployed>,
    /// The trial in progress, if any (only while one runs).
    pub trial: Option<Deployed>,
    /// The last trial report.
    pub last_trial: Option<TrialReport>,
    /// A promotion whose commit has not been written yet.
    pub pending_promotion: Option<Deployed>,
    /// Sessions.
    pub sessions: Sessions,
    /// Approvals (ephemeral: they die with the daemon).
    pub approvals: Vec<Approval>,
    /// Vitality tracking.
    pub vitality: VitalityTracker,
    subscribers: Vec<Subscriber>,
    next: u64,
    /// The clock.
    pub clock: Arc<dyn Clock>,
    /// The watchdog, armed while a sketch runs.
    pub watchdog: Option<Watchdog>,
    /// Experience memory.
    pub experience: Option<Experience>,
    /// The agent's workspace.
    pub workspace: Workspace,
    /// Forge runs recorded.
    pub forge_runs: u32,
    /// The model this kernel may spend calls on.
    pub model: Option<Arc<dyn Model + Send + Sync>>,
    started: Stamp,
    /// The zoo profile, when this room is one (`cfg.sim_profile`).
    pub profile: Option<qroom_hal::SimProfile>,
    /// True while a latched stop (the gantry estop arc) holds the gated pins.
    pub latched: bool,
    /// The observation tape: a second chain carrying frames, not decisions.
    obs: Option<EventLog>,
    /// The last appended frame body, for change dedup.
    obs_last: Option<String>,
    /// Kernel ticks since start — the sampling period counter.
    obs_ticks: u64,
}

impl Kernel {
    /// Open a kernel on `cfg`: replay the log, rebuild state, reconcile the
    /// MCU with it, and make sure a pairing code exists.
    pub fn open(
        cfg: KernelConfig,
        bridge: Box<dyn Bridge>,
        clock: Arc<dyn Clock>,
    ) -> io::Result<Kernel> {
        std::fs::create_dir_all(&cfg.state_dir)?;
        let started = Stamp::now(clock.as_ref());
        let limits = cfg.limits;
        let log = EventLog::open(&cfg.state_dir.join("events.log"), cfg.sync_each)?;
        let images = ImageStore::new(&cfg.state_dir)?;
        let workspace = Workspace::new(&cfg.state_dir.join("workspace"))?;
        let mut k = Kernel {
            cfg,
            log,
            room_id: hex_encode(&random_bytes(6)?),
            board: BoardProfile::unknown("unknown"),
            bridge,
            images,
            apps: BTreeMap::new(),
            staged: None,
            active: None,
            previous: None,
            trial: None,
            last_trial: None,
            pending_promotion: None,
            sessions: Sessions::new(),
            approvals: Vec::new(),
            vitality: VitalityTracker::new(limits),
            subscribers: Vec::new(),
            next: 1,
            clock: clock.clone(),
            watchdog: None,
            experience: None,
            workspace,
            forge_runs: 0,
            model: None,
            started,
            profile: None,
            latched: false,
            obs: None,
            obs_last: None,
            obs_ticks: 0,
        };
        k.board = k.cfg.board.clone();
        k.model = k.cfg.model.clone();
        // Replay: one event at a time, so the borrow of the log ends before state moves.
        for i in 0..k.log.len() {
            let ev = k.log.get(i as u64 + 1).cloned();
            if let Some(ev) = ev {
                k.apply(&ev);
            }
        }
        // A promotion whose commit never made it to disk never happened: the
        // build is still staged, and the intent is not carried across a start.
        k.pending_promotion = None;
        if let Some(r) = &k.log.recovered {
            let (kept, dropped, reason) = (r.kept, r.dropped, r.reason.clone());
            k.emit(
                "log.repaired",
                Json::obj(vec![
                    ("kept", Json::i(kept as i64)),
                    ("dropped", Json::i(dropped as i64)),
                    ("reason", Json::s(reason)),
                ]),
            )?;
        }
        let recorded_room = k
            .log
            .events()
            .find(|e| e.kind == "room.open")
            .and_then(|e| e.data.str("room"))
            .map(str::to_string);
        match recorded_room {
            Some(room) => k.room_id = room,
            None => {
                let (room, model, version) = (
                    k.room_id.clone(),
                    k.board.model.clone(),
                    env!("CARGO_PKG_VERSION"),
                );
                k.emit(
                    "room.open",
                    Json::obj(vec![
                        ("room", Json::s(room)),
                        ("board", Json::s(model)),
                        ("version", Json::s(version)),
                    ]),
                )?;
            }
        }
        k.next = k
            .sessions
            .sessions
            .iter()
            .map(|s| s.id)
            .chain(
                k.log
                    .events()
                    .filter(|e| e.kind == "approval.request")
                    .filter_map(|e| e.data.uint("id").map(|v| v as u64)),
            )
            .max()
            .unwrap_or(0)
            + 1;
        let experience_path = k.cfg.state_dir.join(EXPERIENCE_FILE);
        match Experience::open(&experience_path) {
            Ok(e) => k.experience = Some(e),
            Err(e) => {
                k.emit(
                    "experience.unavailable",
                    Json::obj(vec![("message", Json::s(e.to_string()))]),
                )?;
            }
        }
        // The pairing code: the file is the plaintext, the log is the hash.
        let file = k.cfg.state_dir.join(PAIRING_FILE);
        let on_disk = std::fs::read_to_string(&file)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        // The code on record wins while the file still carries it (its hash is
        // in the log). A configured or freshly generated code is only used when
        // nothing valid is on disk — so a restart never silently resets pairing.
        let valid = on_disk
            .as_ref()
            .filter(|c| k.sessions.pairing_hash == Some(sha256(c.as_bytes())))
            .cloned();
        if valid.is_none() {
            let code = k
                .cfg
                .pairing_code
                .clone()
                .filter(|c| !c.is_empty())
                .unwrap_or_else(Sessions::generate_code);
            k.set_code(&code, &file)?;
        }
        k.reconcile()?;
        k.profile = k.cfg.sim_profile.clone();
        if k.cfg.observe {
            let opened =
                EventLog::open(&k.cfg.state_dir.join("observations.jsonl"), k.cfg.sync_each);
            match opened {
                Ok(tape) => {
                    if let Some(r) = tape.recovered.clone() {
                        k.emit(
                            "obs.repaired",
                            Json::obj(vec![
                                ("kept", Json::i(r.kept as i64)),
                                ("dropped", Json::i(r.dropped as i64)),
                                ("reason", Json::s(r.reason)),
                            ]),
                        )?;
                    }
                    k.obs = Some(tape);
                    k.observe("reconcile", vec![]);
                }
                Err(e) => {
                    k.emit(
                        "obs.unavailable",
                        Json::obj(vec![("message", Json::s(e.to_string()))]),
                    )?;
                }
            }
        }
        Ok(k)
    }

    fn set_code(&mut self, code: &str, file: &Path) -> io::Result<()> {
        std::fs::write(file, format!("{code}\n"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600))?;
        }
        self.emit(
            "pairing.rotate",
            Json::obj(vec![(
                "hash",
                Json::s(hex_encode(&sha256(code.as_bytes()))),
            )]),
        )?;
        Ok(())
    }

    /// Now, per the kernel's clock.
    pub fn now_ms(&self) -> u64 {
        self.clock.mono_ms()
    }

    /// A fresh id.
    pub fn next_id(&mut self) -> u64 {
        let id = self.next;
        self.next += 1;
        id
    }

    /// When the kernel started.
    pub fn started(&self) -> Stamp {
        self.started
    }

    /// Append an event and apply it. The log write comes first; if it fails
    /// nothing changes. Every subscriber sees the event.
    pub fn emit(&mut self, kind: &str, data: Json) -> io::Result<Event> {
        self.emit_as("system", kind, data)
    }

    /// Append an event on behalf of `actor` (a session label).
    pub fn emit_as(&mut self, actor: &str, kind: &str, data: Json) -> io::Result<Event> {
        let (ev, h) = self
            .log
            .append_hashed(kind, actor, data, Stamp::now(self.clock.as_ref()))?;
        self.apply(&ev);
        // The wire event carries its chain hash and seq, so a page can
        // verify liveness against its own walk without reading the file.
        let payload = ev.to_wire(&h);
        self.subscribers
            .retain(|s| s.tx.send(payload.clone()).is_ok());
        Ok(ev)
    }

    /// Fold one event into state. The same code runs live and on replay.
    pub fn apply(&mut self, ev: &Event) {
        let d = &ev.data;
        let hash32 = |k: &str| {
            d.str(k)
                .and_then(|h| hex_decode(h).ok())
                .and_then(|b| b.try_into().ok())
        };
        let deployed = |d: &Json| -> Option<Deployed> {
            Some(Deployed {
                app: d.str("app")?.to_string(),
                version: d.str("version")?.to_string(),
                digest: d.str("digest")?.to_string(),
                slot: Slot::parse(d.str("slot")?)?,
                watchdog_ms: d.uint("watchdog_ms")?,
            })
        };
        match ev.kind.as_str() {
            "pairing.rotate" => self.sessions.pairing_hash = hash32("hash"),
            "pairing.failed" => {
                self.sessions.failures = d.uint("failures").unwrap_or(0);
                self.sessions.lock_until_ms = d.uint("lock_until_ms").unwrap_or(0) as u64;
            }
            "session.open" => {
                if let (Some(id), Some(name), Some(role), Some(perms), Some(token_hash)) = (
                    d.uint("id"),
                    d.str("name"),
                    d.str("role").and_then(Role::parse),
                    d.list("perms").and_then(|p| {
                        Perms::from_names(&p.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>())
                    }),
                    hash32("token_hash"),
                ) {
                    // A pairing inserts the session live before this event is
                    // appended; on replay it is the only insert. Never twice.
                    if !self.sessions.sessions.iter().any(|s| s.id == id as u64) {
                        self.sessions.sessions.push(Session {
                            id: id as u64,
                            name: name.to_string(),
                            role,
                            perms,
                            token_hash,
                            opened_ms: ev.mono_ms,
                            last_seen_ms: ev.mono_ms,
                        });
                    }
                }
            }
            "session.close" => {
                if let Some(id) = d.uint("id") {
                    self.sessions.close(id as u64);
                }
            }
            "app.install" => {
                if let Some(m) = d.get("manifest").and_then(|m| Manifest::from_json(m).ok()) {
                    let digest = d.str("digest").map(str::to_string);
                    if let Some(dg) = &digest {
                        self.staged = Some(Deployed {
                            app: m.app.clone(),
                            version: m.version.clone(),
                            digest: dg.clone(),
                            slot: Slot::Stage,
                            watchdog_ms: m.health.as_ref().map_or(5_000, |h| h.watchdog_ms),
                        });
                    }
                    self.apps.insert(
                        m.app.clone(),
                        AppRecord {
                            manifest: m,
                            digest,
                            installed_ms: ev.mono_ms,
                        },
                    );
                }
            }
            "deploy.trial.begin" => self.trial = deployed(d),
            "deploy.trial.end" => {
                self.trial = None;
                self.last_trial = d.get("report").and_then(TrialReport::from_json);
            }
            "deploy.promote.intent" => self.pending_promotion = deployed(d),
            "deploy.promote.commit" => {
                if let Some(to) = self.pending_promotion.take() {
                    self.previous = self.active.take();
                    self.staged = None;
                    self.active = Some(to);
                }
            }
            "deploy.promote.abandon" => self.pending_promotion = None,
            "deploy.rollback" => {
                self.active = self.previous.take();
                self.previous = None;
                self.watchdog = None;
            }
            "vitality.band" => {
                if let Some(b) = d.uint("band") {
                    self.vitality.set_band(band_from_u32(b));
                }
            }
            "forge.trace" => self.forge_runs += 1,
            // The latch is a folded fact of the log: the estop event latches
            // the room, the keyed reset event clears it. Replay needs no
            // profile to know it — the event says its own effect.
            "pipeline.stage" => {
                if let Some(l) = d.bool("latched_after") {
                    self.latched = l;
                }
            }
            _ => {}
        }
    }

    /// Bring the MCU in line with the log: images back in their slots, the
    /// active app booted, the watchdog armed.
    fn reconcile(&mut self) -> io::Result<()> {
        let slots: Vec<(Slot, String)> = [&self.active, &self.previous, &self.staged]
            .into_iter()
            .flatten()
            .map(|d| (d.slot, d.digest.clone()))
            .collect();
        let mut flashed = 0;
        let mut missing = Vec::new();
        for (slot, digest) in &slots {
            match self.images.get(digest) {
                Some(img) => {
                    if self.bridge.flash(*slot, img).is_ok() {
                        flashed += 1;
                    }
                }
                None => missing.push(digest.clone()),
            }
        }
        if !missing.is_empty() {
            self.active = self.active.take().filter(|d| !missing.contains(&d.digest));
            self.previous = self
                .previous
                .take()
                .filter(|d| !missing.contains(&d.digest));
            self.staged = self.staged.take().filter(|d| !missing.contains(&d.digest));
        }
        // Whatever the MCU remembers from before is not ours to keep running:
        // the log decides what boots, and nothing else stays.
        let booted = self.active.is_some();
        let error = self.restore().err().map_or(Json::Null, |e| e.to_json());
        self.emit(
            "mcu.reconcile",
            Json::obj(vec![
                ("flashed", Json::i(flashed as i64)),
                ("missing", Json::arr(missing.iter().map(Json::s).collect())),
                ("booted", Json::Bool(booted)),
                ("error", error),
                (
                    "active",
                    self.active
                        .as_ref()
                        .map_or(Json::Null, |a| Json::s(a.app.clone())),
                ),
                (
                    "previous",
                    self.previous
                        .as_ref()
                        .map_or(Json::Null, |a| Json::s(a.app.clone())),
                ),
                (
                    "staged",
                    self.staged
                        .as_ref()
                        .map_or(Json::Null, |a| Json::s(a.app.clone())),
                ),
            ]),
        )?;
        self.observe("reconcile", vec![]);
        Ok(())
    }

    fn arm_watchdog(&mut self, watchdog_ms: u32) {
        let tick = self.bridge.info().tick;
        self.watchdog = Some(Watchdog {
            deadline_ms: watchdog_ms.max(1) as u64,
            last_advance_ms: self.now_ms(),
            last_tick: tick,
        });
    }

    /// Housekeeping: expire approvals, watch the heartbeat. Call regularly.
    pub fn tick(&mut self) {
        let now = self.now_ms();
        self.obs_ticks += 1;
        if self.obs_ticks % 4 == 0 {
            self.observe("tick", vec![]);
        }
        let expired: Vec<u64> = self
            .approvals
            .iter()
            .filter(|a| a.decided.is_none() && a.expires_ms <= now)
            .map(|a| a.id)
            .collect();
        for id in expired {
            if self
                .emit(
                    "approval.expire",
                    Json::obj(vec![("id", Json::i(id as i64))]),
                )
                .is_ok()
            {
                self.approvals.retain(|a| a.id != id);
            }
        }
        self.approvals
            .retain(|a| a.decided.is_none() || a.expires_ms > now);
        if self.active.is_none() {
            self.watchdog = None;
            return;
        }
        let Some(w) = self.watchdog else { return };
        let info = self.bridge.info();
        if info.state == qroom_hal::McuState::Halted {
            let fault = info.last_fault.clone().unwrap_or_else(|| "halted".into());
            let _ = self.do_rollback(format!("watchdog: {fault}"), "watchdog");
            return;
        }
        if info.tick != w.last_tick {
            if let Some(w) = self.watchdog.as_mut() {
                w.last_tick = info.tick;
                w.last_advance_ms = now;
            }
        } else if now.saturating_sub(w.last_advance_ms) >= w.deadline_ms {
            let _ = self.do_rollback(
                format!(
                    "watchdog: heartbeat silent for {} ms",
                    now - w.last_advance_ms
                ),
                "watchdog",
            );
        }
    }

    /// Feed a vitality sample; rings (one event) only when the band changes.
    pub fn vitality_sample(&mut self, v: Vitality) -> io::Result<Option<Band>> {
        let changed = self.vitality.sample(v);
        if let Some(b) = changed {
            self.emit(
                "vitality.band",
                Json::obj(vec![
                    ("band", Json::i(b as u32 as i64)),
                    ("name", Json::s(b.name().0)),
                    ("temp_c", Json::n(v.temp_c as f64)),
                    ("load", Json::n(v.load as f64)),
                    ("mem", Json::n(v.mem as f64)),
                ]),
            )?;
        }
        Ok(changed)
    }

    /// A subscriber that receives every event from now on. Returns its id,
    /// its stream, and a snapshot taken atomically with the subscription.
    pub fn subscribe(&mut self) -> (u64, Receiver<Json>, Json) {
        let (tx, rx) = mpsc::channel();
        let id = self.next_id();
        self.subscribers.push(Subscriber { id, tx });
        (id, rx, self.snapshot())
    }

    /// Stop a subscriber's stream.
    pub fn unsubscribe(&mut self, id: u64) {
        self.subscribers.retain(|s| s.id != id);
    }

    /// Number of live subscribers (the page's "presence" count).
    pub fn subscribers(&self) -> usize {
        self.subscribers.len()
    }

    /// Pair a new session with the pairing code. The token is returned once;
    /// the code rotates; a run of wrong codes locks pairing for ten seconds.
    pub fn pair(
        &mut self,
        code: &str,
        role: Role,
        name: &str,
        want: Option<Vec<&str>>,
    ) -> Result<(Pairing, u64), (&'static str, String)> {
        let id = self.next_id();
        match self
            .sessions
            .pair(code, role, name, want, self.now_ms(), id)
        {
            Ok(p) => {
                let ev = self
                    .emit(
                        "session.open",
                        Json::obj(vec![
                            ("id", Json::i(p.session.id as i64)),
                            ("name", Json::s(p.session.name.clone())),
                            ("role", Json::s(p.session.role.name())),
                            (
                                "perms",
                                Json::arr(
                                    p.session.perms.names().into_iter().map(Json::s).collect(),
                                ),
                            ),
                            ("token_hash", Json::s(hex_encode(&p.session.token_hash))),
                        ]),
                    )
                    .map_err(|e| bad("io", e.to_string()))?;
                let new = Sessions::generate_code();
                let file = self.cfg.state_dir.join(PAIRING_FILE);
                self.set_code(&new, &file)
                    .map_err(|e| bad("io", e.to_string()))?;
                self.emit_as(
                    &format!("{}#{}", p.session.role, p.session.id),
                    "presence.join",
                    Json::obj(vec![
                        ("session", Json::i(p.session.id as i64)),
                        ("sessions", Json::i(self.sessions.len() as i64)),
                    ]),
                )
                .map_err(|e| bad("io", e.to_string()))?;
                Ok((p, ev.seq))
            }
            Err(e) => {
                let _ = self.emit(
                    "pairing.failed",
                    Json::obj(vec![
                        ("failures", Json::i(self.sessions.failures as i64)),
                        ("lock_until_ms", Json::i(self.sessions.lock_until_ms as i64)),
                        ("why", e.to_json()),
                    ]),
                );
                Err((e.code(), e.to_string()))
            }
        }
    }

    /// The session a bearer token belongs to.
    pub fn resolve_token(&self, token: &str) -> Option<u64> {
        self.sessions.resolve(token)
    }

    /// The pairing code, for `qroomd pair --show` (needs filesystem access).
    pub fn pairing_code(&self) -> Option<String> {
        std::fs::read_to_string(self.cfg.state_dir.join(PAIRING_FILE))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    fn gate(&mut self, action: &str, args: &Json, sid: u64, role: Role) -> Gate {
        if self.cfg.approval == ApprovalPolicy::Off || role == Role::Owner {
            return Gate::Allowed;
        }
        let now = self.now_ms();
        let digest = sha256_parts(&[action.as_bytes(), args.to_string().as_bytes()]);
        if let Some(i) = self.approvals.iter().position(|a| {
            a.requester == sid && a.digest == digest && a.decided.is_some() && a.expires_ms > now
        }) {
            let a = self.approvals.remove(i);
            return if a.decided.map(|d| d.0).unwrap_or(false) {
                Gate::Allowed
            } else {
                Gate::Denied
            };
        }
        if let Some(a) = self.approvals.iter().find(|a| {
            a.requester == sid && a.digest == digest && a.decided.is_none() && a.expires_ms > now
        }) {
            return Gate::Pending(a.id);
        }
        let id = self.next_id();
        let (ttl, created, requester) = (self.cfg.approval_ttl_ms, now, sid);
        match self.emit(
            "approval.request",
            Json::obj(vec![
                ("id", Json::i(id as i64)),
                ("action", Json::s(action)),
                ("digest", Json::s(hex_encode(&digest))),
                ("requester", Json::i(requester as i64)),
                ("ttl_ms", Json::i(ttl as i64)),
            ]),
        ) {
            Ok(_) => {
                self.approvals.push(Approval {
                    id,
                    action: action.to_string(),
                    digest,
                    requester,
                    created_ms: created,
                    expires_ms: created + ttl,
                    decided: None,
                });
                Gate::Pending(id)
            }
            Err(e) => Gate::Failed("io", e.to_string()),
        }
    }

    /// Call an action as `session` (`None` = not paired). Every action in
    /// [`ACTIONS`] goes through here, including the forge's own steps.
    pub fn call(&mut self, action: &str, args: Json, session: Option<u64>) -> Receipt {
        let seq0 = self.log.len() as u64;
        let Some(spec) = action_spec(action) else {
            return Receipt::fail(
                seq0,
                "unknown_action",
                format!("no action {action:?}; the snapshot lists the actions"),
            );
        };
        let now = self.now_ms();
        let Some(sess) = session.and_then(|id| self.sessions.get_mut(id)) else {
            return Receipt::fail(
                seq0,
                "unauthenticated",
                "pair first (POST /session) and send the bearer token",
            );
        };
        if !sess.perms.has(spec.perm) {
            return Receipt::fail(
                seq0,
                "forbidden",
                format!(
                    "this session ({:?}) may not call {action}; it needs {}",
                    sess.role,
                    spec.perm.name()
                ),
            );
        }
        let (sid, role) = (sess.id, sess.role);
        sess.last_seen_ms = now;
        if action == "shell.exec" && !self.cfg.shell_enabled {
            return Receipt::fail(seq0, "shell_disabled", "shell.exec is off for this kernel; start qroomd with --shell to enable it (approvals still apply)");
        }
        if spec.dangerous {
            match self.gate(action, &args, sid, role) {
                Gate::Allowed => {}
                Gate::Denied => {
                    return Receipt::fail(seq0, "approval_denied", "the owner declined this call")
                }
                Gate::Pending(id) => return Receipt::pending(self.log.len() as u64, id),
                Gate::Failed(c, m) => return Receipt::fail(seq0, c, m),
            }
        }
        // The zoo danger gate: on a profiled board, operating a gated pin or
        // running a gated pipeline stage waits for the owner's approval too,
        // and everything gated is refused while the room is latched to a stop.
        let gated_zoo = match (self.profile.as_ref(), action) {
            (Some(p), "hal.write") | (Some(p), "hal.pwm") => {
                args.str("pin").is_some_and(|pin| p.gates_pin(pin))
            }
            (Some(_), "pipeline.stage") => self.pipeline_stage_gated(&args),
            _ => false,
        };
        if gated_zoo {
            let blocked = self.latched && !self.zoo_latch_clear_ok(action, &args);
            if blocked {
                return Receipt::fail(
                    seq0,
                    "latched",
                    "the room is latched to a stop: gated acts wait for the keyed reset",
                );
            }
            match self.gate(action, &args, sid, role) {
                Gate::Allowed => {}
                Gate::Denied => {
                    return Receipt::fail(seq0, "approval_denied", "the owner declined this call")
                }
                Gate::Pending(id) => return Receipt::pending(self.log.len() as u64, id),
                Gate::Failed(c, m) => return Receipt::fail(seq0, c, m),
            }
        }
        let actor = format!("{role}#{sid}");
        let result = match action {
            "board.profile" => Ok(self.board.to_json()),
            "vitality.read" => Ok(self.act_vitality()),
            "mcu.info" => Ok(self.bridge.info().to_json()),
            "hal.read" => self.act_hal_read(&args),
            "hal.write" => self.act_hal_write(&args),
            "hal.pwm" => self.act_hal_pwm(&args),
            "pipeline.stage" => self.act_pipeline_stage(&args, &actor, gated_zoo),
            "sensor.read" => self.act_sensor(&args),
            "app.list" => Ok(self.act_app_list()),
            "app.install" => self.act_install(&args, &actor),
            "app.trial" => self.act_trial(&actor),
            "app.promote" => self.act_promote(&actor),
            "app.rollback" => {
                self.do_rollback(args.str("reason").unwrap_or("operator").to_string(), &actor)
            }
            "log.read" => self.act_log_read(&args),
            "log.head" => {
                let head = Json::obj(vec![
                    ("events", Json::i(self.log.len() as i64)),
                    ("head", Json::s(hex_encode(&self.log.head()))),
                    ("verified", Json::Bool(self.log.verify())),
                ]);
                Ok(head)
            }
            "fs.list" => self.act_fs_list(&args),
            "fs.read" => self.act_fs_read(&args),
            "fs.write" => self.act_fs_write(&args),
            "model.infer" => self.act_model_infer(&args),
            "shell.exec" => self.act_shell(&args),
            "approval.list" => Ok(Json::obj(vec![(
                "approvals",
                Json::arr(self.approvals.iter().map(approval_json).collect()),
            )])),
            "approval.decide" => self.act_approval_decide(&args, sid),
            "session.whoami" => Ok(self.sessions.get(sid).map_or(Json::Null, |s| s.to_json())),
            "session.close" => self.act_session_close(sid, &actor),
            _ => Err(bad(
                "unknown_action",
                format!("{action:?} is listed but not implemented"),
            )),
        };
        let seq = self.log.len() as u64;
        match result {
            Ok(v) => Receipt::ok(seq, v),
            Err((code, msg)) => Receipt::fail(seq, code, msg),
        }
    }

    fn act_vitality(&self) -> Json {
        let (sample, sev) = self
            .vitality
            .last()
            .map_or((Json::Null, 0.0), |(v, s)| (v.to_json(), s));
        Json::obj(vec![
            ("band", Json::s(self.vitality.band().name().0)),
            ("meaning", Json::s(self.vitality.band().name().1)),
            ("severity", Json::n(sev as f64)),
            ("directive", Json::s(self.vitality.directive().name())),
            ("changes", Json::i(self.vitality.changes() as i64)),
            ("sample", sample),
        ])
    }

    fn act_hal_read(&self, args: &Json) -> ActResult {
        let pin = args
            .str("pin")
            .ok_or_else(|| bad("bad_args", "hal.read needs {pin}"))?;
        self.bridge.read(pin).map(|s| s.to_json()).map_err(hal_fail)
    }

    fn act_hal_write(&mut self, args: &Json) -> ActResult {
        let pin = args
            .str("pin")
            .ok_or_else(|| bad("bad_args", "hal.write needs {pin, level}"))?;
        let level = args
            .str("level")
            .and_then(Level::parse)
            .ok_or_else(|| bad("bad_args", "hal.write needs level low|high|float"))?;
        self.bridge.write(pin, level).map_err(hal_fail)?;
        self.observe("operate", vec![("pin", Json::s(pin))]);
        Ok(self
            .bridge
            .read(pin)
            .map(|s| s.to_json())
            .unwrap_or(Json::Null))
    }

    fn act_hal_pwm(&mut self, args: &Json) -> ActResult {
        let pin = args
            .str("pin")
            .ok_or_else(|| bad("bad_args", "hal.pwm needs {pin, duty}"))?;
        let duty = args
            .uint("duty")
            .filter(|d| *d <= 255)
            .ok_or_else(|| bad("bad_args", "hal.pwm needs duty 0..=255"))? as u8;
        if let Some((min, max)) = self.profile.as_ref().and_then(|p| p.range_of(pin)) {
            if (duty as u32) < min || (duty as u32) > max {
                return Err(bad(
                    "out_of_range",
                    format!("pin {pin} accepts duty {min}..={max}; {duty} is past its stop"),
                ));
            }
        }
        self.bridge.pwm(pin, duty).map_err(hal_fail)?;
        self.observe("operate", vec![("pin", Json::s(pin))]);
        Ok(self
            .bridge
            .read(pin)
            .map(|s| s.to_json())
            .unwrap_or(Json::Null))
    }

    /// While latched, gated acts are refused — except the stage that
    /// clears the latch itself, which must reach its key and approval checks.
    fn zoo_latch_clear_ok(&self, action: &str, args: &Json) -> bool {
        match (self.profile.as_ref(), action, args.str("stage")) {
            (Some(p), "pipeline.stage", Some(stage)) => {
                p.danger.latch_clear_stage.as_deref() == Some(stage)
            }
            _ => false,
        }
    }

    /// Whether a pipeline.stage call touches anything approval-gated.
    /// A stage the profile names ungated (the estop stage: safety law) is
    /// never gated, not even when its ops drive gated pins to safety.
    fn pipeline_stage_gated(&self, args: &Json) -> bool {
        let Some(p) = &self.profile else {
            return false;
        };
        let Some(stage) = args.str("stage") else {
            return false;
        };
        if p.stage_ungated(stage) {
            return false;
        }
        if p.stage_gated(stage) {
            return true;
        }
        args.list("ops").is_some_and(|ops| {
            ops.iter()
                .filter_map(|o| o.str("pin"))
                .any(|pin| p.gates_pin(pin))
        })
    }

    /// Record a zoo pipeline stage: validate against the profile, run the
    /// ops, append the stage event. The spreadsheet view reads these events;
    /// the observation frame appended with them carries the pin truth.
    fn act_pipeline_stage(&mut self, args: &Json, actor: &str, was_gated: bool) -> ActResult {
        let Some(p) = self.profile.clone() else {
            return Err(bad(
                "no_profile",
                "this room runs no zoo profile: pipeline.stage needs serve --sim-profile NAME",
            ));
        };
        let stage = args
            .str("stage")
            .ok_or_else(|| bad("bad_args", "pipeline.stage needs {stage, note?, ops?}"))?;
        let Some(index) = p.stage_index(stage) else {
            return Err(bad(
                "unknown_stage",
                format!(
                    "no stage {stage:?} on {}; the pipeline is {}",
                    p.id,
                    p.pipeline.join(" -> ")
                ),
            ));
        };
        if self.latched
            && !p.stage_ungated(stage)
            && p.danger.latch_clear_stage.as_deref() != Some(stage)
        {
            let clear = p
                .danger
                .latch_clear_stage
                .as_deref()
                .unwrap_or("the reset stage");
            return Err(bad(
                "latched",
                format!("the room is latched to a stop: only {clear} clears it"),
            ));
        }
        if p.stage_keyed(stage) {
            // The sim-key: a pin driven high one call before the stage runs.
            // Honestly a sequence, not a physical key switch.
            let key = p.danger.key_pin.clone().unwrap_or_default();
            let high = self.bridge.read(&key).map_err(hal_fail)?.level == Some(Level::High);
            if !high {
                return Err(bad(
                    "key_required",
                    format!(
                        "stage {stage:?} needs the sim-key {key} driven high first: two calls, the key then the stage"
                    ),
                ));
            }
        }
        let ops: Vec<Json> = args.list("ops").map(|l| l.to_vec()).unwrap_or_default();
        let mut done: Vec<Json> = Vec::new();
        for op in &ops {
            let pin = op.str("pin").ok_or_else(|| {
                bad(
                    "bad_args",
                    "every pipeline.stage op needs {pin, duty} or {pin, level}",
                )
            })?;
            let present = p.board.mcu.as_ref().is_some_and(|m| m.pin(pin).is_some());
            if !present {
                return Err(bad("no_pin", format!("no pin {pin} on the {} board", p.id)));
            }
            if let Some(duty) = op.uint("duty") {
                if duty > 255 {
                    return Err(bad(
                        "bad_args",
                        format!("op on {pin}: duty must be 0..=255"),
                    ));
                }
                if let Some((min, max)) = p.range_of(pin) {
                    if duty < min || duty > max {
                        return Err(bad(
                            "out_of_range",
                            format!(
                                "pin {pin} accepts duty {min}..={max}; {duty} is past its stop"
                            ),
                        ));
                    }
                }
                self.bridge.pwm(pin, duty as u8).map_err(hal_fail)?;
                done.push(Json::obj(vec![
                    ("pin", Json::s(pin)),
                    ("duty", Json::i(duty as i64)),
                ]));
            } else if let Some(level) = op.str("level").and_then(Level::parse) {
                self.bridge.write(pin, level).map_err(hal_fail)?;
                done.push(Json::obj(vec![
                    ("pin", Json::s(pin)),
                    ("level", Json::s(level.name())),
                ]));
            } else {
                return Err(bad(
                    "bad_args",
                    "every pipeline.stage op needs {pin, duty} or {pin, level}",
                ));
            }
        }
        let latched_after = if p.danger.latch_on_stage.as_deref() == Some(stage) {
            true
        } else if p.danger.latch_clear_stage.as_deref() == Some(stage) {
            false
        } else {
            self.latched
        };
        let touches_gated = done
            .iter()
            .filter_map(|d| d.str("pin"))
            .any(|pin| p.gates_pin(pin));
        self.emit_as(
            actor,
            "pipeline.stage",
            Json::obj(vec![
                ("stage", Json::s(stage)),
                ("index", Json::i(index as i64)),
                ("of", Json::i(p.pipeline.len() as i64)),
                (
                    "note",
                    args.str("note")
                        .map_or(Json::Null, |n| Json::s(n.to_string())),
                ),
                ("ops", Json::arr(done)),
                (
                    "gated",
                    Json::Bool(!p.stage_ungated(stage) && (was_gated || touches_gated)),
                ),
                ("latched", Json::Bool(self.latched)),
                ("latched_after", Json::Bool(latched_after)),
            ]),
        )
        .map_err(|e| bad("io", e.to_string()))?;
        self.observe("stage", vec![("stage", Json::s(stage))]);
        Ok(Json::obj(vec![
            ("stage", Json::s(stage)),
            ("latched", Json::Bool(self.latched)),
            ("mcu", self.bridge.info().to_json()),
        ]))
    }

    /// Append one observation frame to the side tape (`observations.jsonl`):
    /// the same line discipline as the room log — `<json> <hash>` chained —
    /// but frames, not decisions. Best-effort: a frame that cannot be written
    /// is dropped (the tape shows a gap; its chain stays valid). A frame
    /// identical to the last one is not appended twice.
    fn observe(&mut self, trigger: &str, extra: Vec<(&'static str, Json)>) {
        let Some(log) = self.obs.as_mut() else {
            return;
        };
        let mut data: Vec<(&str, Json)> = vec![
            ("trigger", Json::s(trigger)),
            ("mcu", self.bridge.info().to_json()),
        ];
        data.extend(extra);
        let j = Json::obj(data);
        if self.obs_last.as_deref() == Some(j.to_string().as_str()) {
            return;
        }
        if let Ok((ev, h)) = log.append_hashed(
            "obs.frame",
            "system",
            j.clone(),
            Stamp::now(self.clock.as_ref()),
        ) {
            self.obs_last = Some(j.to_string());
            let mut wire = ev.to_wire(&h);
            wire.set_in_place("observation", Json::Bool(true));
            self.subscribers.retain(|s| s.tx.send(wire.clone()).is_ok());
        }
    }

    fn act_sensor(&mut self, args: &Json) -> ActResult {
        let bus =
            args.uint("bus")
                .ok_or_else(|| bad("bad_args", "sensor.read needs {bus, addr}"))? as u8;
        let addr =
            args.uint("addr")
                .ok_or_else(|| bad("bad_args", "sensor.read needs {bus, addr}"))? as u8;
        let raw = self.bridge.sensor(bus, addr).map_err(hal_fail)?;
        Ok(Json::obj(vec![
            ("bus", Json::i(bus as i64)),
            ("addr", Json::i(addr as i64)),
            ("raw", Json::n(raw)),
            ("unit", Json::s("counts")),
        ]))
    }

    fn deployed_json(d: &Deployed) -> Json {
        Json::obj(vec![
            ("app", Json::s(d.app.clone())),
            ("version", Json::s(d.version.clone())),
            ("digest", Json::s(d.digest.clone())),
            ("slot", Json::s(d.slot.name())),
            ("watchdog_ms", Json::i(d.watchdog_ms as i64)),
        ])
    }

    fn act_app_list(&self) -> Json {
        let named = |d: &Option<Deployed>| d.as_ref().map(|x| x.app.clone());
        let (active_app, previous_app, staged_app) = (
            named(&self.active),
            named(&self.previous),
            named(&self.staged),
        );
        let state_of = |app: &str| {
            if active_app.as_deref() == Some(app) {
                "active"
            } else if previous_app.as_deref() == Some(app) {
                "previous"
            } else if staged_app.as_deref() == Some(app) {
                "staged"
            } else {
                "installed"
            }
        };
        let apps: Vec<Json> = self
            .apps
            .values()
            .map(|r| {
                let ui: Vec<Json> = r
                    .manifest
                    .ui
                    .iter()
                    .map(|w| {
                        Json::obj(vec![
                            ("kind", Json::s(w.kind.name())),
                            ("label", Json::s(w.label.clone())),
                            ("action", Json::s(w.action.clone())),
                            ("args", w.args.clone()),
                        ])
                    })
                    .collect();
                let mut v = Json::obj(vec![
                    ("app", Json::s(r.manifest.app.clone())),
                    ("version", Json::s(r.manifest.version.clone())),
                    ("title", Json::s(r.manifest.title.clone())),
                    (
                        "components",
                        Json::arr(
                            r.manifest
                                .components
                                .iter()
                                .map(|c| Json::s(c.name()))
                                .collect(),
                        ),
                    ),
                    ("needs", r.manifest.needs.to_json()),
                    ("digest", r.digest.clone().map_or(Json::Null, Json::s)),
                    ("installed_ms", Json::i(r.installed_ms as i64)),
                    ("state", Json::s(state_of(&r.manifest.app))),
                    ("ui", Json::arr(ui)),
                ]);
                if let Some(m) = r.manifest.health.as_ref() {
                    v.set_in_place("tests", Json::i(m.tests.len() as i64));
                }
                v
            })
            .collect();
        Json::obj(vec![
            ("apps", Json::arr(apps)),
            (
                "staged",
                self.staged.as_ref().map_or(Json::Null, Self::deployed_json),
            ),
            (
                "active",
                self.active.as_ref().map_or(Json::Null, Self::deployed_json),
            ),
            (
                "previous",
                self.previous
                    .as_ref()
                    .map_or(Json::Null, Self::deployed_json),
            ),
            (
                "last_trial",
                self.last_trial
                    .as_ref()
                    .map_or(Json::Null, TrialReport::to_json),
            ),
        ])
    }

    fn act_install(&mut self, args: &Json, actor: &str) -> ActResult {
        let mj = args
            .get("manifest")
            .ok_or_else(|| bad("bad_args", "app.install needs {manifest, sketch?}"))?;
        let m = Manifest::from_json(mj).map_err(|e| bad("manifest_invalid", e.to_string()))?;
        m.validate()
            .map_err(|e| bad("manifest_invalid", e.to_string()))?;
        let fit = m.fit(&self.board);
        if !fit.ok() {
            return Err(bad(
                "does_not_fit",
                format!(
                    "the app does not fit {}: {}",
                    self.board.model,
                    fit.to_json()
                ),
            ));
        }
        let mut digest = None;
        if m.has(&Component::Mcu) {
            let sketch = args
                .get("sketch")
                .ok_or_else(|| bad("bad_args", "an app with an MCU component needs a sketch"))?;
            let img = compile_sketch(sketch, &self.board)
                .map_err(|e| bad("sketch_invalid", e.to_string()))?;
            if img.flash_kb() > m.flash_kb {
                return Err(bad("flash_understated", format!("the manifest claims {} kB of flash but the image takes {} kB ({} bytes); state at least the real size", m.flash_kb, img.flash_kb(), img.size_bytes())));
            }
            let undeclared: Vec<&str> = m
                .needs
                .missing(&img.claims().caps)
                .iter()
                .map(|c| c.name())
                .collect();
            if !undeclared.is_empty() {
                return Err(bad(
                    "needs_missing",
                    format!(
                        "the sketch uses {} but the manifest does not declare them in needs",
                        undeclared.join(", ")
                    ),
                ));
            }
            self.images
                .put(&img)
                .map_err(|e| bad("io", e.to_string()))?;
            self.bridge
                .flash(Slot::Stage, img.clone())
                .map_err(hal_fail)?;
            digest = Some(img.digest_hex());
        }
        self.emit_as(
            actor,
            "app.install",
            Json::obj(vec![
                ("manifest", m.to_json()),
                ("digest", digest.clone().map_or(Json::Null, Json::s)),
                ("fit", fit.to_json()),
            ]),
        )
        .map_err(|e| bad("io", e.to_string()))?;
        Ok(Json::obj(vec![
            ("app", Json::s(m.app.clone())),
            ("version", Json::s(m.version.clone())),
            ("digest", digest.map_or(Json::Null, Json::s)),
            ("fit", fit.to_json()),
            ("next", Json::s("app.trial")),
        ]))
    }

    /// Run the staged app's tests against the MCU. Returns the report.
    fn act_trial(&mut self, actor: &str) -> ActResult {
        let Some(staged) = self.staged.clone() else {
            return Err(bad(
                "nothing_staged",
                "nothing is in the stage slot; app.install first",
            ));
        };
        if self.trial.is_some() {
            return Err(bad("trial_in_progress", "a trial is already running"));
        }
        let Some(rec) = self.apps.get(&staged.app) else {
            return Err(bad(
                "nothing_staged",
                format!("app {} is not installed", staged.app),
            ));
        };
        let Some(health) = rec.manifest.health.clone() else {
            return Err(bad("nothing_staged", "the staged app has no health checks"));
        };
        let boot = self.bridge.boot(Slot::Stage);
        self.emit_as(actor, "deploy.trial.begin", Self::deployed_json(&staged))
            .map_err(|e| bad("io", e.to_string()))?;
        let report = match boot {
            Ok(()) => run_hil(
                &mut *self.bridge,
                &staged.app,
                &staged.version,
                &staged.digest,
                &health,
            ),
            Err(e) => TrialReport {
                app: staged.app.clone(),
                version: staged.version.clone(),
                digest: staged.digest.clone(),
                pass: false,
                cases: health
                    .tests
                    .iter()
                    .map(|t| CaseResult {
                        name: t.name.clone(),
                        ok: false,
                        detail: format!("not run: boot refused: {e}"),
                    })
                    .collect(),
                heartbeat_ok: false,
                ticks: 0,
                duration_ms: 0,
                fault: Some(format!("boot refused: {e}")),
            },
        };
        let rj = report.to_json();
        self.emit_as(
            actor,
            "deploy.trial.end",
            Json::obj(vec![("report", rj.clone())]),
        )
        .map_err(|e| bad("io", e.to_string()))?;
        // The trial is over: the board goes back to the way the log says it is,
        // so a candidate never keeps running because nobody promoted it.
        if let Err(e) = self.restore() {
            let _ = self.emit(
                "mcu.restore_failed",
                Json::obj(vec![("error", e.to_json())]),
            );
        }
        self.observe("deploy", vec![]);
        Ok(rj)
    }

    /// Boot the active app again, or stop the MCU's sketch when nothing is
    /// active. Called after a trial and at start.
    fn restore(&mut self) -> Result<(), HalError> {
        match self.active.clone() {
            Some(a) => {
                let r = self.bridge.recover(a.slot);
                if r.is_ok() {
                    self.arm_watchdog(a.watchdog_ms);
                }
                r
            }
            None => self.bridge.idle(),
        }
    }

    fn act_promote(&mut self, actor: &str) -> ActResult {
        let Some(staged) = self.staged.clone() else {
            return Err(bad("nothing_staged", "nothing is in the stage slot"));
        };
        let Some(trial) = &self.last_trial else {
            return Err(bad(
                "no_trial",
                "the staged build has not been tried; app.trial first",
            ));
        };
        if trial.digest != staged.digest {
            return Err(bad(
                "trial_stale",
                format!(
                    "the last trial was of build {} but the staged build is {}; try it again",
                    short(&trial.digest),
                    short(&staged.digest)
                ),
            ));
        }
        if !trial.pass {
            return Err(bad(
                "trial_failed",
                format!(
                    "the staged build failed its trial: {}",
                    trial
                        .cases
                        .iter()
                        .filter(|c| !c.ok)
                        .map(|c| format!("{}: {}", c.name, c.detail))
                        .collect::<Vec<_>>()
                        .join("; ")
                ),
            ));
        }
        let target = self.active.as_ref().map_or(Slot::A, |a| a.slot.other());
        let dep = Deployed {
            slot: target,
            ..staged
        };
        self.emit_as(actor, "deploy.promote.intent", Self::deployed_json(&dep))
            .map_err(|e| bad("io", e.to_string()))?;
        let outcome = match self.images.get(&dep.digest) {
            Some(img) => self
                .bridge
                .flash(target, img)
                .and_then(|_| self.bridge.boot(target)),
            None => Err(HalError::Io("image is not in the store".into())),
        };
        match outcome {
            Ok(()) => {
                self.emit_as(
                    actor,
                    "deploy.promote.commit",
                    Json::obj(vec![("slot", Json::s(target.name()))]),
                )
                .map_err(|e| bad("io", e.to_string()))?;
                let wd = dep.watchdog_ms;
                self.arm_watchdog(wd);
                self.observe("deploy", vec![]);
                Ok(Json::obj(vec![
                    (
                        "active",
                        Self::deployed_json(
                            self.active
                                .as_ref()
                                .ok_or_else(|| bad("io", "promotion did not take"))?,
                        ),
                    ),
                    (
                        "previous",
                        self.previous
                            .as_ref()
                            .map_or(Json::Null, Self::deployed_json),
                    ),
                    ("watchdog_ms", Json::i(wd as i64)),
                ]))
            }
            Err(e) => {
                self.emit_as(
                    actor,
                    "deploy.promote.abandon",
                    Json::obj(vec![("reason", Json::s(e.to_string()))]),
                )
                .map_err(|io| bad("io", io.to_string()))?;
                // Put the running app back if the attempt disturbed the MCU.
                if let Some(a) = self.active.clone() {
                    let _ = self.bridge.recover(a.slot);
                }
                Err(bad("promote_failed", e.to_string()))
            }
        }
    }

    fn do_rollback(&mut self, reason: String, actor: &str) -> ActResult {
        let Some(from) = self.active.clone() else {
            return Err(bad("nothing_running", "nothing is running"));
        };
        let fault = self.bridge.info().last_fault;
        let Some(to) = self.previous.clone() else {
            // No fallback: the app is stopped. The sketch must really stop, or
            // "nothing is active" would be a lie told while pins still move.
            self.bridge.idle().map_err(hal_fail)?;
            self.emit_as(
                actor,
                "deploy.rollback",
                Json::obj(vec![
                    ("reason", Json::s(reason.clone())),
                    ("from", Self::deployed_json(&from)),
                    ("to", Json::Null),
                    ("fault", fault.map_or(Json::Null, Json::s)),
                ]),
            )
            .map_err(|e| bad("io", e.to_string()))?;
            self.observe("deploy", vec![]);
            return Ok(Json::obj(vec![
                ("active", Json::Null),
                ("previous", Json::Null),
                ("reason", Json::s(reason)),
            ]));
        };
        if self.images.get(&to.digest).is_none() {
            return Err(bad(
                "rollback_failed",
                format!(
                    "the fallback image {} is not in the store",
                    short(&to.digest)
                ),
            ));
        }
        self.bridge
            .recover(to.slot)
            .map_err(|e| bad("rollback_failed", e.to_string()))?;
        self.emit_as(
            actor,
            "deploy.rollback",
            Json::obj(vec![
                ("reason", Json::s(reason.clone())),
                ("from", Self::deployed_json(&from)),
                ("to", Self::deployed_json(&to)),
                ("fault", fault.map_or(Json::Null, Json::s)),
            ]),
        )
        .map_err(|e| bad("io", e.to_string()))?;
        let wd = to.watchdog_ms;
        self.arm_watchdog(wd);
        self.observe("deploy", vec![]);
        Ok(Json::obj(vec![
            ("active", Self::deployed_json(&to)),
            ("previous", Json::Null),
            ("reason", Json::s(reason)),
        ]))
    }

    fn act_log_read(&self, args: &Json) -> ActResult {
        let since = args.uint("since").unwrap_or(0) as u64;
        let limit = args.uint("limit").unwrap_or(200).min(5_000) as usize;
        let mut out = Vec::new();
        for (ev, h) in self.log.events_hashed().skip(since as usize) {
            if out.len() >= limit {
                break;
            }
            out.push(ev.to_wire(h));
        }
        let to = since + out.len() as u64;
        Ok(Json::obj(vec![
            ("events", Json::arr(out)),
            ("from", Json::i(since as i64)),
            ("to", Json::i(to as i64)),
            ("total", Json::i(self.log.len() as i64)),
        ]))
    }

    fn act_fs_list(&self, args: &Json) -> ActResult {
        let files = self
            .workspace
            .list(args.str("prefix").unwrap_or(""))
            .map_err(|e| bad(e.code(), e.to_string()))?;
        Ok(Json::obj(vec![(
            "files",
            Json::arr(files.into_iter().map(Json::s).collect()),
        )]))
    }

    fn act_fs_read(&self, args: &Json) -> ActResult {
        let path = args
            .str("path")
            .ok_or_else(|| bad("bad_args", "fs.read needs {path}"))?;
        let content = self
            .workspace
            .read(path)
            .map_err(|e| bad(e.code(), e.to_string()))?;
        Ok(Json::obj(vec![
            ("path", Json::s(path)),
            ("content", Json::s(content)),
        ]))
    }

    fn act_fs_write(&self, args: &Json) -> ActResult {
        let path = args
            .str("path")
            .ok_or_else(|| bad("bad_args", "fs.write needs {path, content}"))?;
        let content = args
            .str("content")
            .ok_or_else(|| bad("bad_args", "fs.write needs {path, content}"))?;
        self.workspace
            .write(path, content)
            .map_err(|e| bad(e.code(), e.to_string()))?;
        Ok(Json::obj(vec![
            ("path", Json::s(path)),
            ("bytes", Json::i(content.len() as i64)),
        ]))
    }

    fn act_shell(&self, args: &Json) -> ActResult {
        let cmd = args
            .str("cmd")
            .ok_or_else(|| bad("bad_args", "shell.exec needs {cmd, timeout_ms?}"))?;
        let timeout = args
            .uint("timeout_ms")
            .map_or(MAX_TIMEOUT_MS, |t| t as u64)
            .min(MAX_TIMEOUT_MS);
        let r = exec(cmd, self.workspace.root(), timeout).map_err(|e| bad("shell_failed", e))?;
        Ok(r.to_json())
    }

    fn act_approval_decide(&mut self, args: &Json, by: u64) -> ActResult {
        let id = args
            .uint("id")
            .ok_or_else(|| bad("bad_args", "approval.decide needs {id, approve}"))?
            as u64;
        let approve = args
            .bool("approve")
            .ok_or_else(|| bad("bad_args", "approval.decide needs {id, approve}"))?;
        let a = self
            .approvals
            .iter()
            .find(|a| a.id == id)
            .ok_or_else(|| bad("not_found", format!("no approval #{id}")))?;
        if a.decided.is_some() {
            return Err(bad(
                "already_decided",
                format!("approval #{id} was already decided"),
            ));
        }
        if a.expires_ms <= self.now_ms() {
            return Err(bad("expired", format!("approval #{id} expired")));
        }
        let action = a.action.clone();
        self.emit(
            "approval.decide",
            Json::obj(vec![
                ("id", Json::i(id as i64)),
                ("approve", Json::Bool(approve)),
                ("by", Json::i(by as i64)),
            ]),
        )
        .map_err(|e| bad("io", e.to_string()))?;
        if let Some(a) = self.approvals.iter_mut().find(|a| a.id == id) {
            a.decided = Some((approve, by));
        }
        Ok(Json::obj(vec![
            ("id", Json::i(id as i64)),
            ("approve", Json::Bool(approve)),
            ("action", Json::s(action)),
        ]))
    }

    fn act_session_close(&mut self, sid: u64, actor: &str) -> ActResult {
        self.emit_as(
            actor,
            "session.close",
            Json::obj(vec![("id", Json::i(sid as i64))]),
        )
        .map_err(|e| bad("io", e.to_string()))?;
        self.emit(
            "presence.leave",
            Json::obj(vec![
                ("session", Json::i(sid as i64)),
                ("sessions", Json::i(self.sessions.len() as i64)),
            ]),
        )
        .map_err(|e| bad("io", e.to_string()))?;
        Ok(Json::obj(vec![("closed", Json::i(sid as i64))]))
    }

    /// Run the forge loop as `session`. Refuses when approvals are required
    /// (an unattended loop cannot wait for a human) or when the room is hot.
    pub fn forge(
        &mut self,
        task: &ForgeTask,
        model: Option<Arc<dyn Model + Send + Sync>>,
        session: u64,
    ) -> Result<Trace, Receipt> {
        let seq0 = self.log.len() as u64;
        let Some(sess) = self.sessions.get(session) else {
            return Err(Receipt::fail(seq0, "unauthenticated", "pair first"));
        };
        if !(sess.perms.has(Perm::ModelInfer) && sess.perms.has(Perm::Promote)) {
            return Err(Receipt::fail(
                seq0,
                "forbidden",
                "forge needs model_infer and promote permissions",
            ));
        }
        if self.cfg.approval == ApprovalPolicy::Required {
            return Err(Receipt::fail(seq0, "forge_needs_approval_off", "the forge runs unattended; start the kernel with approval=off, or drive it step by step through app.install / app.trial / app.promote with approvals"));
        }
        match directive(self.vitality.band()) {
            qroom_core::vitality::Directive::Continue => {}
            qroom_core::vitality::Directive::Defer => {
                return Err(Receipt::fail(
                    seq0,
                    "forge_deferred",
                    "the room is hot; forge runs wait until it cools (vitality.read)",
                ))
            }
            qroom_core::vitality::Directive::Refuse => {
                return Err(Receipt::fail(
                    seq0,
                    "forge_refused",
                    "the room is too hot or too tight; no new work until it clears",
                ))
            }
        }
        let model: Arc<dyn Model + Send + Sync> = match model.or(self.model.clone()) {
            Some(m) => m,
            None => return Err(Receipt::fail(
                seq0,
                "no_model",
                "no model is configured on this kernel (start qroomd with --model, or pass one)",
            )),
        };
        Ok(forge_run(self, task, model.as_ref(), session))
    }

    /// The model this kernel may spend calls on.
    pub fn set_model(&mut self, model: Option<Arc<dyn Model + Send + Sync>>) {
        self.model = model;
    }

    /// The model this kernel may spend calls on, if any.
    pub fn model(&self) -> Option<&Arc<dyn Model + Send + Sync>> {
        self.model.as_ref()
    }

    fn act_model_infer(&self, args: &Json) -> ActResult {
        let model = self.model.as_ref().ok_or_else(|| {
            bad(
                "no_model",
                "no model is configured on this kernel (start qroomd with --model)",
            )
        })?;
        let system = args
            .str("system")
            .ok_or_else(|| bad("bad_args", "model.infer needs {system, user}"))?;
        let user = args
            .str("user")
            .ok_or_else(|| bad("bad_args", "model.infer needs {system, user}"))?;
        let text = model
            .complete(system, user)
            .map_err(|e| bad("model_failed", e.to_string()))?;
        Ok(Json::obj(vec![
            ("model", Json::s(model.name())),
            ("text", Json::s(text)),
        ]))
    }

    /// Record a trace in experience memory and the log.
    pub fn record_trace(&mut self, trace: &Trace, actor: &str) -> io::Result<()> {
        let stored = match self.experience.as_mut() {
            Some(e) => e.record(trace).map(|_| ()),
            None => Ok(()),
        };
        self.emit_as(actor, "forge.trace", trace.to_json())?;
        stored
    }

    /// The whole room in one object, for pages, CLI and tests.
    pub fn snapshot(&self) -> Json {
        Json::obj(vec![
            ("room", Json::s(self.room_id.clone())),
            ("version", Json::s(env!("CARGO_PKG_VERSION"))),
            ("uptime_ms", Json::i(self.now_ms() as i64)),
            (
                "board",
                Json::obj(vec![
                    ("model", Json::s(self.board.model.clone())),
                    ("source", Json::s(self.board.source.name())),
                    ("arch", Json::s(self.board.arch.clone())),
                    (
                        "mcu",
                        self.board
                            .mcu
                            .as_ref()
                            .map_or(Json::Null, |m| Json::s(m.name.clone())),
                    ),
                    ("caps", self.board.caps.to_json()),
                ]),
            ),
            ("vitality", self.act_vitality()),
            ("mcu", self.bridge.info().to_json()),
            ("apps", self.act_app_list()),
            (
                "approvals",
                Json::arr(self.approvals.iter().map(approval_json).collect()),
            ),
            ("sessions", Json::i(self.sessions.len() as i64)),
            ("subscribers", Json::i(self.subscribers.len() as i64)),
            (
                "log",
                Json::obj(vec![
                    ("events", Json::i(self.log.len() as i64)),
                    ("head", Json::s(hex_encode(&self.log.head()))),
                    ("verified", Json::Bool(self.log.verify())),
                ]),
            ),
            (
                "policy",
                Json::obj(vec![
                    ("approval", Json::s(self.cfg.approval.name())),
                    ("shell", Json::Bool(self.cfg.shell_enabled)),
                ]),
            ),
            (
                "experience",
                self.experience.as_ref().map_or(Json::Null, |e| e.to_json()),
            ),
            ("forge_runs", Json::i(self.forge_runs as i64)),
            (
                "profile",
                self.profile.as_ref().map_or(Json::Null, |p| {
                    Json::obj(vec![
                        ("id", Json::s(p.id.clone())),
                        ("label", Json::s(p.label.clone())),
                        ("sim", Json::s(p.sim.clone())),
                        (
                            "pipeline",
                            Json::arr(p.pipeline.iter().map(|s| Json::s(s.clone())).collect()),
                        ),
                        (
                            "gate_operate_on",
                            Json::arr(
                                p.danger
                                    .gate_operate_on
                                    .iter()
                                    .map(|x| Json::s(x.clone()))
                                    .collect(),
                            ),
                        ),
                        (
                            "gated_stages",
                            Json::arr(
                                p.danger
                                    .gated_stages
                                    .iter()
                                    .map(|x| Json::s(x.clone()))
                                    .collect(),
                            ),
                        ),
                        (
                            "ungated_stages",
                            Json::arr(
                                p.danger
                                    .ungated_stages
                                    .iter()
                                    .map(|x| Json::s(x.clone()))
                                    .collect(),
                            ),
                        ),
                        (
                            "keyed_stages",
                            Json::arr(
                                p.danger
                                    .keyed_stages
                                    .iter()
                                    .map(|x| Json::s(x.clone()))
                                    .collect(),
                            ),
                        ),
                        (
                            "key_pin",
                            p.danger
                                .key_pin
                                .as_ref()
                                .map_or(Json::Null, |k| Json::s(k.clone())),
                        ),
                        ("latched", Json::Bool(self.latched)),
                    ])
                }),
            ),
            (
                "actions",
                Json::arr(
                    ACTIONS
                        .iter()
                        .map(|a| {
                            Json::obj(vec![
                                ("name", Json::s(a.name)),
                                ("perm", Json::s(a.perm.name())),
                                ("dangerous", Json::Bool(a.dangerous)),
                                ("doc", Json::s(a.doc)),
                            ])
                        })
                        .collect(),
                ),
            ),
        ])
    }

    /// A health endpoint body: public, minimal.
    pub fn health(&self) -> Json {
        Json::obj(vec![
            ("ok", Json::Bool(true)),
            ("room", Json::s(self.room_id.clone())),
            ("model", Json::s(self.board.model.clone())),
            ("version", Json::s(env!("CARGO_PKG_VERSION"))),
            ("events", Json::i(self.log.len() as i64)),
            ("mcu", Json::s(self.bridge.info().state.name())),
            (
                "active",
                self.active
                    .as_ref()
                    .map_or(Json::Null, |a| Json::s(a.app.clone())),
            ),
            ("uptime_ms", Json::i(self.now_ms() as i64)),
            (
                "profile",
                self.profile
                    .as_ref()
                    .map_or(Json::Null, |p| Json::s(p.id.clone())),
            ),
        ])
    }
}

fn short(digest: &str) -> &str {
    &digest[..12.min(digest.len())]
}

fn band_from_u32(b: u32) -> Band {
    match b {
        0 => Band::Nominal,
        1 => Band::Warm,
        2 => Band::Hot,
        _ => Band::Critical,
    }
}

/// Run a manifest's hardware-in-the-loop tests on the bridge. Time moves by
/// `bridge.advance`, which is instant in the simulator and real sleep on
/// hardware.
pub fn run_hil(
    bridge: &mut dyn Bridge,
    app: &str,
    version: &str,
    digest: &str,
    health: &Health,
) -> TrialReport {
    let started_tick = bridge.info().tick;
    bridge.advance(health.settle_ms);
    let mut duration_ms = health.settle_ms as u64;
    let mut cases = Vec::new();
    let mut fault = None;
    'cases: for case in &health.tests {
        let mut detail = String::new();
        let ok = 'step: {
            for step in &case.steps {
                let r: Result<(), String> = match step {
                    Step::Set { pin, level } => bridge
                        .stimulate(Stimulus::Pin {
                            pin: pin.clone(),
                            level: *level,
                        })
                        .map_err(|e| format!("cannot drive {pin}: {e}")),
                    Step::Sensor { bus, addr, c } => bridge
                        .stimulate(Stimulus::Sensor {
                            bus: *bus,
                            addr: *addr,
                            c: *c,
                        })
                        .map_err(|e| format!("cannot set sensor {bus}/{addr:#04x}: {e}")),
                    Step::Wait { ms } => {
                        bridge.advance(*ms);
                        duration_ms += *ms as u64;
                        Ok(())
                    }
                    Step::Expect {
                        pin,
                        level,
                        within_ms,
                    } => poll(bridge, pin, *level, *within_ms, &mut duration_ms),
                    Step::ExpectPwm { pin, duty, within } => {
                        poll_pwm(bridge, pin, *duty, *within, &mut duration_ms)
                    }
                };
                let info = bridge.info();
                if info.state == qroom_hal::McuState::Halted {
                    let f = info.last_fault.unwrap_or_default();
                    fault = Some(f.clone());
                    detail = format!("mcu halted: {f}");
                    break 'step false;
                }
                if let Err(e) = r {
                    detail = e;
                    break 'step false;
                }
            }
            true
        };
        cases.push(CaseResult {
            name: case.name.clone(),
            ok,
            detail,
        });
        if !ok {
            break 'cases;
        }
    }
    let ticks = bridge.info().tick.saturating_sub(started_tick);
    let heartbeat_ok = ticks > 0 && bridge.info().state == qroom_hal::McuState::Running;
    TrialReport {
        app: app.to_string(),
        version: version.to_string(),
        digest: digest.to_string(),
        pass: cases.iter().all(|c| c.ok) && heartbeat_ok && fault.is_none(),
        cases,
        heartbeat_ok,
        ticks,
        duration_ms,
        fault,
    }
}

/// Wait up to `within_ms` (10 ms steps) for `pin` to read `level`.
pub fn poll(
    bridge: &mut dyn Bridge,
    pin: &str,
    level: Level,
    within_ms: u32,
    duration_ms: &mut u64,
) -> Result<(), String> {
    let budget = within_ms.max(1);
    let mut waited = 0;
    loop {
        let st = bridge
            .read(pin)
            .map_err(|e| format!("cannot read {pin}: {e}"))?;
        if st.level == Some(level) {
            return Ok(());
        }
        if waited >= budget {
            return Err(format!(
                "{pin} read {}, expected {} within {within_ms} ms",
                st.level.map_or("nothing".into(), |l| l.name().to_string()),
                level.name()
            ));
        }
        let step = 10.min(budget - waited);
        bridge.advance(step);
        waited += step;
        *duration_ms += step as u64;
    }
}

/// Wait up to 300 ms (10 ms steps) for `pin`'s duty to come within `±within` of `duty`.
pub fn poll_pwm(
    bridge: &mut dyn Bridge,
    pin: &str,
    duty: u8,
    within: u8,
    duration_ms: &mut u64,
) -> Result<(), String> {
    for _ in 0..30 {
        let st = bridge
            .read(pin)
            .map_err(|e| format!("cannot read {pin}: {e}"))?;
        if let Some(d) = st.duty {
            if d.abs_diff(duty) <= within {
                return Ok(());
            }
        }
        bridge.advance(10);
        *duration_ms += 10;
    }
    let st = bridge
        .read(pin)
        .map_err(|e| format!("cannot read {pin}: {e}"))?;
    Err(format!(
        "{pin} duty {:?}, expected {duty} ±{within} within 300 ms",
        st.duty
    ))
}

/// The answer to a pairing attempt: the session and its id, or a refusal.
pub type PairReply = Result<(Pairing, u64), (&'static str, String)>;

/// A message to the kernel thread.
pub enum Cmd {
    /// Run an action.
    Call {
        /// Action name.
        action: String,
        /// Arguments.
        args: Json,
        /// Calling session, if paired.
        session: Option<u64>,
        /// Where the receipt goes.
        reply: Sender<Receipt>,
    },
    /// Resolve a bearer token.
    Resolve {
        /// The token.
        token: String,
        /// The session id, if any.
        reply: Sender<Option<u64>>,
    },
    /// Subscribe to the event stream.
    Subscribe {
        /// The stream, its id and a snapshot.
        reply: Sender<(u64, Receiver<Json>, Json)>,
    },
    /// End a subscription.
    Unsubscribe(u64),
    /// A vitality sample.
    Vitality(Vitality),
    /// The snapshot.
    Snapshot {
        /// Where it goes.
        reply: Sender<Json>,
    },
    /// The health body.
    Health {
        /// Where it goes.
        reply: Sender<Json>,
    },
    /// A pairing attempt.
    Pair {
        /// The code presented.
        code: String,
        /// Wanted role.
        role: Role,
        /// Label.
        name: String,
        /// Wanted permissions.
        want: Option<Vec<String>>,
        /// Where the pairing (or refusal) goes.
        reply: Sender<PairReply>,
    },
    /// The pairing code on record.
    PairingCode {
        /// Where it goes.
        reply: Sender<Option<String>>,
    },
    /// Run the forge loop.
    Forge {
        /// What to build.
        task: ForgeTask,
        /// The model to use.
        model: Option<Arc<dyn Model + Send + Sync>>,
        /// The agent session.
        session: u64,
        /// Where the trace (or refusal) goes.
        reply: Sender<Result<Trace, Receipt>>,
    },
    /// Stop.
    Shutdown,
}

/// A handle to a kernel running on its own thread.
#[derive(Debug, Clone)]
pub struct KernelHandle {
    tx: Sender<Cmd>,
    /// The room id.
    pub room_id: String,
    /// The state directory.
    pub state_dir: PathBuf,
}

impl KernelHandle {
    fn send(&self, cmd: Cmd) -> Result<(), &str> {
        self.tx.send(cmd).map_err(|_| "kernel_gone")
    }

    /// Call an action.
    pub fn call(&self, action: &str, args: Json, session: Option<u64>) -> Receipt {
        let (tx, rx) = mpsc::channel();
        if self
            .send(Cmd::Call {
                action: action.to_string(),
                args,
                session,
                reply: tx,
            })
            .is_err()
        {
            return Receipt::fail(0, "kernel_gone", "the kernel thread has stopped");
        }
        rx.recv().unwrap_or_else(|_| {
            Receipt::fail(0, "kernel_gone", "the kernel thread stopped mid-call")
        })
    }

    /// The session a token belongs to.
    pub fn resolve(&self, token: &str) -> Option<u64> {
        let (tx, rx) = mpsc::channel();
        self.send(Cmd::Resolve {
            token: token.to_string(),
            reply: tx,
        })
        .ok()?;
        rx.recv().ok().flatten()
    }

    /// Subscribe: id, stream, snapshot.
    pub fn subscribe(&self) -> Option<(u64, Receiver<Json>, Json)> {
        let (tx, rx) = mpsc::channel();
        self.send(Cmd::Subscribe { reply: tx }).ok()?;
        rx.recv().ok()
    }

    /// End a subscription.
    pub fn unsubscribe(&self, id: u64) {
        let _ = self.send(Cmd::Unsubscribe(id));
    }

    /// The snapshot.
    pub fn snapshot(&self) -> Result<Json, &str> {
        let (tx, rx) = mpsc::channel();
        self.send(Cmd::Snapshot { reply: tx })?;
        rx.recv().map_err(|_| "kernel_gone")
    }

    /// The health body.
    pub fn health(&self) -> Result<Json, &str> {
        let (tx, rx) = mpsc::channel();
        self.send(Cmd::Health { reply: tx })?;
        rx.recv().map_err(|_| "kernel_gone")
    }

    /// Pair a session.
    pub fn pair(
        &self,
        code: &str,
        role: Role,
        name: &str,
        want: Option<Vec<&str>>,
    ) -> Result<(Pairing, u64), (&'static str, String)> {
        let (tx, rx) = mpsc::channel();
        let want = want.map(|w| w.into_iter().map(str::to_string).collect());
        if self
            .send(Cmd::Pair {
                code: code.to_string(),
                role,
                name: name.to_string(),
                want,
                reply: tx,
            })
            .is_err()
        {
            return Err(("kernel_gone", "the kernel thread has stopped".into()));
        }
        rx.recv()
            .map_err(|_| ("kernel_gone", "the kernel thread stopped mid-call".into()))?
    }

    /// The pairing code on record (needs filesystem access).
    pub fn pairing_code(&self) -> Option<String> {
        let (tx, rx) = mpsc::channel();
        self.send(Cmd::PairingCode { reply: tx }).ok()?;
        rx.recv().ok().flatten()
    }

    /// Feed a vitality sample (simulators and benches).
    pub fn vitality(&self, v: Vitality) {
        let _ = self.send(Cmd::Vitality(v));
    }

    /// Run the forge loop.
    pub fn forge(
        &self,
        task: ForgeTask,
        model: Option<Arc<dyn Model + Send + Sync>>,
        session: u64,
    ) -> Result<Trace, Receipt> {
        let (tx, rx) = mpsc::channel();
        if self
            .send(Cmd::Forge {
                task,
                model,
                session,
                reply: tx,
            })
            .is_err()
        {
            return Err(Receipt::fail(
                0,
                "kernel_gone",
                "the kernel thread has stopped",
            ));
        }
        rx.recv().unwrap_or_else(|_| {
            Err(Receipt::fail(
                0,
                "kernel_gone",
                "the kernel thread stopped mid-call",
            ))
        })
    }

    /// Ask the kernel to stop.
    pub fn shutdown(&self) -> bool {
        self.send(Cmd::Shutdown).is_ok()
    }
}

enum Flow {
    Continue,
    Stop,
}

fn handle(k: &mut Kernel, cmd: Cmd) -> Flow {
    match cmd {
        Cmd::Call {
            action,
            args,
            session,
            reply,
        } => {
            let _ = reply.send(k.call(&action, args, session));
        }
        Cmd::Resolve { token, reply } => {
            let _ = reply.send(k.resolve_token(&token));
        }
        Cmd::Subscribe { reply } => {
            let _ = reply.send(k.subscribe());
        }
        Cmd::Unsubscribe(id) => k.unsubscribe(id),
        Cmd::Vitality(v) => {
            let _ = k.vitality_sample(v);
        }
        Cmd::Snapshot { reply } => {
            let _ = reply.send(k.snapshot());
        }
        Cmd::Health { reply } => {
            let _ = reply.send(k.health());
        }
        Cmd::Pair {
            code,
            role,
            name,
            want,
            reply,
        } => {
            let want = want
                .as_ref()
                .map(|w| w.iter().map(String::as_str).collect());
            let _ = reply.send(k.pair(&code, role, &name, want));
        }
        Cmd::PairingCode { reply } => {
            let _ = reply.send(k.pairing_code());
        }
        Cmd::Forge {
            task,
            model,
            session,
            reply,
        } => {
            let _ = reply.send(k.forge(&task, model, session));
        }
        // The thread itself writes `kernel.stop`, once, on its way out.
        Cmd::Shutdown => return Flow::Stop,
    }
    Flow::Continue
}

/// Open a kernel and hand it to its own thread. The thread ticks every
/// 250 ms (approvals, the watchdog) and feeds itself a vitality sample every
/// 2 s: the Linux counters on a board, a gentle synthetic drift in
/// simulation. It exits on `Shutdown`, or when the last handle is dropped.
pub fn spawn(cfg: KernelConfig, bridge: Box<dyn Bridge>) -> io::Result<KernelHandle> {
    let sim = cfg.board.source == qroom_core::board::Source::Sim;
    let mut kernel = Kernel::open(
        cfg,
        bridge,
        Arc::new(qroom_core::time::SystemClock::start()),
    )?;
    kernel.emit(
        "kernel.start",
        Json::obj(vec![
            ("approval", Json::s(kernel.cfg.approval.name())),
            ("shell", Json::Bool(kernel.cfg.shell_enabled)),
        ]),
    )?;
    let room_id = kernel.room_id.clone();
    let state_dir = kernel.cfg.state_dir.clone();
    let (tx, rx) = mpsc::channel::<Cmd>();
    std::thread::Builder::new()
        .name("qroom-kernel".into())
        .spawn(move || {
            let mut k = kernel;
            let mut tick_no: u64 = 0;
            // The sim clock: a simulated plane moves by real elapsed time on
            // the kernel thread, so a promoted sketch heartbeats while the
            // room is idle. A hardware plane ticks on the chip's own clock
            // and is never advanced from here; `SimClock::Frozen` keeps the
            // 0.1 artifact (time moves only during trials) for tests.
            let sim_plane = k.cfg.sim_clock == SimClock::Live && k.bridge.is_simulated();
            let mut wall = std::time::Instant::now();
            let reason = loop {
                if tick_no % 8 == 0 {
                    let n = tick_no / 8 + 1;
                    let sample = if sim {
                        Vitality {
                            temp_c: 45.0
                                + ((n as f32 * 0.7).sin() * 3.0 + (n as f32 * 0.13).cos() * 2.0),
                            load: 0.12 + 0.05 * (n as f32 * 0.3).sin().abs(),
                            mem: 0.30,
                            power_w: None,
                        }
                    } else {
                        qroom_core::vitality::probe_linux().unwrap_or(Vitality {
                            temp_c: 25.0,
                            load: 0.0,
                            mem: 0.0,
                            power_w: None,
                        })
                    };
                    let _ = k.vitality_sample(sample);
                }
                tick_no += 1;
                match rx.recv_timeout(Duration::from_millis(250)) {
                    Err(mpsc::RecvTimeoutError::Disconnected) => break "exit",
                    Ok(cmd) => {
                        if matches!(handle(&mut k, cmd), Flow::Stop) {
                            break "shutdown";
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                if sim_plane {
                    let ms = wall.elapsed().as_millis();
                    if ms > 0 {
                        k.bridge.advance(ms.min(u32::MAX as u128) as u32);
                    }
                }
                wall = std::time::Instant::now();
                k.tick();
            };
            let _ = k.emit("kernel.stop", Json::obj(vec![("reason", Json::s(reason))]));
        })
        .map_err(|e| io::Error::new(e.kind(), format!("cannot start the kernel thread: {e}")))?;
    Ok(KernelHandle {
        tx,
        room_id,
        state_dir,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_are_declared_and_the_wire_shapes_are_stable() {
        assert_eq!(ACTIONS.len(), 24);
        assert_eq!(action_spec("app.promote").unwrap().perm, Perm::Promote);
        assert!(
            action_spec("app.promote").unwrap().dangerous
                && !action_spec("app.install").unwrap().dangerous
        );
        assert_eq!(action_spec("nope"), None);
        for a in ACTIONS {
            assert!(
                a.name.contains('.') && !a.doc.is_empty() && a.doc.len() < 140,
                "{}",
                a.doc
            );
        }
        assert_eq!(Receipt::fail(3, "forbidden", "no").http_status(), 403);
        assert_eq!(
            Receipt::fail(3, "forbidden", "no")
                .to_json()
                .get("error")
                .unwrap()
                .str("code"),
            Some("forbidden")
        );
        assert_eq!(Receipt::ok(1, Json::Null).http_status(), 200);
        assert_eq!(
            Receipt::pending(2, 7).to_json().uint("approval_required"),
            Some(7)
        );
        assert_eq!(Receipt::pending(2, 7).http_status(), 202);
        for (c, want) in [
            ("unauthenticated", 401),
            ("locked", 429),
            ("unknown_action", 404),
            ("not_found", 404),
            ("busy", 409),
            ("io", 500),
            ("trial_in_progress", 409),
            ("approval_denied", 403),
            ("anything", 400),
            ("promote_failed", 500),
        ] {
            let r = Receipt::fail(0, c, "");
            assert_eq!(r.http_status(), want, "{c}");
        }
        assert_eq!(ApprovalPolicy::parse("off"), Some(ApprovalPolicy::Off));
        assert_eq!(ApprovalPolicy::Required.name(), "required");
        assert_eq!(band_from_u32(3), Band::Critical);
        assert_eq!(short("abcdef"), "abcdef");
        assert_eq!(short("abcdefghijklmnop"), "abcdefghijkl");
        let mut tr = TrialReport::from_json(&Json::parse(r#"{"app":"a","version":"1","digest":"d","pass":true,"cases":[{"name":"c","ok":true,"detail":""}],"heartbeat_ok":true,"ticks":3,"duration_ms":50,"fault":null}"#).unwrap()).unwrap();
        assert_eq!(tr.to_json().str("app"), Some("a"));
        tr.fault = Some("x".into());
        assert_eq!(TrialReport::from_json(&tr.to_json()), Some(tr));
        assert!(TrialReport::from_json(&Json::parse(r#"{"app":"a"}"#).unwrap()).is_none());
        let approval = Approval {
            id: 1,
            action: "app.trial".into(),
            digest: [0; 32],
            requester: 2,
            created_ms: 0,
            expires_ms: 10,
            decided: Some((true, 3)),
        };
        assert_eq!(
            approval_json(&approval)
                .get("decided")
                .unwrap()
                .bool("approve"),
            Some(true)
        );
    }
}
