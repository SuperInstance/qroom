//! Talking to a daemon from the command line: the same HTTP API the page uses.

use std::time::Duration;

use qroom_core::json::Json;

use crate::args::Global;

/// A daemon elsewhere, with a bearer token.
#[derive(Debug, Clone)]
pub struct Remote {
    /// `http://host:port`.
    pub endpoint: String,
    /// The bearer token.
    pub token: String,
    host: String,
    port: u16,
    path: String,
}

impl Remote {
    /// From the global options.
    pub fn from(global: &Global) -> Result<Remote, String> {
        let endpoint = global.room.clone().ok_or("no --room")?;
        let token = global
            .token
            .clone()
            .filter(|t| !t.is_empty())
            .ok_or("no --token")?;
        let rest = endpoint
            .strip_prefix("http://")
            .ok_or_else(|| format!("--room must start with http://, got {endpoint:?}"))?;
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], rest[i..].trim_end_matches('/').to_string()),
            None => (rest, String::new()),
        };
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => (
                h.to_string(),
                p.parse::<u16>()
                    .map_err(|_| format!("bad port in {authority:?}"))?,
            ),
            None => (authority.to_string(), 80),
        };
        if host.is_empty() {
            return Err("--room has no host".into());
        }
        Ok(Remote {
            endpoint,
            token,
            host,
            port,
            path,
        })
    }

    /// `Authorization: Bearer ...`
    fn auth(&self) -> String {
        format!("Bearer {}", self.token)
    }

    /// One exchange; `Err` only when the daemon cannot be reached or answers nonsense.
    pub fn request(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
        timeout: Duration,
    ) -> Result<(u16, Json), String> {
        let auth = self.auth();
        let (status, _, out) = qroom_net::http::exchange(
            &self.host,
            self.port,
            method,
            &format!("{}{}", self.path, path),
            &[("Authorization", &auth)],
            body,
            timeout,
        )
        .map_err(|e| format!("cannot reach the room at {}: {e}", self.endpoint))?;
        let j = Json::parse(&String::from_utf8_lossy(&out)).unwrap_or(Json::obj(vec![
            ("code", Json::s("bad_response")),
            (
                "message",
                Json::s(
                    String::from_utf8_lossy(&out)
                        .chars()
                        .take(200)
                        .collect::<String>(),
                ),
            ),
        ]));
        Ok((status, j))
    }

    /// Call an action; returns the receipt. A refusal is a receipt with `ok: false`.
    pub fn call(&self, action: &str, args: Json) -> Result<Json, String> {
        let body = Json::obj(vec![("action", Json::s(action)), ("args", args)]).to_string();
        let (status, j) = self.request("POST", "/rpc", body.as_bytes(), Duration::from_secs(30))?;
        if status == 401 {
            return Err("that token opens no session (pair again)".into());
        }
        if j.get("ok").is_none() {
            return Err(format!("the room answered {status}: {j}"));
        }
        Ok(j)
    }

    /// `POST /forge`.
    pub fn forge(&self, task: &Json) -> Result<(u16, Json), String> {
        self.request(
            "POST",
            "/forge",
            task.to_string().as_bytes(),
            Duration::from_secs(1800),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(room: &str, token: &str) -> Global {
        Global {
            state: "/tmp/qroom-test".into(),
            room: Some(room.into()),
            token: Some(token.into()),
        }
    }

    #[test]
    fn remotes_parse_and_fail_clearly() {
        let r = Remote::from(&g("http://192.168.1.5:8787", "t")).unwrap();
        assert_eq!(
            (
                r.endpoint.as_str(),
                r.token.as_str(),
                r.host.as_str(),
                r.port,
                r.path.as_str()
            ),
            ("http://192.168.1.5:8787", "t", "192.168.1.5", 8787, "")
        );
        let r = Remote::from(&g("http://qroom.local/x/", "t")).unwrap();
        assert_eq!(
            (r.host.as_str(), r.port, r.path.as_str()),
            ("qroom.local", 80, "/x")
        );
        assert_eq!(
            Remote::from(&g("https://x", "t")).unwrap_err(),
            "--room must start with http://, got \"https://x\""
        );
        assert!(Remote::from(&g("http://x:bad", "t")).is_err());
        assert!(Remote::from(&g("http://", "t")).is_err());
        assert_eq!(Remote::from(&g("http://x", "")).unwrap_err(), "no --token");
        assert_eq!(
            Remote::from(&Global {
                state: "/tmp".into(),
                room: None,
                token: None
            })
            .unwrap_err(),
            "no --room"
        );
        let r = Remote::from(&g("http://127.0.0.1:1", "t")).unwrap();
        assert!(r
            .call("board.profile", Json::Null)
            .unwrap_err()
            .contains("cannot reach"));
        assert!(r.forge(&Json::Null).is_err());
    }
}
