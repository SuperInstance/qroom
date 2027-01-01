//! A language model over plain HTTP: an OpenAI-compatible
//! `/v1/chat/completions` (llama.cpp's server, vLLM, or anything that speaks
//! the shape) on the board or the LAN. No TLS and no streaming: a bench
//! model is a local process, and a stream is a frame format the forge does
//! not need — it wants one whole answer it can parse.

use std::time::Duration;

use qroom_core::json::Json;
use qroom_forge::forge::{Model, ModelError};

use crate::http::exchange;

/// An OpenAI-compatible HTTP model.
#[derive(Debug, Clone)]
pub struct HttpModel {
    name: String,
    host: String,
    port: u16,
    path: String,
    bearer: Option<String>,
    timeout: Duration,
    max_tokens: u32,
    temperature: f32,
}

impl HttpModel {
    /// A model at `endpoint` (`http://host:port/v1/chat/completions`), with
    /// the model name the server expects and an optional bearer token.
    pub fn new(name: &str, endpoint: &str, bearer: Option<&str>) -> Result<HttpModel, String> {
        let rest = endpoint.strip_prefix("http://").ok_or_else(|| {
            if endpoint.starts_with("https://") {
                format!("qroom speaks plain HTTP on the bench ({endpoint}); terminate TLS in front of it")
            } else {
                format!("model endpoint must start with http://, got {endpoint:?}")
            }
        })?;
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], rest[i..].to_string()),
            None => (rest, "/v1/chat/completions".to_string()),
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
            return Err("model endpoint has no host".into());
        }
        Ok(HttpModel {
            name: name.to_string(),
            host,
            port,
            path,
            bearer: bearer.filter(|b| !b.is_empty()).map(str::to_string),
            timeout: Duration::from_secs(120),
            max_tokens: 2048,
            temperature: 0.2,
        })
    }

    /// How long one call may take.
    pub fn with_timeout(mut self, timeout: Duration) -> HttpModel {
        self.timeout = timeout;
        self
    }

    /// The request body for one call.
    fn body(&self, system: &str, user: &str) -> Json {
        Json::obj(vec![
            ("model", Json::s(self.name.clone())),
            (
                "messages",
                Json::arr(vec![
                    Json::obj(vec![
                        ("role", Json::s("system")),
                        ("content", Json::s(system)),
                    ]),
                    Json::obj(vec![("role", Json::s("user")), ("content", Json::s(user))]),
                ]),
            ),
            ("temperature", Json::n(self.temperature as f64)),
            ("max_tokens", Json::i(self.max_tokens as i64)),
            ("stream", Json::Bool(false)),
        ])
    }
}

impl Model for HttpModel {
    fn complete(&self, system: &str, user: &str) -> Result<String, ModelError> {
        let headers: Vec<(&str, &str)> = self
            .bearer
            .as_deref()
            .map(|b| vec![("Authorization", b)])
            .unwrap_or_default();
        let body = self.body(system, user).to_string();
        let (status, _, out) = exchange(
            &self.host,
            self.port,
            "POST",
            &self.path,
            &headers,
            body.as_bytes(),
            self.timeout,
        )
        .map_err(|e| ModelError::Io(e.to_string()))?;
        let text = String::from_utf8_lossy(&out).into_owned();
        if status != 200 {
            return Err(ModelError::BadReply(format!(
                "http {status}: {}",
                text.chars().take(300).collect::<String>()
            )));
        }
        let v = Json::parse(&text).map_err(|e| ModelError::BadReply(format!("not JSON: {e}")))?;
        v.get("choices")
            .and_then(|c| c.at(0))
            .and_then(|c| {
                c.get("message")
                    .and_then(|m| m.str("content"))
                    .or_else(|| c.str("text"))
            })
            .map(str::to_string)
            .ok_or_else(|| {
                ModelError::BadReply("no choices[0].message.content in the reply".into())
            })
    }

