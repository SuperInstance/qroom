//! The board profile — the answer to `/capabilities`, and the "prior" a
//! kernel holds until it has probed the machine it woke up on.
//!
//! Everything here is data a manifest can be checked against. Priors are
//! written from Arduino's published documentation; fields the documentation
//! does not state are `None` or listed under `unverified`, never guessed.
//! A profile's `source` says where it came from: `prior` (written from docs),
//! `probed` (read from this machine), or `sim` (the simulator's board).

use crate::cap::{Cap, Caps};
use crate::json::Json;

/// Wire name for the Arduino UNO Q.
pub const UNO_Q: &str = "uno-q";
/// Wire name for the Arduino VENTUNO Q.
pub const VENTUNO_Q: &str = "ventuno-q";

/// Where a profile came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Written from documentation, not yet checked against a machine.
    Prior,
    /// Read from the running machine.
    Probed,
    /// The simulator's board.
    Sim,
}

impl Source {
    /// Wire name.
    pub fn name(self) -> &'static str {
        match self {
            Source::Prior => "prior",
            Source::Probed => "probed",
            Source::Sim => "sim",
        }
    }

    /// Parse a wire name.
    pub fn parse(s: &str) -> Option<Source> {
        match s {
            "prior" => Some(Source::Prior),
            "probed" => Some(Source::Probed),
            "sim" => Some(Source::Sim),
            _ => None,
        }
    }
}

/// One of the three states a pin can be driven to. "Floating" is a real
/// state (high impedance), which is why pins are ternary rather than boolean.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Driven low.
    Low,
    /// Driven high.
    High,
    /// Not driven (high impedance).
    Float,
}

impl Level {
    /// Wire name.
    pub fn name(self) -> &'static str {
        match self {
            Level::Low => "low",
            Level::High => "high",
            Level::Float => "float",
        }
    }

    /// Parse a wire name.
    pub fn parse(s: &str) -> Option<Level> {
        match s {
            "low" => Some(Level::Low),
            "high" => Some(Level::High),
            "float" => Some(Level::Float),
            _ => None,
        }
    }

    /// The value a digital input reads for this level.
    pub fn read(self) -> bool {
        matches!(self, Level::High)
    }
}

/// What a pin can be used as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinFn {
    /// Digital output.
    DigitalOut,
    /// Digital input.
    DigitalIn,
    /// Pulse-width output.
    Pwm,
    /// Analog input.
    AnalogIn,
}

impl PinFn {
    /// Wire name.
    pub fn name(self) -> &'static str {
        match self {
            PinFn::DigitalOut => "digital_out",
            PinFn::DigitalIn => "digital_in",
            PinFn::Pwm => "pwm",
            PinFn::AnalogIn => "analog_in",
        }
    }

    /// Parse a wire name.
    pub fn parse(s: &str) -> Option<PinFn> {
        match s {
            "digital_out" => Some(PinFn::DigitalOut),
            "digital_in" => Some(PinFn::DigitalIn),
            "pwm" => Some(PinFn::Pwm),
            "analog_in" => Some(PinFn::AnalogIn),
            _ => None,
        }
    }
}

/// A pin on the MCU header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinDesc {
    /// Stable label, e.g. `D13` or `LED`.
    pub id: String,
    /// What the pin can do.
    pub funcs: Vec<PinFn>,
    /// Provenance of this description.
    pub note: String,
}

/// A bus the MCU exposes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bus {
    /// Which kind of bus.
    pub kind: Cap,
    /// Unit number, as the sketch API addresses it.
    pub unit: u8,
    /// Human label, e.g. `qwiic`.
    pub label: String,
}

/// The microcontroller (the real-time plane).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mcu {
    /// Part name.
    pub name: String,
    /// Core name.
    pub core: String,
    /// Clock in MHz.
    pub mhz: u32,
    /// Program flash in kB.
    pub flash_kb: u32,
    /// SRAM in kB.
    pub ram_kb: u32,
    /// The RTOS sketches run on.
    pub rtos: String,
    /// The header pins.
    pub pins: Vec<PinDesc>,
    /// The buses.
    pub buses: Vec<Bus>,
}

impl Mcu {
    /// The description of pin `id`, if the header has it.
    pub fn pin(&self, id: &str) -> Option<&PinDesc> {
        self.pins.iter().find(|p| p.id == id)
    }

