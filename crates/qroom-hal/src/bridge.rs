//! The bridge between the kernel (on Linux) and the real-time plane (the MCU).
//!
//! Every operation is typed and checked; nothing here takes a register or a
//! raw number. The kernel calls [`Bridge::flash`] only with an [`Image`],
//! which only the compiler can produce, and the MCU re-checks the image's
//! claims against its *actual* pin map at boot — so a sketch compiled against
//! a stale or hallucinated profile is refused before it runs, never after.

use std::fmt;

pub use qroom_core::board::Level;
use qroom_core::json::Json;

pub use crate::sketch::Image;

/// A 32-byte digest.
pub type Hash = [u8; 32];

/// A place an image can live. `A` and `B` are the two bootable slots; the
/// stage slot is where a candidate is written and tried before promotion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Slot {
    /// First bootable slot.
    A,
    /// Second bootable slot.
    B,
    /// The slot a candidate is tried in; never the fallback.
    Stage,
}

impl Slot {
    /// Wire name.
    pub fn name(self) -> &'static str {
        match self {
            Slot::A => "a",
            Slot::B => "b",
            Slot::Stage => "stage",
        }
    }

    /// Parse a wire name.
    pub fn parse(s: &str) -> Option<Slot> {
        match s {
            "a" => Some(Slot::A),
            "b" => Some(Slot::B),
            "stage" => Some(Slot::Stage),
            _ => None,
        }
    }

    /// The other bootable slot.
    pub fn other(self) -> Slot {
        match self {
            Slot::A => Slot::B,
            _ => Slot::A,
        }
    }
}

impl fmt::Display for Slot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// How a pin is configured right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinMode {
    /// Not driven, not read.
    Unconfigured,
    /// Digital input.
    Input,
    /// Digital output.
    Output,
    /// Pulse-width output.
    Pwm,
}

impl PinMode {
    /// Wire name.
    pub fn name(self) -> &'static str {
        match self {
            PinMode::Unconfigured => "unconfigured",
            PinMode::Input => "input",
            PinMode::Output => "output",
            PinMode::Pwm => "pwm",
        }
    }
}

/// What the MCU reports about one pin.
#[derive(Debug, Clone, PartialEq)]
pub struct PinState {
    /// Pin label.
    pub id: String,
    /// Current configuration.
    pub mode: PinMode,
    /// The level it is driven to, or reads, if any.
    pub level: Option<Level>,
    /// PWM duty 0..=255 if in PWM mode.
    pub duty: Option<u8>,
}

impl PinState {
    /// A fresh, unconfigured pin.
    pub fn new(id: &str) -> PinState {
        PinState {
            id: id.to_string(),
            mode: PinMode::Unconfigured,
            level: None,
            duty: None,
        }
    }

    /// Serialize.
    pub fn to_json(&self) -> Json {
        let mut v = Json::obj(vec![
            ("pin", Json::s(self.id.clone())),
            ("mode", Json::s(self.mode.name())),
            (
                "level",
                self.level.map_or(Json::Null, |l| Json::s(l.name())),
            ),
        ]);
        if let Some(d) = self.duty {
            v.set_in_place("duty", Json::i(d as i64));
        }
        v
    }
}

/// Whether the MCU is executing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McuState {
    /// Reset asserted; about to run.
    Booting,
    /// Executing a sketch.
    Running,
    /// Stopped by a fault; outputs hold their last driven state until reset.
    Halted,
}

impl McuState {
    /// Wire name.
    pub fn name(self) -> &'static str {
        match self {
            McuState::Booting => "booting",
            McuState::Running => "running",
            McuState::Halted => "halted",
        }
    }
}

/// The MCU's self-description.
#[derive(Debug, Clone, PartialEq)]
pub struct McuInfo {
    /// Execution state.
    pub state: McuState,
    /// The slot being executed.
    pub active: Option<Slot>,
    /// The slot to fall back to.
    pub previous: Option<Slot>,
    /// Sketch ticks since boot — the heartbeat.
    pub tick: u64,
    /// Digest of the running image.
    pub image: Option<Hash>,
    /// Number of pins owned by the running sketch.
    pub owned_pins: usize,
    /// Faults since boot of the kernel.
    pub faults: u32,
    /// The last fault, if any.
    pub last_fault: Option<String>,
    /// Every pin.
    pub pins: Vec<PinState>,
}

impl McuInfo {
    /// Serialize.
    pub fn to_json(&self) -> Json {
        let hex =
            |h: &Option<Hash>| h.map_or(Json::Null, |h| Json::s(qroom_core::codec::hex_encode(&h)));
        Json::obj(vec![
            ("state", Json::s(self.state.name())),
            (
                "active",
                self.active.map_or(Json::Null, |s| Json::s(s.name())),
            ),
            (
                "previous",
                self.previous.map_or(Json::Null, |s| Json::s(s.name())),
            ),
            ("tick", Json::i(self.tick as i64)),
            ("image", hex(&self.image)),
            ("owned_pins", Json::i(self.owned_pins as i64)),
            ("faults", Json::i(self.faults as i64)),
            (
                "last_fault",
                self.last_fault.clone().map_or(Json::Null, Json::s),
            ),
            (
                "pins",
                Json::arr(self.pins.iter().map(PinState::to_json).collect()),
            ),
        ])
    }
}

