#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! `qroom-hal` — the kernel's hands: a typed, batched bridge to the
//! real-time plane, the compiler that turns a sketch into a rule table, and a
//! simulated MCU to prove the contract before any board is involved.
//!
//! On hardware the bridge is a small shim over `arduino-router` (Arduino's
//! MessagePack-RPC star between the Linux MPU and the MCU). The kernel never
//! talks to a pin directly and never accepts a sketch that has not been
//! compiled against the board profile it will run on.

pub mod bridge;
pub mod probe;
pub mod profile;
pub mod sim;
pub mod sketch;

pub use bridge::{Bridge, HalError, Level, McuInfo, McuState, PinMode, PinState, Slot, Stimulus};
pub use profile::{builtin_names, SimProfile, PROFILE_SCHEMA};
pub use sim::{sim_board, SimBridge};
pub use sketch::{compile, Image};
