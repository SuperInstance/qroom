#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! `qroom-core` — the room kernel's contract, with zero dependencies.
//!
//! QRoom is a resident *room kernel* for Arduino UNO Q and VENTUNO Q: a
//! user-space service that owns the OS contract that apps, agents and the LAN
//! page all speak to, while Linux keeps the MPU and Zephyr keeps the MCU.
//! This crate holds the pure parts of that contract so they can run anywhere:
//!
//! * [`json`] — strict JSON value, parser and deterministic writer.
//! * [`codec`] — SHA-256, SHA-1, Base64, hex, and random bytes.
//! * [`time`] — clocks and ISO-8601 stamps.
//! * [`cap`] — what the *board* has (hardware capabilities).
//! * [`perm`] — what a *principal* may do (session permissions).
//! * [`board`] — the hardware manifest (`/capabilities`) and its priors.
//! * [`manifest`] — what an app claims, and the rule "an app cannot claim
//!   hardware the board does not have".
//! * [`log`] — the append-only, hash-chained event log; the source of truth.
//! * [`vitality`] — ShellVitality: the machine's own "room temperature".

pub mod board;
pub mod cap;
pub mod codec;
pub mod json;
pub mod log;
pub mod manifest;
pub mod perm;
pub mod time;
pub mod vitality;

pub use json::Json;