    fn name(&self) -> &str {
        &self.name
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    fn canned(status: u16, body: &str) -> (String, u16, std::thread::JoinHandle<String>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let body = body.to_string();
        let t = std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut head = String::new();
            loop {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                head.push_str(&line);
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            let len = head
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().to_string())
                })
                .unwrap()
                .parse::<usize>()
                .unwrap();
            let mut body_buf = vec![0u8; len];
            r.read_exact(&mut body_buf).unwrap();
            let mut s = s;
            let resp = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            s.write_all(resp.as_bytes()).unwrap();
            format!("{head}{}", String::from_utf8_lossy(&body_buf))
        });
        ("127.0.0.1".to_string(), port, t)
    }

    #[test]
    fn endpoints_parse_and_plain_http_only() {
        let m = HttpModel::new(
            "qwen3-1.7b",
            "http://127.0.0.1:8080/v1/chat/completions",
            Some("sk-bench"),
        )
        .unwrap();
        assert_eq!(
            (
                m.host.as_str(),
                m.port,
                m.path.as_str(),
                m.bearer.as_deref()
            ),
            ("127.0.0.1", 8080, "/v1/chat/completions", Some("sk-bench"))
        );
        let m = HttpModel::new("m", "http://llama.local", None).unwrap();
        assert_eq!(
            (m.host.as_str(), m.port, m.path.as_str(), m.bearer.is_none()),
            ("llama.local", 80, "/v1/chat/completions", true)
        );
        assert!(HttpModel::new("m", "https://api.example.com/v1", None)
            .unwrap_err()
            .contains("plain HTTP"));
        assert!(HttpModel::new("m", "127.0.0.1:8080", None).is_err());
        assert!(HttpModel::new("m", "http://host:bad/", None).is_err());
        let b = m.body("be brief", "hi").to_string();
        assert!(
            b.contains("\"model\":\"m\"")
                && b.contains("\"role\":\"system\"")
                && b.contains("\"stream\":false")
        );
    }

    #[test]
    fn a_call_goes_out_and_the_answer_comes_back() {
        let (host, port, t) = canned(
            200,
            r#"{"choices":[{"message":{"role":"assistant","content":"{\"needs\":[\"rtos_sketch\"],\"sketch\":{}}"}}]}"#,
        );
        let m = HttpModel::new(
            "tiny",
            &format!("http://{host}:{port}/v1/chat/completions"),
            Some("tok"),
        )
        .unwrap()
        .with_timeout(Duration::from_secs(5));
        let out = m.complete("system prompt", "user prompt").unwrap();
        assert_eq!(out, "{\"needs\":[\"rtos_sketch\"],\"sketch\":{}}");
        assert_eq!(m.name(), "tiny");
        let seen = t.join().unwrap();
        assert!(
            seen.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"),
            "{seen}"
        );
        assert!(
            seen.contains("Authorization: tok\r\n"),
            "the bearer is sent"
        );
        assert!(
            seen.contains("\"content\":\"system prompt\"")
                && seen.contains("\"content\":\"user prompt\"")
        );
        assert!(seen.contains("\"model\":\"tiny\""));
        let (_h, port, t) = canned(500, "boom");
        let m = HttpModel::new(
            "tiny",
            &format!("http://{host}:{port}/v1/chat/completions"),
            None,
        )
        .unwrap();
        let e = m.complete("s", "u").unwrap_err();
        assert_eq!(e.to_string(), "model reply unusable: http 500: boom");
        t.join().unwrap();
        let m = HttpModel::new("tiny", "http://127.0.0.1:1/v1/chat/completions", None)
            .unwrap()
            .with_timeout(Duration::from_millis(500));
        assert!(m
            .complete("s", "u")
            .unwrap_err()
            .to_string()
            .starts_with("model call failed"));
        let (_h, port, t) = canned(200, "not json");
        let m = HttpModel::new(
            "tiny",
            &format!("http://{host}:{port}/v1/chat/completions"),
            None,
        )
        .unwrap();
        assert!(m
            .complete("s", "u")
            .unwrap_err()
            .to_string()
            .contains("not JSON"));
        t.join().unwrap();
        let (_h, port, t) = canned(200, r#"{"choices":[]}"#);
        let m = HttpModel::new(
            "tiny",
            &format!("http://{host}:{port}/v1/chat/completions"),
            None,
        )
        .unwrap();
        assert!(m
            .complete("s", "u")
            .unwrap_err()
            .to_string()
            .contains("choices"));
        t.join().unwrap();
    }
}
