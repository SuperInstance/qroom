//! ShellVitality: the machine reading its own body. Thermal, load, memory
//! pressure and power become one severity, the severity becomes a band, and
//! the band becomes a scheduling directive — a hot room defers new work.
//!
//! The deadband is the point: a band only changes when the severity crosses
//! an edge *and* clears it by the hysteresis margin on the way back, so a
//! value hovering at a threshold rings once, not forever.

use crate::json::Json;

/// One reading of the machine.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vitality {
    /// CPU temperature in °C.
    pub temp_c: f32,
    /// Load as a fraction of all cores, 0..=1.
    pub load: f32,
    /// Memory pressure as a fraction, 0..=1.
    pub mem: f32,
    /// Power draw in watts, if the board can measure it.
    pub power_w: Option<f32>,
}

impl Vitality {
    /// Serialize.
    pub fn to_json(&self) -> Json {
        let mut v = Json::obj(vec![
            ("temp_c", Json::n(self.temp_c as f64)),
            ("load", Json::n(self.load as f64)),
            ("mem", Json::n(self.mem as f64)),
        ]);
        if let Some(p) = self.power_w {
            v.set_in_place("power_w", Json::n(p as f64));
        }
        v
    }
}

/// Thresholds: `warn` is where severity leaves zero, `crit` is where it
/// reaches one. Severity is the largest, over all axes, of how far the value
/// has travelled from warn to crit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    /// °C at which heat starts to count.
    pub warn_c: f32,
    /// °C at which heat is critical.
    pub crit_c: f32,
    /// Load fraction where load starts to count.
    pub warn_load: f32,
    /// Load fraction where load is critical.
    pub crit_load: f32,
    /// Memory fraction where pressure starts to count.
    pub warn_mem: f32,
    /// Memory fraction where pressure is critical.
    pub crit_mem: f32,
    /// How far below an edge severity must fall before the band relaxes.
    pub hysteresis: f32,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            warn_c: 65.0,
            crit_c: 80.0,
            warn_load: 0.85,
            crit_load: 0.97,
            warn_mem: 0.85,
            crit_mem: 0.97,
            hysteresis: 0.08,
        }
    }
}

/// Severity 0..=1 of one reading: the worst axis.
pub fn severity(v: &Vitality, l: &Limits) -> f32 {
    let axis = |x: f32, warn: f32, crit: f32| ((x - warn) / (crit - warn)).clamp(0.0, 1.0);
    axis(v.temp_c, l.warn_c, l.crit_c)
        .max(axis(v.load, l.warn_load, l.crit_load))
        .max(axis(v.mem, l.warn_mem, l.crit_mem))
}

/// How the machine is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Band {
    /// Nothing to see.
    Nominal,
    /// Working hard; nothing is deferred.
    Warm,
    /// Hot: new forge runs are deferred, background work is trimmed.
    Hot,
    /// Too hot or too tight: refuse new work until it clears.
    Critical,
}

impl Band {
    /// Wire name.
    pub fn name(self) -> BandName {
        match self {
            Band::Nominal => BandName("nominal", "the room is comfortable"),
            Band::Warm => BandName("warm", "the room is working hard"),
            Band::Hot => BandName("hot", "the room is hot; new forge runs wait"),
            Band::Critical => BandName(
                "critical",
                "the room is too hot or too tight; new work is refused",
            ),
        }
    }

    /// The lowest severity that still belongs in this band.
    fn lower_edge(self) -> f32 {
        match self {
            Band::Nominal => 0.0,
            Band::Warm => 0.25,
            Band::Hot => 0.6,
            Band::Critical => 0.95,
        }
    }
}

/// A band's wire name and what it means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BandName(pub &'static str, pub &'static str);

/// What a band tells the scheduler to do with new work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Directive {
    /// Go ahead.
    Continue,
    /// Not now; try later.
    Defer,
    /// Refuse.
    Refuse,
}

impl Directive {
    /// Wire name.
    pub fn name(self) -> &'static str {
        match self {
            Directive::Continue => "continue",
            Directive::Defer => "defer",
            Directive::Refuse => "refuse",
        }
    }
}

