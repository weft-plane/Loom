//! Access control, so one Loom can be shared on a network.
//!
//! By default Loom listens on loopback and has no authentication: only the machine's own user can reach
//! it. Set `LOOM_API_TOKEN` and the control API, live events and metrics need a token. Loom also refuses
//! to listen beyond loopback without one, unless told it is fine with `LOOM_ALLOW_INSECURE=1`.
//!
//! Tokens are shared secrets, not user accounts: anyone holding one can do everything the UI can.
//! Give each person their own (`alice:secret,bob:secret`) so one can be revoked without touching the
//! others, and so logs say who did what.

use std::{net::SocketAddr, sync::Arc};

use axum::{
    extract::{Request, State as AxState},
    http::{header, HeaderMap, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};

use crate::gateway::State;

/// Header for a Loom token on proxied requests (the `Authorization` header there belongs to the model
/// provider, so it is never read as a Loom token). Removed before the request is forwarded.
pub const TOKEN_HEADER: &str = "x-loom-token";

/// Shorter tokens are rejected: they are guessable.
pub const MIN_TOKEN_LEN: usize = 8;

#[derive(Clone, Default)]
pub struct Auth {
    tokens: Vec<(String, String)>,
    protect_proxy: bool,
}

impl std::fmt::Debug for Auth {
    // Never print secrets, even in debug output.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.tokens.iter().map(|(n, _)| n.as_str()).collect();
        f.debug_struct("Auth").field("users", &names).field("protect_proxy", &self.protect_proxy).finish()
    }
}

/// Equal contents, in time that does not depend on where they first differ.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = (a.len() ^ b.len()) as u8;
    for i in 0..a.len().max(b.len()) {
        diff |= a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0);
    }
    diff == 0
}

impl Auth {
    /// `"secret"` or `"alice:secret,bob:secret"`. Names are for logs; a bare secret is called "user".
    pub fn parse(spec: &str, protect_proxy: bool) -> Result<Self, String> {
        let mut tokens: Vec<(String, String)> = Vec::new();
        for entry in spec.split(',').map(str::trim).filter(|e| !e.is_empty()) {
            let (name, secret) = entry.split_once(':').map(|(n, s)| (n.trim(), s.trim())).unwrap_or(("user", entry));
            if name.is_empty() {
                return Err(format!("a token entry has an empty name: {:?}", name));
            }
            if secret.chars().count() < MIN_TOKEN_LEN {
                return Err(format!("the token for {name:?} is shorter than {MIN_TOKEN_LEN} characters"));
            }
            if tokens.iter().any(|(_, s)| ct_eq(s.as_bytes(), secret.as_bytes())) {
                return Err(format!("the token for {name:?} is the same as another one"));
            }
            tokens.push((name.to_string(), secret.to_string()));
        }
        if tokens.is_empty() {
            return Err("LOOM_API_TOKEN has no tokens in it".into());
        }
        Ok(Self { tokens, protect_proxy })
    }

    /// From `LOOM_API_TOKEN` (and `LOOM_PROTECT_PROXY=1`); no variable means no authentication.
    pub fn from_env() -> Result<Self, String> {
        let protect = std::env::var("LOOM_PROTECT_PROXY").is_ok_and(|v| matches!(v.as_str(), "1" | "true" | "yes"));
        match std::env::var("LOOM_API_TOKEN").ok().filter(|v| !v.trim().is_empty()) {
            Some(spec) => Self::parse(&spec, protect),
            None if protect => Err("LOOM_PROTECT_PROXY is set but there is no LOOM_API_TOKEN to check against".into()),
            None => Ok(Self::default()),
        }
    }

    pub fn enabled(&self) -> bool {
        !self.tokens.is_empty()
    }

    /// Whose token this is, if it is one. Every token is compared, so timing does not reveal which
    /// one came close.
    pub fn who(&self, presented: &str) -> Option<&str> {
        let mut found = None;
        for (name, secret) in &self.tokens {
            if ct_eq(secret.as_bytes(), presented.as_bytes()) {
                found = Some(name.as_str());
            }
        }
        found
    }

    /// The web UI's own files are public (they hold no data); the API, events and metrics are not, and
    /// neither is the model proxy when `LOOM_PROTECT_PROXY` is on.
    pub fn needs_token(&self, path: &str) -> bool {
        self.enabled()
            && (path.starts_with("/api/")
                || path.starts_with("/ws/")
                || path == "/metrics"
                || (self.protect_proxy && path.starts_with("/v1/")))
    }
}

/// Refuse to listen beyond loopback without a token, unless the operator said that is fine.
pub fn check_bind(addr: SocketAddr, auth: &Auth, allow_insecure: bool) -> Result<(), String> {
    if addr.ip().is_loopback() || auth.enabled() || allow_insecure {
        return Ok(());
    }
    Err(format!(
        "refusing to listen on {addr}: it is reachable from the network and has no authentication. \
         Set LOOM_API_TOKEN (for example `alice:a-long-random-secret`), listen on 127.0.0.1, \
         or set LOOM_ALLOW_INSECURE=1 if the network is trusted"
    ))
}

fn bearer(h: &HeaderMap) -> Option<&str> {
    let v = h.get(header::AUTHORIZATION)?.to_str().ok()?;
    v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")).map(str::trim)
}