/// Something the test harness does to the world around the MCU. `Pin` drives
/// an input pin (a button, in simulation — on hardware it needs a wire or a
/// finger, and the bridge says so); `Sensor` sets a simulated I²C sensor.
#[derive(Debug, Clone, PartialEq)]
pub enum Stimulus {
    /// Drive an input pin.
    Pin {
        /// Pin label.
        pin: String,
        /// Level to drive.
        level: Level,
    },
    /// Make the simulated sensor at `bus`/`addr` read `c` °C.
    Sensor {
        /// Bus unit.
        bus: u8,
        /// Device address.
        addr: u8,
        /// Temperature in °C.
        c: f64,
    },
}

/// Why the bridge refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HalError {
    /// The MCU header has no such pin.
    NoSuchPin(String),
    /// The pin exists but cannot do what was asked.
    BadMode {
        /// Pin label.
        pin: String,
        /// What was needed.
        want: &'static str,
        /// What the pin is.
        have: String,
    },
    /// No device at that bus/address.
    NoDevice {
        /// Bus unit.
        bus: u8,
        /// Device address.
        addr: u8,
    },
    /// The MCU is halted; nothing can be done until it is reset.
    McuDown(String),
    /// The image's claims do not hold on this MCU.
    Claim {
        /// Pin label.
        pin: String,
        /// Why it was refused.
        reason: String,
    },
    /// The operation would disturb something that is running.
    Busy(String),
    /// Anything else.
    Io(String),
}

impl fmt::Display for HalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HalError::NoSuchPin(p) => write!(f, "no pin {p} on the MCU header"),
            HalError::BadMode { pin, want, have } => {
                write!(f, "pin {pin} cannot {want}; it is {have}")
            }
            HalError::NoDevice { bus, addr } => {
                write!(f, "no device at i2c bus {bus} address {addr:#04x}")
            }
            HalError::McuDown(why) => write!(f, "mcu is halted: {why}"),
            HalError::Claim { pin, reason } => write!(f, "image claim on {pin} refused: {reason}"),
            HalError::Busy(why) => write!(f, "busy: {why}"),
            HalError::Io(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for HalError {}

impl HalError {
    /// A short code for the wire.
    pub fn code(&self) -> &'static str {
        match self {
            HalError::NoSuchPin(_) => "no_pin",
            HalError::BadMode { .. } => "bad_mode",
            HalError::NoDevice { .. } => "no_device",
            HalError::McuDown(_) => "mcu_down",
            HalError::Claim { .. } => "claim_refused",
            HalError::Busy(_) => "busy",
            HalError::Io(_) => "io",
        }
    }

    /// A code and a message, as the wire shows them.
    pub fn to_json(&self) -> Json {
        Json::obj(vec![
            ("code", Json::s(self.code())),
            ("message", Json::s(self.to_string())),
        ])
    }
}

/// The real-time plane, as the kernel is allowed to see it.
///
/// Calls are coarse and batched by nature: one call is one pin operation or
/// one whole image, never a register poked a byte at a time. Nothing here can
/// touch the root file system or the Linux side.
pub trait Bridge: Send {
    /// The MCU's self-description.
    fn info(&self) -> McuInfo;
    /// Drive a pin from the kernel (page widgets, tests). Refused while a
    /// running sketch owns the pin — the page never fights the sketch.
    fn write(&mut self, pin: &str, level: Level) -> Result<(), HalError>;
    /// Drive PWM from the kernel; same ownership rule.
    fn pwm(&mut self, pin: &str, duty: u8) -> Result<(), HalError>;
    /// Read a pin.
    fn read(&self, pin: &str) -> Result<PinState, HalError>;
    /// Read the I²C sensor at `bus`/`addr`, in its native unit.
    fn sensor(&mut self, bus: u8, addr: u8) -> Result<f64, HalError>;
    /// Write an image to a slot. The running slot never accepts a write; the
    /// inactive bootable slot does, because that is where a promotion lands.
    fn flash(&mut self, slot: Slot, image: Image) -> Result<(), HalError>;
    /// Reset the MCU and boot `slot`.
    fn boot(&mut self, slot: Slot) -> Result<(), HalError>;
    /// Reset the MCU and boot `slot`, recovering from a halt.
    fn recover(&mut self, slot: Slot) -> Result<(), HalError>;
    /// Stop running any sketch: the MCU stays alive, nothing owns a pin and
    /// outputs return to their reset state. What "nothing is active" means.
    fn idle(&mut self) -> Result<(), HalError>;
    /// Act on the world around the MCU (tests only).
    fn stimulate(&mut self, stim: Stimulus) -> Result<(), HalError>;
    /// Let `ms` pass for the MCU; returns the pins whose driven state changed.
    fn advance(&mut self, ms: u32) -> Vec<PinState>;

    /// Whether this plane's time moves only when the kernel advances it
    /// (a simulator) or on the chip's own clock (hardware). The kernel runs
    /// the sim clock only for a simulated plane, so a hardware bridge never
    /// has its time pushed twice.
    fn is_simulated(&self) -> bool {
        false
    }
}