    /// The bus of `kind` with unit number `unit`.
    pub fn bus(&self, kind: Cap, unit: u8) -> Option<&Bus> {
        self.buses.iter().find(|b| b.kind == kind && b.unit == unit)
    }

    fn to_json(&self) -> Json {
        Json::obj(vec![
            ("name", Json::s(self.name.clone())),
            ("core", Json::s(self.core.clone())),
            ("mhz", Json::i(self.mhz as i64)),
            ("flash_kb", Json::i(self.flash_kb as i64)),
            ("ram_kb", Json::i(self.ram_kb as i64)),
            ("rtos", Json::s(self.rtos.clone())),
            (
                "pins",
                Json::arr(self.pins.iter().map(pin_to_json).collect()),
            ),
            (
                "buses",
                Json::arr(self.buses.iter().map(bus_to_json).collect()),
            ),
        ])
    }

    fn from_json(v: &Json) -> Option<Mcu> {
        Some(Mcu {
            name: v.str("name")?.to_string(),
            core: v.str("core")?.to_string(),
            mhz: v.uint("mhz")?,
            flash_kb: v.uint("flash_kb")?,
            ram_kb: v.uint("ram_kb")?,
            rtos: v.str("rtos")?.to_string(),
            pins: v
                .list("pins")?
                .iter()
                .map(pin_from_json)
                .collect::<Option<Vec<_>>>()?,
            buses: v
                .list("buses")?
                .iter()
                .map(bus_from_json)
                .collect::<Option<Vec<_>>>()?,
        })
    }
}

/// The Linux processor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mpu {
    /// Vendor, e.g. Qualcomm.
    pub vendor: String,
    /// Part name, e.g. QRB2210.
    pub name: String,
    /// Core count.
    pub cores: u8,
    /// Clock in MHz.
    pub mhz: u32,
}

/// A neural accelerator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Npu {
    /// Part name.
    pub name: String,
    /// Dense TOPS.
    pub tops: u32,
}

/// Where a model call can run, cheapest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ModelTier {
    /// A tiny model on the MPU's CPU.
    LocalTiny,
    /// A model on the NPU or GPU.
    LocalAccelerated,
    /// A model on a LAN host or an API.
    RemoteApi,
}

impl ModelTier {
    /// Wire name.
    pub fn name(self) -> &'static str {
        match self {
            ModelTier::LocalTiny => "local-tiny",
            ModelTier::LocalAccelerated => "local-accelerated",
            ModelTier::RemoteApi => "remote-api",
        }
    }

    /// Parse a wire name.
    pub fn parse(s: &str) -> Option<ModelTier> {
        match s {
            "local-tiny" => Some(ModelTier::LocalTiny),
            "local-accelerated" => Some(ModelTier::LocalAccelerated),
            "remote-api" => Some(ModelTier::RemoteApi),
            _ => None,
        }
    }
}

/// The hardware manifest of one board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardProfile {
    /// `uno-q`, `ventuno-q`, or `unknown`.
    pub model: String,
    /// Linux user-space architecture, e.g. `aarch64`.
    pub arch: String,
    /// Where this profile came from.
    pub source: Source,
    /// The Linux processor, if known.
    pub mpu: Option<Mpu>,
    /// The GPU, if known.
    pub gpu: Option<String>,
    /// The neural accelerator, if there is one.
    pub npu: Option<Npu>,
    /// The microcontroller, if known.
    pub mcu: Option<Mcu>,
    /// The Linux distribution.
    pub os: Option<String>,
    /// RAM visible to Linux in MB, if known.
    pub ram_mb: Option<u32>,
    /// Storage visible to Linux in MB, if known.
    pub storage_mb: Option<u32>,
    /// What the board has.
    pub caps: Caps,
    /// Toolchains present, by language name.
    pub toolchains: Vec<String>,
    /// Where model calls can run.
    pub model_tiers: Vec<ModelTier>,
    /// Statements this profile makes that have not been checked on a board.
    pub unverified: Vec<String>,
    /// ISO-8601 time of the last probe, if any.
    pub probed_at: Option<String>,
}