/// The directive for new work in a band.
pub fn directive(band: Band) -> Directive {
    match band {
        Band::Nominal | Band::Warm => Directive::Continue,
        Band::Hot => Directive::Defer,
        Band::Critical => Directive::Refuse,
    }
}

fn raw_band(sev: f32) -> Band {
    if sev < 0.25 {
        Band::Nominal
    } else if sev < 0.6 {
        Band::Warm
    } else if sev < 0.95 {
        Band::Hot
    } else {
        Band::Critical
    }
}

/// Tracks the band across samples with hysteresis.
#[derive(Debug, Clone)]
pub struct VitalityTracker {
    limits: Limits,
    band: Band,
    last: Option<Vitality>,
    changes: u32,
}

impl VitalityTracker {
    /// A tracker starting `Nominal`.
    pub fn new(limits: Limits) -> VitalityTracker {
        VitalityTracker {
            limits,
            band: Band::Nominal,
            last: None,
            changes: 0,
        }
    }

    /// Feed a reading. Returns the new band only when the band changed.
    pub fn sample(&mut self, v: Vitality) -> Option<Band> {
        let sev = severity(&v, &self.limits);
        let raw = raw_band(sev);
        let next = if raw >= self.band {
            raw
        } else {
            let relaxed = self.band.lower_edge() - self.limits.hysteresis;
            if sev < relaxed {
                raw
            } else {
                self.band
            }
        };
        self.last = Some(v);
        if next != self.band {
            self.band = next;
            self.changes += 1;
            Some(next)
        } else {
            None
        }
    }

    /// Force the band (replaying a recorded band change).
    pub fn set_band(&mut self, band: Band) {
        self.band = band;
    }

    /// Current band.
    pub fn band(&self) -> Band {
        self.band
    }

    /// The directive implied by the current band.
    pub fn directive(&self) -> Directive {
        directive(self.band)
    }

    /// Latest reading, severity first.
    pub fn last(&self) -> Option<(Vitality, f32)> {
        self.last.map(|v| (v, severity(&v, &self.limits)))
    }

    /// How many times the band has changed.
    pub fn changes(&self) -> u32 {
        self.changes
    }

    /// The thresholds in force.
    pub fn limits(&self) -> Limits {
        self.limits
    }
}

