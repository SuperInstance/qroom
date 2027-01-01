//! Experience memory: every forge run leaves a trace, promoted traces become
//! skills, and failed traces become things not to do again. Traces are
//! tagged by the *capabilities* the app needed — never by board id — so a
//! skill learned on a UNO Q is offered on a VENTUNO Q that has the same
//! hardware. Retrieval is by capability overlap; nothing is fine-tuned.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use qroom_core::cap::Cap;
use qroom_core::json::Json;

/// How a forge run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Tried on hardware and promoted.
    Promoted,
    /// Built, tried, and refused by the tests.
    TrialFailed,
    /// Never produced a buildable app.
    NotBuilt,
}

impl Outcome {
    /// Wire name.
    pub fn name(self) -> &'static str {
        match self {
            Outcome::Promoted => "promoted",
            Outcome::TrialFailed => "trial_failed",
            Outcome::NotBuilt => "not_built",
        }
    }

    /// Parse a wire name.
    pub fn parse(s: &str) -> Option<Outcome> {
        match s {
            "promoted" => Some(Outcome::Promoted),
            "trial_failed" => Some(Outcome::TrialFailed),
            "not_built" => Some(Outcome::NotBuilt),
            _ => None,
        }
    }
}

/// One forge run, start to finish.
#[derive(Debug, Clone, PartialEq)]
pub struct Trace {
    /// App id.
    pub app: String,
    /// Version tried.
    pub version: String,
    /// Image digest, if a build was produced.
    pub digest: Option<String>,
    /// Capabilities the app needed.
    pub caps: Vec<Cap>,
    /// How it ended.
    pub outcome: Outcome,
    /// Generate attempts used.
    pub attempts: u32,
    /// Diagnostics fed back to the model, in order.
    pub compile_errors: Vec<String>,
    /// Test results, if it got that far.
    pub tests: Vec<(String, bool)>,
    /// Wall-clock time of the run.
    pub duration_ms: u64,
    /// The last refusal, in one line.
    pub reason: String,
    /// Which model produced it.
    pub model: String,
    /// ISO-8601 time.
    pub at: String,
    /// What was built, if anything.
    pub sketch: Option<Json>,
    /// The brief it was built from.
    pub brief: String,
}

impl Trace {
    /// The skill tag: the app's capabilities, sorted, joined — no board id.
    pub fn tag(caps: &[Cap]) -> String {
        let names: BTreeSet<&str> = caps.iter().map(|c| c.name()).collect();
        names.into_iter().collect::<Vec<_>>().join("+")
    }

    /// Serialize (one line, for the store).
    pub fn to_json(&self) -> Json {
        let mut v = Json::obj(vec![
            ("app", Json::s(self.app.clone())),
            ("version", Json::s(self.version.clone())),
            (
                "caps",
                Json::arr(self.caps.iter().map(|c| Json::s(c.name())).collect()),
            ),
            ("tag", Json::s(Self::tag(&self.caps))),
            ("outcome", Json::s(self.outcome.name())),
            ("attempts", Json::i(self.attempts as i64)),
            (
                "compile_errors",
                Json::arr(
                    self.compile_errors
                        .iter()
                        .map(|e| Json::s(e.clone()))
                        .collect(),
                ),
            ),
            (
                "tests",
                Json::arr(
                    self.tests
                        .iter()
                        .map(|(n, ok)| {
                            Json::obj(vec![("name", Json::s(n.clone())), ("ok", Json::Bool(*ok))])
                        })
                        .collect(),
                ),
            ),
            ("duration_ms", Json::i(self.duration_ms as i64)),
            ("reason", Json::s(self.reason.clone())),
            ("model", Json::s(self.model.clone())),
            ("at", Json::s(self.at.clone())),
            ("brief", Json::s(self.brief.clone())),
        ]);
        if let Some(d) = &self.digest {
            v.set_in_place("digest", Json::s(d.clone()));
        }
        if let Some(sk) = &self.sketch {
            v.set_in_place("sketch", sk.clone());
        }
        v
    }