fn pin_to_json(p: &PinDesc) -> Json {
    Json::obj(vec![
        ("id", Json::s(p.id.clone())),
        (
            "funcs",
            Json::arr(p.funcs.iter().map(|f| Json::s(f.name())).collect()),
        ),
        ("note", Json::s(p.note.clone())),
    ])
}

fn pin_from_json(v: &Json) -> Option<PinDesc> {
    Some(PinDesc {
        id: v.str("id")?.to_string(),
        funcs: v
            .list("funcs")?
            .iter()
            .map(|f| PinFn::parse(f.as_str()?))
            .collect::<Option<Vec<_>>>()?,
        note: v.str("note").unwrap_or_default().to_string(),
    })
}

fn bus_to_json(b: &Bus) -> Json {
    Json::obj(vec![
        ("kind", Json::s(b.kind.name())),
        ("unit", Json::i(b.unit as i64)),
        ("label", Json::s(b.label.clone())),
    ])
}

fn bus_from_json(v: &Json) -> Option<Bus> {
    Some(Bus {
        kind: Cap::parse(v.str("kind")?)?,
        unit: v.uint("unit")? as u8,
        label: v.str("label")?.to_string(),
    })
}

impl BoardProfile {
    /// A profile for an unidentified host.
    pub fn unknown(arch: &str) -> BoardProfile {
        BoardProfile {
            model: "unknown".into(),
            arch: arch.into(),
            source: Source::Probed,
            mpu: None,
            gpu: None,
            npu: None,
            mcu: None,
            os: None,
            ram_mb: None,
            storage_mb: None,
            caps: Caps::NONE,
            toolchains: vec![],
            model_tiers: vec![ModelTier::RemoteApi],
            unverified: vec!["no board identified".into()],
            probed_at: None,
        }
    }

    /// Serialize.
    pub fn to_json(&self) -> Json {
        Json::obj(vec![
            ("model", Json::s(self.model.clone())),
            ("arch", Json::s(self.arch.clone())),
            ("source", Json::s(self.source.name())),
            (
                "mpu",
                self.mpu.as_ref().map_or(Json::Null, |m| {
                    Json::obj(vec![
                        ("vendor", Json::s(m.vendor.clone())),
                        ("name", Json::s(m.name.clone())),
                        ("cores", Json::i(m.cores as i64)),
                        ("mhz", Json::i(m.mhz as i64)),
                    ])
                }),
            ),
            ("gpu", self.gpu.clone().map_or(Json::Null, Json::s)),
            (
                "npu",
                self.npu.as_ref().map_or(Json::Null, |n| {
                    Json::obj(vec![
                        ("name", Json::s(n.name.clone())),
                        ("tops", Json::i(n.tops as i64)),
                    ])
                }),
            ),
            ("mcu", self.mcu.as_ref().map_or(Json::Null, Mcu::to_json)),
            ("os", self.os.clone().map_or(Json::Null, Json::s)),
            (
                "ram_mb",
                self.ram_mb.map_or(Json::Null, |v| Json::i(v as i64)),
            ),
            (
                "storage_mb",
                self.storage_mb.map_or(Json::Null, |v| Json::i(v as i64)),
            ),
            ("caps", self.caps.to_json()),
            (
                "toolchains",
                Json::arr(self.toolchains.iter().map(|t| Json::s(t.clone())).collect()),
            ),
            (
                "model_tiers",
                Json::arr(self.model_tiers.iter().map(|t| Json::s(t.name())).collect()),
            ),
            (
                "unverified",
                Json::arr(self.unverified.iter().map(|u| Json::s(u.clone())).collect()),
            ),
            (
                "probed_at",
                self.probed_at.clone().map_or(Json::Null, Json::s),
            ),
        ])
    }

