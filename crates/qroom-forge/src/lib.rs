#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! `qroom-forge` — the kernel itself.
//!
//! One thread owns every piece of state and every side effect; the LAN
//! page, the MCP tools and the CLI all talk to it through [`KernelHandle`].
//! State is a fold of the event log: every mutation is an event appended
//! first and applied second, and replaying the log rebuilds it — so two
//! kernels fed the same log are the same room, and a page is a view, never
//! the owner of state.
//!
//! * [`kernel`] — the kernel, its actions, the app supervisor and watchdog.
//! * [`session`] — pairing and bearer tokens.
//! * [`forge`] — the agent loop: read the machine, build, try it on the MCU,
//!   promote or roll back, remember.
//! * [`experience`] — traces, skills and failure memory.
//! * [`workspace`], [`shell`] — the agent's file access and its one
//!   approval-gated shell.

pub mod experience;
pub mod forge;
pub mod kernel;
pub mod session;
pub mod shell;
pub mod workspace;

pub use experience::{Experience, Outcome, Recall, Trace};
pub use forge::{ForgeTask, Model, ModelError, ScriptedModel};
pub use kernel::{
    spawn, ActionSpec, Approval, ApprovalPolicy, Kernel, KernelConfig, KernelHandle, Receipt,
    ACTIONS,
};
pub use session::{PairError, Sessions};
pub use workspace::Workspace;
