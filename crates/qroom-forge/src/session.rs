//! Sessions: who is in the room. Pairing is by a short code that lives on
//! the device (console, sticker, or `pairing.code` in the state directory);
//! every successful pairing consumes the code and rotates it; a run of wrong
//! codes locks pairing for ten seconds. Tokens are random, shown once, and
//! stored only as SHA-256.

use qroom_core::codec::{b64_encode, random_bytes, sha256, B64};
use qroom_core::json::Json;
use qroom_core::perm::{Perm, Perms, Role};

/// Wrong pairings before a lockout.
pub const MAX_FAILURES: u32 = 5;
/// How long a lockout lasts.
pub const LOCK_MS: u64 = 10_000;
/// Most sessions held at once.
pub const MAX_SESSIONS: usize = 32;

/// One paired principal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// Stable id within this room.
    pub id: u64,
    /// Label chosen at pairing.
    pub name: String,
    /// Role.
    pub role: Role,
    /// What it may do (never more than the role's ceiling).
    pub perms: Perms,
    /// SHA-256 of the bearer token; the token itself is not kept.
    pub token_hash: [u8; 32],
    /// When it paired (kernel ms).
    pub opened_ms: u64,
    /// Last call (kernel ms).
    pub last_seen_ms: u64,
}

impl Session {
    /// Public view (no token material).
    pub fn to_json(&self) -> Json {
        Json::obj(vec![
            ("id", Json::i(self.id as i64)),
            ("name", Json::s(self.name.clone())),
            ("role", Json::s(self.role.name())),
            (
                "perms",
                Json::arr(self.perms.names().into_iter().map(Json::s).collect()),
            ),
            ("opened_ms", Json::i(self.opened_ms as i64)),
            ("last_seen_ms", Json::i(self.last_seen_ms as i64)),
        ])
    }
}

/// Why a pairing was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairError {
    /// Too many wrong codes; try after `until_ms`.
    Locked {
        /// Kernel ms when pairing unlocks.
        until_ms: u64,
    },
    /// The code did not match.
    BadCode,
    /// Permissions beyond what the role allows.
    PermsTooWide(Vec<&'static str>),
    /// The name is not 1..=32 printable characters.
    BadName,
    /// The session table is full.
    TooMany,
}

impl PairError {
    /// Wire code.
    pub fn code(&self) -> &'static str {
        match self {
            PairError::Locked { .. } => "locked",
            PairError::BadCode => "bad_code",
            PairError::PermsTooWide(_) => "perms_too_wide",
            PairError::BadName => "bad_name",
            PairError::TooMany => "too_many",
        }
    }

    /// The public shape: a code, and when to retry.
    pub fn to_json(&self) -> Json {
        let mut v = Json::obj(vec![("code", Json::s(self.code()))]);
        if let PairError::Locked { until_ms } = self {
            v.set_in_place("lock_until_ms", Json::i(*until_ms as i64));
        }
        if let PairError::PermsTooWide(perms) = self {
            v.set_in_place(
                "perms",
                Json::arr(perms.iter().map(|p| Json::s(*p)).collect()),
            );
        }
        v
    }
}

impl std::fmt::Display for PairError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PairError::Locked { until_ms } => write!(f, "pairing locked until {until_ms} ms"),
            PairError::BadCode => write!(f, "wrong pairing code"),
            PairError::PermsTooWide(p) => {
                write!(f, "requested permissions beyond the role: {}", p.join(", "))
            }
            PairError::BadName => write!(f, "name must be 1..=32 printable characters"),
            PairError::TooMany => write!(f, "too many sessions"),
        }
    }
}

/// A freshly paired session and its token, shown exactly once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pairing {
    /// The session.
    pub session: Session,
    /// The bearer token.
    pub token: String,
}