    /// Parse; `None` if any field is missing or malformed.
    pub fn from_json(v: &Json) -> Option<BoardProfile> {
        Some(BoardProfile {
            model: v.str("model")?.to_string(),
            arch: v.str("arch")?.to_string(),
            source: Source::parse(v.str("source")?)?,
            mpu: match v.get("mpu") {
                Some(m) if !m.is_null() => Some(Mpu {
                    vendor: m.str("vendor")?.to_string(),
                    name: m.str("name")?.to_string(),
                    cores: m.uint("cores")? as u8,
                    mhz: m.uint("mhz")?,
                }),
                _ => None,
            },
            gpu: match v.get("gpu") {
                Some(g) if !g.is_null() => Some(g.as_str()?.to_string()),
                _ => None,
            },
            npu: match v.get("npu") {
                Some(n) if !n.is_null() => Some(Npu {
                    name: n.str("name")?.to_string(),
                    tops: n.uint("tops")?,
                }),
                _ => None,
            },
            mcu: match v.get("mcu") {
                Some(m) if !m.is_null() => Some(Mcu::from_json(m)?),
                _ => None,
            },
            os: v.str("os").map(str::to_string),
            ram_mb: v.uint("ram_mb"),
            storage_mb: v.uint("storage_mb"),
            caps: Caps::from_json(v.get("caps")?)?,
            toolchains: v
                .list("toolchains")?
                .iter()
                .map(|t| t.as_str().map(str::to_string))
                .collect::<Option<Vec<_>>>()?,
            model_tiers: v
                .list("model_tiers")?
                .iter()
                .map(|t| ModelTier::parse(t.as_str()?))
                .collect::<Option<Vec<_>>>()?,
            unverified: v
                .list("unverified")?
                .iter()
                .map(|u| u.as_str().map(str::to_string))
                .collect::<Option<Vec<_>>>()?,
            probed_at: v.str("probed_at").map(str::to_string),
        })
    }

    /// Mark RAM/storage as unknown; add a note under `unverified`.
    pub fn with_unverified(mut self, note: &str) -> BoardProfile {
        self.unverified.push(note.into());
        self
    }
}

/// The classic UNO header as the Q boards present it: `D0..D13`, `A0..A5`
/// (analog-capable), and the MCU's user LED.
///
/// Arduino documents "traditional UNO headers" and VENTUNO Q's "UNO Shield
/// Headers", not this pin table; the PWM assignment is the classic UNO's and
/// is flagged `unverified` in every prior that uses it.
pub fn classic_uno_pins(pwm_verified: bool) -> Vec<PinDesc> {
    let mut pins = Vec::new();
    for n in 0..=13u8 {
        let pwm = matches!(n, 3 | 5 | 6 | 9 | 10 | 11);
        let mut funcs = vec![PinFn::DigitalIn, PinFn::DigitalOut];
        if pwm {
            funcs.push(PinFn::Pwm);
        }
        pins.push(PinDesc {
            id: format!("D{n}"),
            funcs,
            note: if pwm && !pwm_verified {
                "classic UNO PWM pin; verify on hardware".into()
            } else {
                String::new()
            },
        });
    }
    for n in 0..=5u8 {
        pins.push(PinDesc {
            id: format!("A{n}"),
            funcs: vec![PinFn::AnalogIn, PinFn::DigitalIn],
            note: String::new(),
        });
    }
    pins.push(PinDesc {
        id: "LED".into(),
        funcs: vec![PinFn::DigitalOut],
        note: "MCU user LED".into(),
    });
    pins
}

fn qwiic_bus() -> Bus {
    Bus {
        kind: Cap::I2c,
        unit: 1,
        label: "qwiic".into(),
    }
}

/// The UNO Q prior, from Arduino's documentation: Dragonwing QRB2210
/// (4× Cortex-A53 @ 2.0 GHz), STM32U585 (Cortex-M33 @ 160 MHz, 2 MB flash,
/// 786 kB SRAM, sketches on Zephyr), Debian, Wi-Fi 5, Bluetooth 5.1, Qwiic.
/// RAM and storage come in variants (LPDDR4X 2 or 4 GB; eMMC 16 or 32 GB)
/// and are left unknown until probed.
pub fn prior_uno_q() -> BoardProfile {
    BoardProfile {
        model: UNO_Q.into(),
        arch: "aarch64".into(),
        source: Source::Prior,
        mpu: Some(Mpu {
            vendor: "Qualcomm Dragonwing".into(),
            name: "QRB2210".into(),
            cores: 4,
            mhz: 2000,
        }),
        gpu: Some("Adreno".into()),
        npu: None,
        mcu: Some(Mcu {
            name: "STM32U585".into(),
            core: "Cortex-M33".into(),
            mhz: 160,
            flash_kb: 2048,
            ram_kb: 786,
            rtos: "Zephyr (Arduino Core)".into(),
            pins: classic_uno_pins(false),
            buses: vec![qwiic_bus()],
        }),
        os: Some("Debian".into()),
        ram_mb: None,
        storage_mb: None,
        caps: Caps::of(&[
            Cap::Led,
            Cap::GpioRead,
            Cap::GpioWrite,
            Cap::Pwm,
            Cap::Adc,
            Cap::I2c,
            Cap::Wifi,
            Cap::Bluetooth,
            Cap::RtosSketch,
            Cap::Debian,
            Cap::ToolchainC,
            Cap::ToolchainCpp,
            Cap::ToolchainPython,
        ]),
        toolchains: vec!["c".into(), "cpp".into(), "python".into()],
        model_tiers: vec![ModelTier::RemoteApi],
        unverified: vec![
            "RAM is 2 GB or 4 GB LPDDR4X by variant; probe this board".into(),
            "eMMC is 16 GB or 32 GB by variant; probe this board".into(),
            "Adreno model number is not stated by Arduino's docs".into(),
            "PWM-capable pins follow the classic UNO layout; not confirmed for UNO Q".into(),
            "a local tiny model runs on the CPU in community reports; not verified here".into(),
        ],
        probed_at: None,
    }
}

