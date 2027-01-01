//! What a *principal* may do. Permissions answer "who may call this action";
//! they are kept apart from [`crate::cap`] (what the *board* has) on purpose,
//! because an agent can hold the permission to flash without the board having
//! the hardware an app claims — and vice versa.

use std::fmt;

/// A permission bit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Perm {
    /// Read the board profile, app list, vitality, and pin/sensor state.
    Read,
    /// Drive pins and PWM from the page or an agent (`hal.*` writes).
    Operate,
    /// Install and stage an app (never runs it).
    Stage,
    /// Trial and promote a staged app; changes what the room runs.
    Promote,
    /// Roll back to the previous app.
    Rollback,
    /// Read the event log and traces.
    Logs,
    /// Read and write files under the agent's workspace.
    Workspace,
    /// Flash a sketch image to the MCU's staging slot.
    McuDeploy,
    /// Spend model calls (`model.infer`).
    ModelInfer,
    /// Run a shell command (off by default; needs [`Perm::Manage`] approval).
    ShellExec,
    /// Pair sessions, decide approvals, change policy. Held by the owner only.
    Manage,
}

impl Perm {
    /// Every permission, in declaration order.
    pub const ALL: [Perm; 11] = [
        Perm::Read,
        Perm::Operate,
        Perm::Stage,
        Perm::Promote,
        Perm::Rollback,
        Perm::Logs,
        Perm::Workspace,
        Perm::McuDeploy,
        Perm::ModelInfer,
        Perm::ShellExec,
        Perm::Manage,
    ];

    /// Wire name.
    pub fn name(self) -> &'static str {
        match self {
            Perm::Read => "read",
            Perm::Operate => "operate",
            Perm::Stage => "stage",
            Perm::Promote => "promote",
            Perm::Rollback => "rollback",
            Perm::Logs => "logs",
            Perm::Workspace => "workspace",
            Perm::McuDeploy => "mcu_deploy",
            Perm::ModelInfer => "model_infer",
            Perm::ShellExec => "shell_exec",
            Perm::Manage => "manage",
        }
    }

    /// Parse a wire name.
    pub fn parse(s: &str) -> Option<Perm> {
        match s {
            "read" => Some(Perm::Read),
            "operate" => Some(Perm::Operate),
            "stage" => Some(Perm::Stage),
            "promote" => Some(Perm::Promote),
            "rollback" => Some(Perm::Rollback),
            "logs" => Some(Perm::Logs),
            "workspace" => Some(Perm::Workspace),
            "mcu_deploy" => Some(Perm::McuDeploy),
            "model_infer" => Some(Perm::ModelInfer),
            "shell_exec" => Some(Perm::ShellExec),
            "manage" => Some(Perm::Manage),
            _ => None,
        }
    }

    /// Whether granting it to a non-owner needs an explicit opt-in.
    pub fn is_privileged(self) -> bool {
        matches!(self, Perm::Manage | Perm::ShellExec)
    }
}

impl fmt::Display for Perm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A set of permissions, as a bit set over [`Perm::ALL`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Perms {
    bits: u16,
}

impl Perms {
    /// The empty set.
    pub const NONE: Perms = Perms { bits: 0 };
    /// Every permission (all eleven bits).
    pub const ALL_PERMS: Perms = Perms { bits: 0x7ff };

    /// A set from a list.
    pub fn of(items: &[Perm]) -> Perms {
        let mut p = Perms::NONE;
        for item in items {
            p.insert(*item);
        }
        p
    }

    /// From wire names; `None` if any name is unknown.
    pub fn from_names(names: &[&str]) -> Option<Perms> {
        let mut p = Perms::NONE;
        for n in names {
            p.insert(Perm::parse(n)?);
        }
        Some(p)
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.bits == 0
    }

    /// Whether `perm` is in the set.
    pub fn has(&self, perm: Perm) -> bool {
        self.bits & perm_bit(perm) != 0
    }

    /// Add `perm`.
    pub fn insert(&mut self, perm: Perm) {
        self.bits |= perm_bit(perm);
    }

    /// Whether every permission in `other` is present here.
    pub fn covers(&self, other: Perms) -> bool {
        self.bits & other.bits == other.bits
    }

    /// The permissions present, in declaration order.
    pub fn iter(&self) -> impl Iterator<Item = Perm> + '_ {
        Perm::ALL.into_iter().filter(move |p| self.has(*p))
    }

    /// Wire names of the permissions present.
    pub fn names(&self) -> Vec<&'static str> {
        self.iter().map(Perm::name).collect()
    }
}

fn perm_bit(p: Perm) -> u16 {
    1u16 << (p as u8)
}

/// Who a session belongs to. A role fixes the ceiling of permissions; a
/// session may hold fewer, never more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// A principal that paired with the device's pairing code and claimed
    /// owner. Whoever holds the code can pair owner, including a second owner
    /// (pinned by the integration tests); single-owner enforcement and
    /// delegation are hardware-phase design, not yet code.
    Owner,
    /// A browser page: reads and operates, never installs.
    Client,
    /// A programmer/operator: stages, flashes, spends models — the
    /// board-changing parts behind owner approval.
    Agent,
}

impl Role {
    /// Wire name.
    pub fn name(self) -> &'static str {
        match self {
            Role::Owner => "owner",
            Role::Client => "client",
            Role::Agent => "agent",
        }
    }

    /// Parse a wire name.
    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "owner" => Some(Role::Owner),
            "client" => Some(Role::Client),
            "agent" => Some(Role::Agent),
            _ => None,
        }
    }

    /// The most a session with this role may hold.
    pub fn ceiling(&self) -> Perms {
        match self {
            Role::Owner => Perms::ALL_PERMS,
            Role::Client => Perms::of(&[Perm::Read, Perm::Operate, Perm::Logs]),
            Role::Agent => Perms::of(&[
                Perm::Read,
                Perm::Stage,
                Perm::Promote,
                Perm::Rollback,
                Perm::Logs,
                Perm::Workspace,
                Perm::McuDeploy,
                Perm::ModelInfer,
                Perm::ShellExec,
            ]),
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sets_cover_and_iterate() {
        let a = Perms::of(&[Perm::Read, Perm::Operate]);
        assert!(a.covers(Perms::of(&[Perm::Operate])));
        assert!(!a.covers(Perms::of(&[Perm::Operate, Perm::Stage])));
        assert!(a.covers(Perms::NONE));
        assert_eq!(a.names(), vec!["read", "operate"]);
        assert_eq!(Perms::from_names(&["read", "bogus"]), None);
        assert_eq!(
            Perms::from_names(&["mcu_deploy"]),
            Some(Perms::of(&[Perm::McuDeploy]))
        );
    }

    #[test]
    fn role_ceilings() {
        assert!(Role::Owner.ceiling().covers(Perms::ALL_PERMS));
        assert!(!Role::Client.ceiling().has(Perm::Stage));
        assert!(Role::Agent.ceiling().has(Perm::McuDeploy));
        assert!(!Role::Agent.ceiling().has(Perm::Manage));
        assert!(!Role::Agent.ceiling().has(Perm::Operate));
        assert_eq!(Role::parse("root"), None);
        assert_eq!(Perms::ALL_PERMS.names().len(), Perm::ALL.len());
        assert_eq!(Perms::ALL_PERMS.names().last(), Some(&"manage"));
    }
}
