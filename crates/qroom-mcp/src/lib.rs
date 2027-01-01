#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! `qroom-mcp` — the room as a set of tools for a model that lives elsewhere.
//!
//! JSON-RPC 2.0 over newline-delimited stdio, in the shape of the Model
//! Context Protocol (`initialize`, `tools/list`, `tools/call`, `ping`), with
//! every tool a thin wrapper over one kernel action: the same permissions,
//! the same approvals, the same log. There is deliberately no tool to grant
//! an approval — the owner decides on the page, not the agent.

pub mod client;
pub mod server;

pub use client::{HttpKernel, KernelClient};
pub use server::{handle, serve_stdio, tools, Tool};
