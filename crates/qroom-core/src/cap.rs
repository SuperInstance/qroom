//! What the *board* has. A capability is hardware or a toolchain that exists
//! on a specific machine; an app's manifest may only claim capabilities the
//! board profile lists (see [`crate::manifest`]). Permissions — who may act —
//! live in [`crate::perm`].

use std::collections::BTreeSet;

use crate::json::Json;

/// A hardware or toolchain capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Cap {
    /// User-controllable LEDs.
    Led,
    /// Digital input pins.
    GpioRead,
    /// Digital output pins.
    GpioWrite,
    /// Pulse-width output.
    Pwm,
    /// Analog input.
    Adc,
    /// I²C buses (the Qwiic connector on UNO Q family boards).
    I2c,
    /// SPI buses.
    Spi,
    /// UARTs.
    Uart,
    /// CAN-FD.
    CanFd,
    /// A camera input.
    Camera,
    /// A display output.
    Display,
    /// Audio in or out.
    Audio,
    /// A neural accelerator.
    Npu,
    /// Wired Ethernet.
    Ethernet,
    /// Wi-Fi.
    Wifi,
    /// Bluetooth.
    Bluetooth,
    /// The MCU runs sketches on an RTOS (Zephyr on the Q boards).
    RtosSketch,
    /// Debian Linux on the MPU.
    Debian,
    /// Ubuntu Linux on the MPU.
    Ubuntu,
    /// A C compiler on the board.
    ToolchainC,
    /// A C++ compiler on the board.
    ToolchainCpp,
    /// A Python interpreter on the board.
    ToolchainPython,
    /// A Rust compiler on the board.
    ToolchainRust,
    /// A local model runtime.
    LocalModel,
}

impl Cap {
    /// Every capability, in declaration order.
    pub const ALL: [Cap; 24] = [
        Cap::Led,
        Cap::GpioRead,
        Cap::GpioWrite,
        Cap::Pwm,
        Cap::Adc,
        Cap::I2c,
        Cap::Spi,
        Cap::Uart,
        Cap::CanFd,
        Cap::Camera,
        Cap::Display,
        Cap::Audio,
        Cap::Npu,
        Cap::Ethernet,
        Cap::Wifi,
        Cap::Bluetooth,
        Cap::RtosSketch,
        Cap::Debian,
        Cap::Ubuntu,
        Cap::ToolchainC,
        Cap::ToolchainCpp,
        Cap::ToolchainPython,
        Cap::ToolchainRust,
        Cap::LocalModel,
    ];

    /// Wire name.
    pub fn name(self) -> &'static str {
        match self {
            Cap::Led => "led",
            Cap::GpioRead => "gpio_read",
            Cap::GpioWrite => "gpio_write",
            Cap::Pwm => "pwm",
            Cap::Adc => "adc",
            Cap::I2c => "i2c",
            Cap::Spi => "spi",
            Cap::Uart => "uart",
            Cap::CanFd => "can_fd",
            Cap::Camera => "camera",
            Cap::Display => "display",
            Cap::Audio => "audio",
            Cap::Npu => "npu",
            Cap::Ethernet => "ethernet",
            Cap::Wifi => "wifi",
            Cap::Bluetooth => "bluetooth",
            Cap::RtosSketch => "rtos_sketch",
            Cap::Debian => "debian",
            Cap::Ubuntu => "ubuntu",
            Cap::ToolchainC => "toolchain_c",
            Cap::ToolchainCpp => "toolchain_cpp",
            Cap::ToolchainPython => "toolchain_python",
            Cap::ToolchainRust => "toolchain_rust",
            Cap::LocalModel => "local_model",
        }
    }

    /// Parse a wire name.
    pub fn parse(s: &str) -> Option<Cap> {
        Cap::ALL.into_iter().find(|c| c.name() == s)
    }
}

impl std::fmt::Display for Cap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// An ordered capability set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Caps(pub BTreeSet<Cap>);

impl Caps {
    /// An empty set.
    pub const NONE: Caps = Caps(BTreeSet::new());

    /// A set from a list.
    pub fn of(items: &[Cap]) -> Caps {
        Caps(items.iter().copied().collect())
    }

    /// Add a capability.
    pub fn insert(&mut self, c: Cap) {
        self.0.insert(c);
    }

    /// Whether `c` is present.
    pub fn has(&self, c: Cap) -> bool {
        self.0.contains(&c)
    }

    /// Whether every capability in `other` is present.
    pub fn covers(&self, other: &Caps) -> bool {
        other.0.iter().all(|c| self.0.contains(c))
    }

    /// The capabilities in `other` that are missing here, in order.
    pub fn missing(&self, other: &Caps) -> Vec<Cap> {
        other.0.difference(&self.0).copied().collect()
    }

    /// Number of capabilities.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Iterate in order.
    pub fn iter(&self) -> impl Iterator<Item = Cap> + '_ {
        self.0.iter().copied()
    }

    /// Intersection with `other`.
    pub fn intersection(&self, other: &Caps) -> Caps {
        Caps(self.0.intersection(&other.0).copied().collect())
    }

    /// A JSON array of wire names.
    pub fn to_json(&self) -> Json {
        Json::arr(self.iter().map(|c| Json::s(c.name())).collect())
    }

    /// Parse a JSON array of wire names; `None` on any unknown name or
    /// duplicate.
    pub fn from_json(v: &Json) -> Option<Caps> {
        let items = v.as_arr()?;
        let mut out = BTreeSet::new();
        for it in items {
            let c = Cap::parse(it.as_str()?)?;
            if !out.insert(c) {
                return None;
            }
        }
        Some(Caps(out))
    }
}