/// The VENTUNO Q prior, from Arduino's documentation: Dragonwing IQ8
/// (QCS8275, octa-core Cortex, Hexagon NPU up to 40 dense TOPS), STM32H5F5
/// (Cortex-M33 @ 250 MHz, 4 MB flash, 1.5 MB RAM), Ubuntu, 2.5GbE,
/// Wi-Fi 6, Bluetooth 5.3, Qwiic, UNO-shield headers. RAM and storage are
/// not stated by Arduino's docs and are left unknown until probed.
pub fn prior_ventuno_q() -> BoardProfile {
    BoardProfile {
        model: VENTUNO_Q.into(),
        arch: "aarch64".into(),
        source: Source::Prior,
        mpu: Some(Mpu {
            vendor: "Qualcomm Dragonwing".into(),
            name: "IQ8 (QCS8275)".into(),
            cores: 8,
            mhz: 0,
        }),
        gpu: Some("Adreno".into()),
        npu: Some(Npu {
            name: "Hexagon Tensor".into(),
            tops: 40,
        }),
        mcu: Some(Mcu {
            name: "STM32H5F5".into(),
            core: "Cortex-M33".into(),
            mhz: 250,
            flash_kb: 4096,
            ram_kb: 1536,
            rtos: "Zephyr (Arduino Core)".into(),
            pins: classic_uno_pins(false),
            buses: vec![qwiic_bus()],
        }),
        os: Some("Ubuntu".into()),
        ram_mb: None,
        storage_mb: None,
        caps: Caps::of(&[
            Cap::Led,
            Cap::GpioRead,
            Cap::GpioWrite,
            Cap::Pwm,
            Cap::Adc,
            Cap::I2c,
            Cap::Camera,
            Cap::Display,
            Cap::Npu,
            Cap::Ethernet,
            Cap::Wifi,
            Cap::Bluetooth,
            Cap::RtosSketch,
            Cap::Ubuntu,
            Cap::ToolchainC,
            Cap::ToolchainCpp,
            Cap::ToolchainPython,
            Cap::LocalModel,
        ]),
        toolchains: vec!["c".into(), "cpp".into(), "python".into()],
        model_tiers: vec![ModelTier::LocalAccelerated, ModelTier::RemoteApi],
        unverified: vec![
            "RAM size and type are not stated by Arduino's docs; probe this board".into(),
            "onboard storage is not stated by Arduino's docs; probe this board".into(),
            "MPU clock is not stated by Arduino's docs".into(),
            "PWM-capable pins follow the classic UNO layout; not confirmed for VENTUNO Q".into(),
        ],
        probed_at: None,
    }
}

impl std::fmt::Display for BoardProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_json().to_string())
    }
}

/// A prior by model name.
pub fn prior(model: &str) -> Option<BoardProfile> {
    match model {
        UNO_Q => Some(prior_uno_q()),
        VENTUNO_Q => Some(prior_ventuno_q()),
        _ => None,
    }
}