/// Read the machine's own counters on Linux: thermal zone 0, load average
/// over the core count, and `MemAvailable`. `None` away from Linux or
/// when none of the files is readable.
#[cfg(target_os = "linux")]
pub fn probe_linux() -> Option<Vitality> {
    let read = |p: &str| std::fs::read_to_string(p).ok();
    let temp_c = read("/sys/class/thermal/thermal_zone0/temp")
        .and_then(|s| s.trim().parse::<f32>().ok())
        .map(|m| m / 1000.0);
    let load = read("/proc/loadavg")
        .and_then(|s| {
            s.split_whitespace()
                .next()
                .and_then(|x| x.parse::<f32>().ok())
        })
        .map(|l| {
            let cores = std::thread::available_parallelism()
                .map(|n| n.get() as f32)
                .unwrap_or(1.0);
            (l / cores).clamp(0.0, 1.0)
        });
    let mem = read("/proc/meminfo").and_then(|s| {
        let get = |key: &str| {
            s.lines()
                .find(|l| l.starts_with(key))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|kb| kb.parse::<f32>().ok())
        };
        Some(1.0 - get("MemAvailable:")? / get("MemTotal:")?)
    });
    match (temp_c, load, mem) {
        (Some(temp_c), Some(load), Some(mem)) => Some(Vitality {
            temp_c,
            load,
            mem,
            power_w: None,
        }),
        (temp_c, load, mem) if temp_c.is_some() || load.is_some() || mem.is_some() => {
            Some(Vitality {
                temp_c: temp_c.unwrap_or(25.0),
                load: load.unwrap_or(0.0),
                mem: mem.unwrap_or(0.0),
                power_w: None,
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(temp_c: f32, load: f32, mem: f32) -> Vitality {
        Vitality {
            temp_c,
            load,
            mem,
            power_w: None,
        }
    }

    #[test]
    fn severity_is_the_worst_axis() {
        let l = Limits::default();
        assert_eq!(severity(&v(25.0, 0.1, 0.2), &l), 0.0);
        assert!((severity(&v(72.5, 0.0, 0.0), &l) - 0.5).abs() < 1e-6);
        assert!((severity(&v(0.0, 0.91, 0.0), &l) - 0.5).abs() < 1e-3);
        assert_eq!(severity(&v(200.0, 2.0, 1.0), &l), 1.0);
        let t = VitalityTracker::new(l);
        assert_eq!(directive(t.band()), Directive::Continue);
        assert_eq!(
            Json::parse(&v(1.0, 0.5, 0.25).to_json().to_string())
                .unwrap()
                .to_string(),
            r#"{"temp_c":1,"load":0.5,"mem":0.25}"#
        );
    }

    #[test]
    fn the_deadband_rings_once_per_crossing() {
        let mut t = VitalityTracker::new(Limits::default());
        // 67.9..=69.1 °C hovers around the warm edge (68.75 °C); it rings once, on arrival.
        let hover = [69.0f32, 68.0, 69.0, 67.9, 69.1, 68.0, 69.0, 68.5];
        let mut rings = 0;
        for c in hover {
            if t.sample(v(c, 0.0, 0.0)).is_some() {
                rings += 1;
            }
        }
        assert_eq!(rings, 1);
        assert_eq!(t.band(), Band::Warm);
        assert_eq!(t.changes(), 1);
        // Without the deadband, the same sequence would flip on every sample.
        let mut raw_flips = 0;
        let mut prev = raw_band(severity(&v(hover[0], 0.0, 0.0), &Limits::default()));
        for c in hover {
            let b = raw_band(severity(&v(c, 0.0, 0.0), &Limits::default()));
            if b != prev {
                raw_flips += 1;
            }
            prev = b;
        }
        assert!(
            raw_flips >= 4,
            "the sequence must actually hover, or the test proves nothing"
        );
        // Then it climbs to critical and cools all the way: two more rings.
        assert_eq!(t.sample(v(95.0, 0.0, 0.0)), Some(Band::Critical));
        assert_eq!(t.sample(v(95.0, 0.0, 0.0)), None);
        assert_eq!(t.sample(v(20.0, 0.0, 0.0)), Some(Band::Nominal));
        assert_eq!(t.changes(), 3);
    }

    #[test]
    fn hysteresis_holds_the_band_until_it_clears() {
        let mut t = VitalityTracker::new(Limits::default());
        // Severity 0.3 → Warm. Then 0.2 (68 °C) stays Warm: 0.25 - 0.08 = 0.17 < 0.2.
        assert_eq!(t.sample(v(69.5, 0.0, 0.0)), Some(Band::Warm));
        assert_eq!(t.sample(v(68.0, 0.0, 0.0)), None);
        assert_eq!(t.band(), Band::Warm);
        // 64 °C → sev 0 → clears the margin → Nominal.
        assert_eq!(t.sample(v(64.0, 0.0, 0.0)), Some(Band::Nominal));
        assert_eq!(directive(Band::Hot), Directive::Defer);
        assert_eq!(directive(Band::Critical), Directive::Refuse);
        // Jump straight from Critical to Nominal is allowed when it fully clears.
        assert_eq!(t.sample(v(95.0, 1.0, 1.0)), Some(Band::Critical));
        assert_eq!(t.sample(v(20.0, 0.0, 0.0)), Some(Band::Nominal));
        assert_eq!(t.last().unwrap().0.temp_c, 20.0);
        assert_eq!(t.limits(), Limits::default());
        // But a partial recovery descends one band at a time.
        assert_eq!(t.sample(v(72.5, 0.0, 0.0)), Some(Band::Warm)); // sev 0.5
        assert_eq!(t.sample(v(76.0, 0.0, 0.0)), Some(Band::Hot)); // sev 0.7333
        assert_eq!(t.sample(v(74.0, 0.0, 0.0)), None); // sev 0.6: Hot holds until < 0.52
        assert_eq!(t.band(), Band::Hot);
        assert_eq!(t.sample(v(70.0, 0.0, 0.0)), Some(Band::Warm)); // sev 0.3333
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn linux_probe_reads_something() {
        let v = probe_linux();
        assert!(v.is_some(), "/proc must be readable on Linux");
        let v = v.unwrap();
        assert!(v.load >= 0.0 && v.load <= 1.0);
    }
}
