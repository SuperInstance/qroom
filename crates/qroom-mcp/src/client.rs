//! How an MCP server reaches a kernel: any client that can call actions.

use std::time::Duration;

use qroom_core::json::Json;

/// A kernel seen from outside: actions in, receipts out.
pub trait KernelClient: Send + Sync {
    /// Call an action. `Err` is a transport failure (the daemon is gone),
    /// never a refusal — a refusal is a receipt with `ok: false`.
    fn call(&self, action: &str, args: Json) -> Result<Json, String>;

    /// The health body.
    fn health(&self) -> Result<Json, String>;
}

/// A kernel over the daemon's HTTP API (`qroomd mcp --room http://... --token ...`).
#[derive(Debug, Clone)]
pub struct HttpKernel {
    host: String,
    port: u16,
    path: String,
    token: String,
    timeout: Duration,
}

impl HttpKernel {
    /// A client for `endpoint` (`http://host:port`) with a bearer token.
    pub fn new(endpoint: &str, token: &str) -> Result<HttpKernel, String> {
        let rest = endpoint
            .strip_prefix("http://")
            .ok_or_else(|| format!("room address must start with http://, got {endpoint:?}"))?;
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
        if host.is_empty() || token.is_empty() {
            return Err("a room needs a host and a token".into());
        }
        Ok(HttpKernel {
            host,
            port,
            path,
            token: token.to_string(),
            timeout: Duration::from_secs(15),
        })
    }

    /// Where it points.
    pub fn endpoint(&self) -> String {
        format!("http://{}:{}{}", self.host, self.port, self.path)
    }

    fn exchange(&self, method: &str, path: &str, body: &[u8]) -> Result<Json, String> {
        let auth = format!("Bearer {}", self.token);
        let (status, _, out) = qroom_net::http::exchange(
            &self.host,
            self.port,
            method,
            &format!("{}{}", self.path, path),
            &[("Authorization", &auth)],
            body,
            self.timeout,
        )
        .map_err(|e| format!("cannot reach the room at {}: {e}", self.endpoint()))?;
        Json::parse(&String::from_utf8_lossy(&out))
            .map_err(|e| format!("the room answered something that is not JSON ({status}): {e}"))
    }
}

impl KernelClient for HttpKernel {
    fn call(&self, action: &str, args: Json) -> Result<Json, String> {
        let body = Json::obj(vec![("action", Json::s(action)), ("args", args)]).to_string();
        self.exchange("POST", "/rpc", body.as_bytes())
    }

    fn health(&self) -> Result<Json, String> {
        let auth = format!("Bearer {}", self.token);
        let (status, _, out) = qroom_net::http::exchange(
            &self.host,
            self.port,
            "GET",
            &format!("{}/health", self.path),
            &[("Authorization", &auth)],
            &[],
            self.timeout,
        )
        .map_err(|e| format!("cannot reach the room at {}: {e}", self.endpoint()))?;
        let j = Json::parse(&String::from_utf8_lossy(&out))
            .map_err(|e| format!("health is not JSON: {e}"))?;
        if status != 200 {
            return Err(format!("the room is not well: {status} {j}"));
        }
        Ok(j)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_parse() {
        let k = HttpKernel::new("http://192.168.1.50:8787", "t0k").unwrap();
        assert_eq!(
            (
                k.endpoint().as_str(),
                k.host.as_str(),
                k.port,
                k.path.as_str()
            ),
            ("http://192.168.1.50:8787", "192.168.1.50", 8787, "")
        );
        let k = HttpKernel::new("http://qroom.local/sub/", "t").unwrap();
        assert_eq!(
            (k.host.as_str(), k.port, k.path.as_str()),
            ("qroom.local", 80, "/sub")
        );
        assert!(HttpKernel::new("https://x", "t").is_err());
        assert!(HttpKernel::new("http://x:bad", "t").is_err());
        assert!(
            HttpKernel::new("http://x", "").is_err(),
            "no token, no client"
        );
        assert!(HttpKernel::new("http://127.0.0.1:1", "t")
            .unwrap()
            .call("board.profile", Json::Null)
            .unwrap_err()
            .contains("cannot reach"));
    }
}