/// Guess the Q-board model from the device tree's `model` and `compatible`
/// strings (any QRB2210-ish string means UNO Q; QCS8275-ish means VENTUNO Q).
pub fn classify(model: &str, compat: &str) -> Option<&'static str> {
    let hay = format!("{} {}", model, compat).to_ascii_lowercase();
    // "ventuno q" contains "uno q", so the bigger sibling is tested first.
    if hay.contains("qcs8275") || hay.contains("ventuno") {
        Some(VENTUNO_Q)
    } else if hay.contains("qrb2210")
        || hay.contains("uno q")
        || hay.contains("unoq")
        || hay.contains("uno-q")
    {
        Some(UNO_Q)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priors_round_trip() {
        for p in [prior_uno_q(), prior_ventuno_q()] {
            let j = p.to_string();
            let back = BoardProfile::from_json(&Json::parse(&j).unwrap()).unwrap();
            assert_eq!(back, p, "{j}");
        }
        let j = BoardProfile::unknown("x86_64").to_string();
        assert!(j.contains("\"model\":\"unknown\""));
        assert!(BoardProfile::from_json(&Json::parse("{\"model\":\"x\"}").unwrap()).is_none());
    }

    #[test]
    fn uno_q_prior_states_only_documented_facts() {
        let p = prior_uno_q();
        let m = p.mcu.as_ref().unwrap();
        assert_eq!(
            (m.name.as_str(), m.mhz, m.flash_kb, m.ram_kb),
            ("STM32U585", 160, 2048, 786)
        );
        assert_eq!(p.mpu.as_ref().unwrap().name, "QRB2210");
        assert_eq!(p.os.as_deref(), Some("Debian"));
        assert_eq!((p.ram_mb, p.storage_mb), (None, None));
        assert!(p.caps.has(Cap::I2c));
        assert!(!p.caps.has(Cap::CanFd));
        assert!(!p.caps.has(Cap::LocalModel));
        assert_eq!(m.bus(Cap::I2c, 1).unwrap().label, "qwiic");
        assert_eq!(
            m.pin("D3").unwrap().funcs,
            vec![PinFn::DigitalIn, PinFn::DigitalOut, PinFn::Pwm]
        );
        assert!(!m.pin("D4").unwrap().funcs.contains(&PinFn::Pwm));
        assert_eq!(p.unverified.len(), 5);
    }

    #[test]
    fn ventuno_q_prior_states_only_documented_facts() {
        let p = prior_ventuno_q();
        assert_eq!(p.npu.as_ref().unwrap().tops, 40);
        assert_eq!(p.mcu.as_ref().unwrap().mhz, 250);
        assert_eq!(p.os.as_deref(), Some("Ubuntu"));
        assert_eq!((p.ram_mb, p.storage_mb), (None, None));
        assert!(p.caps.has(Cap::LocalModel) && p.caps.has(Cap::Ethernet));
        assert!(!p.caps.has(Cap::Debian));
    }

    #[test]
    fn classify_recognizes_live_uno_q_device_tree() {
        // Measured on Thor 2026-12-31 from the attached UNO Q, serial 577674802.
        // model = "Arduino SA,Imola"; compatible includes qcom,qrb2210.
        assert_eq!(
            classify(
                "Arduino SA,Imola",
                "arduino,imola,qcom,qcm2290,qcom,qrb2210"
            ),
            Some(UNO_Q)
        );
        assert_eq!(
            classify("NVIDIA Jetson AGX Thor Developer Kit", "nvidia,tegra264"),
            None
        );
    }

    #[test]
    fn classify_recognizes_the_family() {
        assert_eq!(classify("Arduino UNO Q", ""), Some(UNO_Q));
        assert_eq!(classify("qcom,qrb2210", ""), Some(UNO_Q));
        assert_eq!(classify("Arduino VENTUNO Q", ""), Some(VENTUNO_Q));
        assert_eq!(classify("qcom,qcs8275", ""), Some(VENTUNO_Q));
        assert_eq!(classify("Raspberry Pi 4", "brcm,bcm2711"), None);
    }

    #[test]
    fn levels_and_functions_parse() {
        assert_eq!(Level::parse("high"), Some(Level::High));
        assert_eq!(Level::parse("hi"), None);
        assert!(Level::High.read() && !Level::Low.read() && !Level::Float.read());
        assert_eq!(PinFn::parse("pwm"), Some(PinFn::Pwm));
    }
}