fn query_token(q: Option<&str>) -> Option<String> {
    q?.split('&').find_map(|kv| kv.strip_prefix("token=")).map(urlencoding_decode)
}

/// `%XX` and `+` decoding for the one place a token may arrive in a URL (browsers cannot set headers
/// on a WebSocket).
fn urlencoding_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
                match hex {
                    Some(v) => {
                        out.push(v);
                        i += 3;
                    }
                    None => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub async fn middleware(AxState(st): AxState<Arc<State>>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if !st.auth.needs_token(path) {
        return next.run(req).await;
    }
    let h = req.headers();
    let presented = if path.starts_with("/v1/") {
        // Authorization here is the provider's key, not ours.
        h.get(TOKEN_HEADER).and_then(|v| v.to_str().ok()).map(str::to_string)
    } else {
        h.get(TOKEN_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
            .or_else(|| bearer(h).map(str::to_string))
            .or_else(|| if path.starts_with("/ws/") { query_token(req.uri().query()) } else { None })
    };
    match presented.as_deref().and_then(|t| st.auth.who(t)) {
        Some(user) => {
            tracing::debug!(user, path, "authorized");
            next.run(req).await
        }
        None => (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer realm=\"loom\"")],
            "loom: a valid token is required (Authorization: Bearer <token>, or x-loom-token)",
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_comparison_is_correct() {
        assert!(ct_eq(b"abcdef", b"abcdef"));
        assert!(!ct_eq(b"abcdef", b"abcdeg"));
        assert!(!ct_eq(b"abcdef", b"abcde"), "a prefix is not a match");
        assert!(!ct_eq(b"", b"x"));
        assert!(ct_eq(b"", b""));
    }

    #[test]
    fn tokens_parse_with_and_without_names() {
        let a = Auth::parse("alice:alice-secret-1, bob:bob-secret-222", false).unwrap();
        assert_eq!(a.who("alice-secret-1"), Some("alice"));
        assert_eq!(a.who("bob-secret-222"), Some("bob"));
        assert_eq!(a.who("alice-secret-"), None);
        assert_eq!(a.who(""), None);
        assert_eq!(Auth::parse("just-a-secret", false).unwrap().who("just-a-secret"), Some("user"));
    }

    #[test]
    fn weak_duplicate_and_empty_specs_are_rejected() {
        for bad in ["short", "alice:abc", "a:same-secret-1,b:same-secret-1", "", " , ", ":long-enough-secret"] {
            assert!(Auth::parse(bad, false).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn secrets_never_appear_in_debug_output() {
        let a = Auth::parse("alice:alice-secret-1", true).unwrap();
        let shown = format!("{a:?}");
        assert!(shown.contains("alice") && !shown.contains("alice-secret-1"), "{shown}");
    }

    #[test]
    fn only_the_data_routes_need_a_token() {
        let a = Auth::parse("tok-123456789", false).unwrap();
        for p in ["/api/sessions", "/api/nodes/x", "/ws/sessions/s", "/metrics"] {
            assert!(a.needs_token(p), "{p}");
        }
        for p in ["/", "/assets/app.js", "/index.html", "/v1/messages", "/apix"] {
            assert!(!a.needs_token(p), "{p}");
        }
        assert!(Auth::parse("tok-123456789", true).unwrap().needs_token("/v1/messages"));
        assert!(!Auth::default().needs_token("/api/sessions"), "no tokens configured, nothing is protected");
    }

    #[test]
    fn listening_beyond_loopback_needs_a_token_or_an_explicit_ok() {
        let (lo, lan, any6): (SocketAddr, SocketAddr, SocketAddr) =
            ("127.0.0.1:7070".parse().unwrap(), "0.0.0.0:7070".parse().unwrap(), "[::]:7070".parse().unwrap());
        let none = Auth::default();
        let some = Auth::parse("tok-123456789", false).unwrap();
        assert!(check_bind(lo, &none, false).is_ok());
        assert!(check_bind("[::1]:7070".parse().unwrap(), &none, false).is_ok());
        assert!(check_bind(lan, &none, false).is_err());
        assert!(check_bind(any6, &none, false).is_err());
        assert!(check_bind("192.168.1.5:7070".parse().unwrap(), &none, false).is_err());
        assert!(check_bind(lan, &some, false).is_ok());
        assert!(check_bind(lan, &none, true).is_ok());
        let msg = check_bind(lan, &none, false).unwrap_err();
        assert!(msg.contains("LOOM_API_TOKEN") && msg.contains("LOOM_ALLOW_INSECURE"), "{msg}");
    }

    #[test]
    fn tokens_in_urls_are_decoded() {
        assert_eq!(query_token(Some("token=abc%2Bdef&x=1")).as_deref(), Some("abc+def"));
        assert_eq!(query_token(Some("x=1&token=a%20b")).as_deref(), Some("a b"));
        assert_eq!(query_token(Some("x=1")), None);
        assert_eq!(query_token(None), None);
        assert_eq!(urlencoding_decode("100%"), "100%", "a stray percent sign is left alone");
        assert_eq!(urlencoding_decode("%zz"), "%zz");
    }
}