/// Compare two digests without leaking where they differ.
fn same(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// The session table and the pairing state, all of it derivable from the log.
#[derive(Debug, Default, Clone)]
pub struct Sessions {
    /// Paired sessions.
    pub sessions: Vec<Session>,
    /// SHA-256 of the current pairing code.
    pub pairing_hash: Option<[u8; 32]>,
    /// Wrong codes since the last success or lockout.
    pub failures: u32,
    /// Kernel ms before which pairing is refused.
    pub lock_until_ms: u64,
}

impl Sessions {
    /// An empty table with no code set.
    pub fn new() -> Sessions {
        Sessions::default()
    }

    /// Install a pairing code (plaintext, never stored).
    pub fn set_pairing_code(&mut self, code: &str) {
        self.pairing_hash = Some(sha256(code.as_bytes()));
    }

    /// A fresh six-digit code from the operating system's randomness.
    pub fn generate_code() -> String {
        let b = random_bytes(4).unwrap_or_else(|_| sha256(&[42]).to_vec());
        format!(
            "{:06}",
            u32::from_be_bytes([b[0], b[1], b[2], b[3]]) % 1_000_000
        )
    }

    /// Pair. `want` narrows the role's permissions; it can never widen them.
    pub fn pair(
        &mut self,
        code: &str,
        role: Role,
        name: &str,
        want: Option<Vec<&str>>,
        now_ms: u64,
        next_id: u64,
    ) -> Result<Pairing, PairError> {
        if now_ms < self.lock_until_ms {
            return Err(PairError::Locked {
                until_ms: self.lock_until_ms,
            });
        }
        let name_ok = !name.is_empty()
            && name.len() <= 32
            && name.chars().all(|c| c.is_ascii_graphic() || c == ' ');
        if !name_ok {
            return Err(PairError::BadName);
        }
        let perms = match want {
            None => role.ceiling(),
            Some(names) => {
                let p = Perms::from_names(&names)
                    .ok_or_else(|| PairError::PermsTooWide(vec!["unknown"]))?;
                let extra: Vec<&'static str> = p
                    .iter()
                    .filter(|perm| !role.ceiling().has(*perm))
                    .map(|perm| perm.name())
                    .collect();
                if !extra.is_empty() {
                    return Err(PairError::PermsTooWide(extra));
                }
                p
            }
        };
        let presented = sha256(code.as_bytes());
        let matches = self
            .pairing_hash
            .map(|h| same(&h, &presented))
            .unwrap_or(false);
        if !matches {
            self.failures += 1;
            if self.failures >= MAX_FAILURES {
                self.lock_until_ms = now_ms + LOCK_MS;
                self.failures = 0;
            }
            return Err(PairError::BadCode);
        }
        if self.sessions.len() >= MAX_SESSIONS {
            return Err(PairError::TooMany);
        }
        let token = b64_encode(
            &random_bytes(32).map_err(|_| PairError::TooMany)?,
            B64::Url,
            false,
        );
        self.failures = 0;
        self.lock_until_ms = 0;
        let session = Session {
            id: next_id,
            name: name.to_string(),
            role,
            perms,
            token_hash: sha256(token.as_bytes()),
            opened_ms: now_ms,
            last_seen_ms: now_ms,
        };
        self.sessions.push(session.clone());
        Ok(Pairing { session, token })
    }

    /// The session a bearer token belongs to, if any.
    pub fn resolve(&self, token: &str) -> Option<u64> {
        if token.len() < 20 {
            return None;
        }
        let h = sha256(token.as_bytes());
        self.sessions
            .iter()
            .find(|s| same(&s.token_hash, &h))
            .map(|s| s.id)
    }

    /// A session by id.
    pub fn get(&self, id: u64) -> Option<&Session> {
        self.sessions.iter().find(|s| s.id == id)
    }

    /// A session by id, mutably.
    pub fn get_mut(&mut self, id: u64) -> Option<&mut Session> {
        self.sessions.iter_mut().find(|s| s.id == id)
    }

    /// Remove a session, returning it.
    pub fn close(&mut self, id: u64) -> Option<Session> {
        let i = self.sessions.iter().position(|s| s.id == id)?;
        Some(self.sessions.remove(i))
    }

    /// Whether an owner has paired at some point.
    pub fn owner_exists(&self) -> bool {
        self.sessions.iter().any(|s| s.role == Role::Owner)
    }

    /// Number of live sessions.
    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    /// Whether nobody is paired.
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    /// Whether `id` holds `perm`.
    pub fn allowed(&self, id: u64, perm: Perm) -> bool {
        self.get(id).map(|s| s.perms.has(perm)).unwrap_or(false)
    }

    /// A pairing that the table would refuse for reasons other than the code.
    pub fn check_role(&self, role: Role, want: Option<Vec<&str>>) -> Result<(), PairError> {
        if let Some(names) = want {
            let p = Perms::from_names(&names)
                .ok_or_else(|| PairError::PermsTooWide(vec!["unknown"]))?;
            let extra: Vec<&'static str> = p
                .iter()
                .filter(|perm| !role.ceiling().has(*perm))
                .map(|perm| perm.name())
                .collect();
            if !extra.is_empty() {
                return Err(PairError::PermsTooWide(extra));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> Sessions {
        let mut s = Sessions::new();
        s.set_pairing_code("123456");
        s
    }

    #[test]
    fn pairing_needs_the_code_and_respects_the_ceiling() {
        let mut s = table();
        let p = s
            .pair("000000", Role::Client, "page", None, 0, 1)
            .unwrap_err();
        assert_eq!(p, PairError::BadCode);
        let ok = s.pair("123456", Role::Client, "page", None, 0, 1).unwrap();
        assert_eq!(ok.token.len(), 43);
        assert_eq!(ok.session.perms, Role::Client.ceiling());
        assert_eq!(s.resolve(&ok.token), Some(1));
        assert_eq!(s.resolve("short"), None);
        assert_eq!(s.resolve(&format!("{}x", &ok.token[..42])), None);
        let e = s
            .pair(
                "123456",
                Role::Agent,
                "bot",
                Some(vec!["mcu_deploy", "manage"]),
                0,
                2,
            )
            .unwrap_err();
        assert_eq!(e, PairError::PermsTooWide(vec!["manage"]));
        assert!(s.check_role(Role::Agent, Some(vec!["nope"])).is_err());
        let narrow = s
            .pair("123456", Role::Agent, "bot", Some(vec!["read"]), 0, 2)
            .unwrap();
        assert_eq!(narrow.session.perms, Perms::of(&[Perm::Read]));
        assert_eq!(s.check_role(Role::Agent, Some(vec!["read"])), Ok(()));
        assert_eq!(
            s.pair("123456", Role::Client, "x", Some(vec!["bogus"]), 0, 3)
                .unwrap_err(),
            PairError::PermsTooWide(vec!["unknown"])
        );
        assert!(same(&[1; 32], &[1; 32]));
        let mut other = [1u8; 32];
        other[1] = 2;
        assert!(!same(&[1; 32], &other));
        assert!(Sessions::generate_code().len() == 6 && Sessions::default().is_empty());
    }

    #[test]
    fn wrong_codes_lock_pairing_for_ten_seconds() {
        let mut s = table();
        for _ in 0..5 {
            assert_eq!(
                s.pair("999999", Role::Client, "x", None, 0, 1).unwrap_err(),
                PairError::BadCode
            );
        }
        assert_eq!(
            s.pair("123456", Role::Owner, "x", None, 100, 1)
                .unwrap_err(),
            PairError::Locked { until_ms: LOCK_MS }
        );
        assert_eq!(
            s.pair("999999", Role::Client, "x", None, 100, 1)
                .unwrap_err(),
            PairError::Locked { until_ms: LOCK_MS }
        );
        // After the lock expires, the right code works again and resets the count.
        assert_eq!(
            s.pair("123456", Role::Owner, "x", None, LOCK_MS, 1)
                .unwrap()
                .session
                .role,
            Role::Owner
        );
        assert_eq!(s.failures, 0);
        assert_eq!(s.lock_until_ms, 0);
        assert!(s.owner_exists());
    }

    #[test]
    fn names_and_counts_are_checked() {
        let mut s = table();
        assert_eq!(
            s.pair("123456", Role::Client, "", None, 0, 1).unwrap_err(),
            PairError::BadName
        );
        assert_eq!(
            s.pair("123456", Role::Client, &"n".repeat(33), None, 0, 1)
                .unwrap_err(),
            PairError::BadName
        );
        assert_eq!(
            s.pair("123456", Role::Client, "n\u{7}", None, 0, 1)
                .unwrap_err(),
            PairError::BadName
        );
        for i in 0..MAX_SESSIONS {
            s.pair("123456", Role::Client, "x", None, 0, i as u64 + 1)
                .unwrap();
        }
        assert_eq!(
            s.pair("123456", Role::Client, "x", None, 0, 99)
                .unwrap_err(),
            PairError::TooMany
        );
        assert_eq!(s.len(), MAX_SESSIONS);
        assert!(s.close(3).is_some() && s.close(3).is_none());
        assert!(s.allowed(4, Perm::Operate) && !s.allowed(4, Perm::Stage));
        assert_eq!(s.get(99), None);
        let j = s.get(1).unwrap().to_json().to_string();
        assert!(j.contains("\"role\":\"client\"") && !j.contains("token"));
    }
}