    /// Parse; `None` if any field is malformed.
    pub fn from_json(v: &Json) -> Option<Trace> {
        Some(Trace {
            app: v.str("app")?.to_string(),
            version: v.str("version")?.to_string(),
            digest: v.str("digest").map(str::to_string),
            caps: v
                .list("caps")?
                .iter()
                .map(|c| Cap::parse(c.as_str()?))
                .collect::<Option<Vec<_>>>()?,
            outcome: Outcome::parse(v.str("outcome")?)?,
            attempts: v.uint("attempts").unwrap_or(0),
            compile_errors: v
                .list("compile_errors")
                .map(|e| {
                    e.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
            tests: v
                .list("tests")
                .map(|t| {
                    t.iter()
                        .map(|x| {
                            x.str("name")
                                .map(|n| (n.to_string(), x.bool("ok").unwrap_or(false)))
                        })
                        .collect::<Option<Vec<_>>>()
                        .unwrap_or_default()
                })
                .unwrap_or_default(),
            duration_ms: v.uint("duration_ms").unwrap_or(0) as u64,
            reason: v.str("reason").unwrap_or_default().to_string(),
            model: v.str("model").unwrap_or_default().to_string(),
            at: v.str("at").unwrap_or_default().to_string(),
            sketch: v.get("sketch").cloned().filter(|s| !s.is_null()),
            brief: v.str("brief").unwrap_or_default().to_string(),
        })
    }
}

/// What memory offers a new run: skills that worked, failures to avoid.
#[derive(Debug, Default)]
pub struct Recall {
    /// Promoted traces, most relevant first.
    pub skills: Vec<Trace>,
    /// Traces that failed, most relevant first.
    pub failures: Vec<Trace>,
}

/// The store.
#[derive(Debug)]
pub struct Experience {
    path: PathBuf,
    traces: Vec<Trace>,
    by_tag: BTreeMap<String, Vec<usize>>,
}

impl Experience {
    /// Open (creating an empty file if needed); malformed lines are skipped.
    pub fn open(path: &Path) -> io::Result<Experience> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let mut traces = Vec::new();
        let mut by_tag: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            if let Ok(v) = Json::parse(line) {
                if let Some(t) = Trace::from_json(&v) {
                    by_tag
                        .entry(Trace::tag(&t.caps))
                        .or_default()
                        .push(traces.len());
                    traces.push(t);
                }
            }
        }
        Ok(Experience {
            path: path.to_path_buf(),
            traces,
            by_tag,
        })
    }

    /// Append a trace and index it.
    pub fn record(&mut self, t: &Trace) -> io::Result<()> {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        f.write_all(t.to_json().to_string().as_bytes())?;
        f.write_all(b"\n")?;
        f.sync_data()?;
        self.by_tag
            .entry(Trace::tag(&t.caps))
            .or_default()
            .push(self.traces.len());
        self.traces.push(t.clone());
        Ok(())
    }

    /// Number of traces.
    pub fn len(&self) -> usize {
        self.traces.len()
    }

    /// Whether nothing has been learned yet.
    pub fn is_empty(&self) -> bool {
        self.traces.is_empty()
    }

    /// Every trace, in order.
    pub fn traces(&self) -> &[Trace] {
        &self.traces
    }

    /// The tags known, with counts of promoted and failed traces.
    pub fn tags(&self) -> Vec<(String, usize, usize)> {
        self.by_tag
            .iter()
            .map(|(tag, idx)| {
                let promoted = idx
                    .iter()
                    .filter(|i| self.traces[**i].outcome == Outcome::Promoted)
                    .count();
                (tag.clone(), promoted, idx.len() - promoted)
            })
            .collect()
    }

    /// How much two capability sets have in common: |A∩B| / |A∪B|, and
    /// `1.0` when both are empty.
    fn overlap(a: &[Cap], b: &[Cap]) -> f64 {
        let (a, b): (BTreeSet<Cap>, BTreeSet<Cap>) =
            (a.iter().copied().collect(), b.iter().copied().collect());
        if a.is_empty() && b.is_empty() {
            return 1.0;
        }
        a.intersection(&b).count() as f64 / a.union(&b).count() as f64
    }

