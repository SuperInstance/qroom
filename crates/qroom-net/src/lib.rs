#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! `qroom-net` — the room's LAN surface, from scratch on std's sockets.
//!
//! * [`http`] — HTTP/1.1: bounded heads and bodies, one body framing,
//!   keep-alive either side may end, and a plain client for tests and models.
//! * [`ws`] — WebSocket (RFC 6455): the handshake, the frame codec, a reader
//!   that enforces masking, size and UTF-8, and a client.
//! * [`service`] — the routes and the room's WebSocket, bound to a
//!   `KernelHandle`. The page is a view; this crate owns no state.
//! * [`mdns`] — `_qroom._tcp.local` announced and browsed, with no socket
//!   options (std has none), so it degrades to announce-only when a
//!   resolver daemon holds 5353.
//! * [`model`] — an OpenAI-compatible model over plain HTTP on the bench.
//!
//! No TLS. A bench daemon is for a link-local network; terminate TLS in front
//! of it the day it leaves one.

pub mod http;
pub mod mdns;
pub mod model;
pub mod service;
pub mod ws;

pub use mdns::{browse, spawn as spawn_mdns, MdnsHandle, RoomInfo};
pub use model::HttpModel;
pub use service::{route, serve, ServerConfig, ServerHandle};
pub use ws::WsClient;