    /// Offer up to `k` skills and `k` failures that share capabilities with
    /// `needs`, most overlap first, newest first among equals.
    pub fn recall(&self, needs: &[Cap], k: usize) -> Recall {
        let mut scored: Vec<(f64, usize)> = self
            .traces
            .iter()
            .enumerate()
            .map(|(i, t)| (Self::overlap(needs, &t.caps), i))
            .filter(|(s, _)| *s > 0.0)
            .collect();
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap().then(b.1.cmp(&a.1)));
        let mut r = Recall::default();
        for (_, i) in scored {
            match self.traces[i].outcome {
                Outcome::Promoted if r.skills.len() < k => r.skills.push(self.traces[i].clone()),
                Outcome::TrialFailed | Outcome::NotBuilt if r.failures.len() < k => {
                    r.failures.push(self.traces[i].clone())
                }
                _ => {}
            }
            if r.skills.len() == k && r.failures.len() == k {
                break;
            }
        }
        r
    }

    /// The most recent skills and failures, whatever their capabilities —
    /// for a first run on a new capability set.
    pub fn recent(&self, k: usize) -> Recall {
        let pick = |want: Outcome| {
            self.traces
                .iter()
                .rev()
                .filter(|t| t.outcome == want)
                .take(k)
                .cloned()
                .collect::<Vec<_>>()
        };
        Recall {
            skills: pick(Outcome::Promoted),
            failures: pick(Outcome::TrialFailed)
                .into_iter()
                .chain(pick(Outcome::NotBuilt))
                .take(k)
                .collect(),
        }
    }

    /// A summary for the page.
    pub fn to_json(&self) -> Json {
        Json::obj(vec![
            ("traces", Json::i(self.traces.len() as i64)),
            (
                "outcomes",
                Json::obj(vec![
                    (
                        "promoted",
                        Json::i(
                            self.traces
                                .iter()
                                .filter(|t| t.outcome == Outcome::Promoted)
                                .count() as i64,
                        ),
                    ),
                    (
                        "trial_failed",
                        Json::i(
                            self.traces
                                .iter()
                                .filter(|t| t.outcome == Outcome::TrialFailed)
                                .count() as i64,
                        ),
                    ),
                    (
                        "not_built",
                        Json::i(
                            self.traces
                                .iter()
                                .filter(|t| t.outcome == Outcome::NotBuilt)
                                .count() as i64,
                        ),
                    ),
                ]),
            ),
            (
                "tags",
                Json::arr(
                    self.tags()
                        .into_iter()
                        .map(|(t, p, f)| {
                            Json::obj(vec![
                                ("tag", Json::s(t)),
                                ("promoted", Json::i(p as i64)),
                                ("failed", Json::i(f as i64)),
                            ])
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

    fn path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("qroom-exp-{tag}-{}", std::process::id()))
    }

    fn t(app: &str, caps: &[Cap], o: Outcome, reason: &str) -> Trace {
        Trace {
            app: app.into(),
            version: "0.1.0".into(),
            digest: Some("00".repeat(32)),
            caps: caps.to_vec(),
            outcome: o,
            attempts: 1,
            compile_errors: vec![],
            tests: vec![("on".into(), true)],
            duration_ms: 12,
            reason: reason.into(),
            model: "scripted".into(),
            at: "2027-01-01T00:00:00.000Z".into(),
            sketch: Some(Json::parse(r#"{"name":"x"}"#).unwrap()),
            brief: "b".into(),
        }
    }

    #[test]
    fn traces_are_tagged_by_capability_not_board() {
        let caps = [Cap::GpioRead, Cap::GpioWrite, Cap::RtosSketch];
        assert_eq!(Trace::tag(&caps), "gpio_read+gpio_write+rtos_sketch");
        assert_eq!(
            Trace::tag(&[Cap::GpioWrite, Cap::GpioRead, Cap::RtosSketch]),
            Trace::tag(&caps)
        );
        let mut tr = t("blink", &caps, Outcome::Promoted, "");
        let j = tr.to_json();
        assert_eq!(j.str("tag"), Some("gpio_read+gpio_write+rtos_sketch"));
        assert_eq!(Trace::from_json(&j).unwrap(), tr);
        tr.digest = None;
        tr.sketch = None;
        assert!(!tr.to_json().to_string().contains("digest"));
        assert_eq!(Trace::from_json(&tr.to_json()).unwrap(), tr);
        assert!(Trace::from_json(&Json::parse(r#"{"app":"x"}"#).unwrap()).is_none());
        assert_eq!(Outcome::parse("promoted"), Some(Outcome::Promoted));
        assert_eq!(Outcome::parse("nope"), None);
        assert_eq!(Outcome::TrialFailed.name(), "trial_failed");
    }

    #[test]
    fn recall_offers_skills_and_failures_by_overlap() {
        let p = path("recall");
        let _ = std::fs::remove_file(&p);
        let mut e = Experience::open(&p).unwrap();
        assert!(e.is_empty());
        let led = [Cap::GpioRead, Cap::GpioWrite];
        let fan = [Cap::I2c, Cap::Pwm];
        e.record(&t("led", &led, Outcome::Promoted, "")).unwrap();
        e.record(&t("fan", &fan, Outcome::TrialFailed, "fan never spun up"))
            .unwrap();
        e.record(&t("led2", &led, Outcome::Promoted, "")).unwrap();
        use std::io::Write;
        std::fs::OpenOptions::new()
            .append(true)
            .open(&p)
            .unwrap()
            .write_all(b"garbage\n{}\n")
            .unwrap();
        let e = Experience::open(&p).unwrap();
        assert_eq!(e.len(), 3);
        let r = e.recall(&led, 1);
        assert_eq!(r.skills.len(), 1);
        assert_eq!(r.skills[0].app, "led2", "newest wins among equals");
        assert!(r.failures.is_empty());
        let r = e.recall(&[Cap::I2c, Cap::Pwm, Cap::GpioRead], 2);
        assert_eq!((r.skills.len(), r.failures.len()), (2, 1));
        assert_eq!(
            r.failures[0].reason, "fan never spun up",
            "more overlap beats recency"
        );
        let r = e.recall(&[Cap::CanFd], 2);
        assert!(r.skills.is_empty() && r.failures.is_empty());
        let r = e.recall(&[], 3);
        assert!(
            r.skills.is_empty() && r.failures.is_empty(),
            "nothing needed, nothing recalled"
        );
        assert!(
            e.recall(&led, 0).skills.is_empty(),
            "a budget of zero recalls nothing"
        );
        let recent = e.recent(1);
        assert_eq!((recent.skills.len(), recent.failures.len()), (1, 1));
        assert_eq!(recent.skills[0].app, "led2");
        assert!((Experience::overlap(&led, &fan) - 0.0).abs() < 1e-9);
        assert_eq!(Experience::overlap(&led, &led), 1.0);
        let tags = e.tags();
        assert_eq!(
            tags,
            vec![
                ("gpio_read+gpio_write".to_string(), 2, 0),
                ("i2c+pwm".to_string(), 0, 1)
            ]
        );
        assert!(e.to_json().to_string().contains("\"traces\":3"));
        std::fs::remove_file(&p).unwrap();
    }
}
