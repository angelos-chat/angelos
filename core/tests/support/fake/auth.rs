//! Fake dashboard-auth routes and bearer/WS-ticket gate mirroring upstream
//! `hermes_cli/dashboard_auth/{routes,native_flow,cookies,middleware,ws_tickets}.py`
//! and `web_server_chat.py`.

use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use hermes_core::p2p::crypto::{base64url_decode_nopad, base64url_encode_nopad, sha256};

pub struct FakeAuthReply {
    pub status: &'static str,
    pub content_type: &'static str,
    pub body: String,
    pub extra_headers: Vec<(String, String)>,
}

pub enum AuthHttpOutcome {
    Authorized,
    Handled(FakeAuthReply),
}

struct PendingAuth {
    provider: String,
    code_challenge: String,
    redirect_uri: String,
    client_state: String,
}

struct IssuedCode {
    code_challenge: String,
    provider: String,
    username: String,
}

pub struct FakeAuth {
    pub providers: Vec<(String, String, bool)>,
    pub providers_status: Option<u16>,
    pub base_prefix: String,
    pub public_host_redirect: Option<String>,
    pub pkce_cookie_name: String,
    pub extra_set_cookies: Vec<String>,
    pub username: String,
    pub password: String,
    pub access_ttl_secs: i64,
    pub expires_at_override: Option<u64>,
    pub max_pending_per_ip: usize,
    pub password_login_status: Option<u16>,
    pub refresh_status: Option<u16>,
    pub rest_auth_status: Option<u16>,
    pub refresh_delay_ms: u64,
    pub refresh_calls: usize,
    pub ws_ticket_calls: usize,
    pub login_calls: usize,
    pub last_login_cookies: Vec<String>,
    pub active_access_tokens: HashSet<String>,
    pub active_refresh_tokens: HashMap<String, String>,
    pending: HashMap<String, PendingAuth>,
    issued_codes: HashMap<String, IssuedCode>,
    ws_tickets: HashSet<String>,
    seq: u64,
}

impl Default for FakeAuth {
    fn default() -> Self {
        Self {
            providers: vec![("basic".into(), "Username & Password".into(), true)],
            providers_status: None,
            base_prefix: String::new(),
            public_host_redirect: None,
            pkce_cookie_name: "hermes_session_pkce".into(),
            extra_set_cookies: Vec::new(),
            username: "admin".into(),
            password: "s3cr3t pass".into(),
            access_ttl_secs: 3600,
            expires_at_override: None,
            max_pending_per_ip: 8,
            password_login_status: None,
            refresh_status: None,
            rest_auth_status: None,
            refresh_delay_ms: 0,
            refresh_calls: 0,
            ws_ticket_calls: 0,
            login_calls: 0,
            last_login_cookies: Vec::new(),
            active_access_tokens: HashSet::new(),
            active_refresh_tokens: HashMap::new(),
            pending: HashMap::new(),
            issued_codes: HashMap::new(),
            ws_tickets: HashSet::new(),
            seq: 0,
        }
    }
}

fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn json_resp(status: &'static str, v: Value) -> FakeAuthReply {
    FakeAuthReply { status, content_type: "application/json", body: v.to_string(), extra_headers: Vec::new() }
}

fn status_line(code: u16) -> &'static str {
    match code {
        200 => "200 OK",
        302 => "302 Found",
        400 => "400 Bad Request",
        401 => "401 Unauthorized",
        403 => "403 Forbidden",
        404 => "404 Not Found",
        429 => "429 Too Many Requests",
        503 => "503 Service Unavailable",
        _ => "500 Internal Server Error",
    }
}

fn parse_cookies(header: &str) -> Vec<(String, String)> {
    header.split(';').filter_map(|p| p.trim().split_once('=').map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))).collect()
}

fn valid_loopback_redirect(raw: &str) -> bool {
    let Ok(u) = url::Url::parse(raw) else { return false };
    u.scheme() == "http" && matches!(u.host_str(), Some("127.0.0.1") | Some("[::1]"))
        && u.username().is_empty() && u.password().is_none() && u.fragment().is_none()
}

impl FakeAuth {
    fn next_id(&mut self, prefix: &str) -> String {
        self.seq += 1;
        format!("{prefix}-{:04}", self.seq)
    }

    pub fn expire_access_tokens(&mut self) {
        self.active_access_tokens.clear();
    }

    pub fn invalidate_all_sessions(&mut self) {
        self.active_access_tokens.clear();
        self.active_refresh_tokens.clear();
    }

    fn mint_bearer(&mut self, provider: &str, username: &str) -> Value {
        let at = self.next_id("at");
        let rt = self.next_id("rt");
        let exp = self.expires_at_override.unwrap_or_else(|| (unix_now() + self.access_ttl_secs).max(0) as u64);
        self.active_access_tokens.insert(at.clone());
        self.active_refresh_tokens.insert(rt.clone(), username.to_owned());
        json!({
            "access_token": at, "refresh_token": rt, "token_type": "Bearer",
            "expires_at": exp, "provider": provider, "user_id": username,
        })
    }

    fn check_bearer(&self, headers: &HashMap<String, String>) -> bool {
        let Some(auth) = headers.get("authorization") else { return false };
        let Some(token) = auth.strip_prefix("Bearer ").or_else(|| auth.strip_prefix("bearer ")) else { return false };
        self.active_access_tokens.contains(token.trim())
    }

    pub fn verify_ws_upgrade(&mut self, uri: &tokio_tungstenite::tungstenite::http::Uri, proto: Option<&str>) -> Result<(), ()> {
        let expected_path = format!("{}/api/ws", self.base_prefix.trim_end_matches('/'));
        if uri.path() != expected_path { return Err(()); }
        if uri.query().is_some_and(|q| q.contains("token=")) { return Err(()); }
        let ticket = proto.and_then(|h| {
            h.split(',').map(str::trim).find_map(|p| p.strip_prefix("hermes-gateway-ticket."))
        }).ok_or(())?;
        if self.ws_tickets.remove(ticket) { Ok(()) } else { Err(()) }
    }

    pub fn handle_http(
        &mut self, verb: &str, path: &str, query: &HashMap<String, String>,
        headers: &HashMap<String, String>, body: &Value,
    ) -> AuthHttpOutcome {
        match (verb, path) {
            ("GET", "/api/auth/providers") => {
                if let Some(code) = self.providers_status {
                    return AuthHttpOutcome::Handled(json_resp(status_line(code), json!({"detail": "LEAK_TEST_PROVIDERS_DETAIL"})));
                }
                let rows: Vec<Value> = self.providers.iter()
                    .map(|(n, d, pw)| json!({"name": n, "display_name": d, "supports_password": pw}))
                    .collect();
                AuthHttpOutcome::Handled(json_resp("200 OK", json!({"providers": rows})))
            }
            ("GET", "/auth/native/authorize") => {
                if let Some(ref public_url) = self.public_host_redirect {
                    let loc = format!("{}/auth/native/authorize?public_host_hop=1", public_url.trim_end_matches('/'));
                    return AuthHttpOutcome::Handled(FakeAuthReply {
                        status: "302 Found", content_type: "text/plain", body: String::new(),
                        extra_headers: vec![("Location".into(), loc)],
                    });
                }
                let method = query.get("code_challenge_method").map(String::as_str).unwrap_or("");
                let challenge = query.get("code_challenge").map(String::as_str).unwrap_or("");
                let redirect_uri = query.get("redirect_uri").map(String::as_str).unwrap_or("");
                let client_state = query.get("state").cloned().unwrap_or_default();
                let provider = query.get("provider").cloned().unwrap_or_default();
                if !method.eq_ignore_ascii_case("S256") || challenge.is_empty() || !valid_loopback_redirect(redirect_uri) {
                    return AuthHttpOutcome::Handled(json_resp("400 Bad Request", json!({"detail": "LEAK_TEST_AUTHZ_BAD"})));
                }
                if !self.providers.iter().any(|(n, _, pw)| n == &provider && *pw) {
                    return AuthHttpOutcome::Handled(json_resp("404 Not Found", json!({"detail": "Unknown provider"})));
                }
                if self.pending.len() >= self.max_pending_per_ip {
                    return AuthHttpOutcome::Handled(json_resp("503 Service Unavailable", json!({"detail": "too many pending native authorizations from this address"})));
                }
                let broker = self.next_id("brk");
                self.pending.insert(broker.clone(), PendingAuth {
                    provider: provider.clone(), code_challenge: challenge.to_owned(),
                    redirect_uri: redirect_uri.to_owned(), client_state,
                });
                let payload = base64url_encode_nopad(json!({"broker": broker, "provider": provider}).to_string().as_bytes());
                let mut extra = vec![
                    ("Location".into(), format!("{}/login", self.base_prefix)),
                    ("Set-Cookie".into(), format!("{}={payload}; Path=/; HttpOnly", self.pkce_cookie_name)),
                ];
                for c in &self.extra_set_cookies {
                    extra.push(("Set-Cookie".into(), format!("{c}; Path=/; HttpOnly")));
                }
                AuthHttpOutcome::Handled(FakeAuthReply { status: "302 Found", content_type: "text/plain", body: String::new(), extra_headers: extra })
            }
            ("POST", "/auth/password-login") => {
                self.login_calls += 1;
                let cookies = headers.get("cookie").map(|c| parse_cookies(c)).unwrap_or_default();
                self.last_login_cookies = cookies.iter().map(|(k, _)| k.clone()).collect();
                if let Some(code) = self.password_login_status {
                    return AuthHttpOutcome::Handled(json_resp(status_line(code), json!({"detail": "LEAK_TEST_LOGIN_DETAIL"})));
                }
                let provider = body["provider"].as_str().unwrap_or_default();
                if !self.providers.iter().any(|(n, _, pw)| n == provider && *pw) {
                    return AuthHttpOutcome::Handled(json_resp("404 Not Found", json!({"detail": "Unknown provider"})));
                }
                let pkce_val = cookies.iter().find(|(k, _)| k == &self.pkce_cookie_name).map(|(_, v)| v.as_str()).unwrap_or("");
                let pkce: Value = base64url_decode_nopad(pkce_val).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
                let broker = pkce["broker"].as_str().unwrap_or("");
                if broker.is_empty() || pkce["provider"].as_str() != Some(provider) || !self.pending.contains_key(broker) {
                    return AuthHttpOutcome::Handled(json_resp("400 Bad Request", json!({"detail": "LEAK_TEST_BROKER_EXPIRED"})));
                }
                let user = body["username"].as_str().unwrap_or_default();
                let pass = body["password"].as_str().unwrap_or_default();
                if user != self.username || pass != self.password {
                    // Upstream leaves pending unconsumed on 401 so 8 bad attempts hit the pending cap.
                    return AuthHttpOutcome::Handled(json_resp("401 Unauthorized", json!({"detail": "LEAK_TEST_INVALID_CREDENTIALS"})));
                }
                let pending = self.pending.remove(broker).unwrap();
                let code = self.next_id("code");
                self.issued_codes.insert(code.clone(), IssuedCode {
                    code_challenge: pending.code_challenge, provider: pending.provider, username: user.to_owned(),
                });
                let qs = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("code", &code).append_pair("state", &pending.client_state).finish();
                let sep = if pending.redirect_uri.contains('?') { "&" } else { "?" };
                let next = format!("{}{sep}{qs}", pending.redirect_uri);
                AuthHttpOutcome::Handled(json_resp("200 OK", json!({"ok": true, "next": next})))
            }
            ("POST", "/auth/native/token") => {
                let code = body["code"].as_str().unwrap_or_default();
                let verifier = body["code_verifier"].as_str().unwrap_or_default();
                let Some(issued) = self.issued_codes.remove(code) else {
                    return AuthHttpOutcome::Handled(json_resp("400 Bad Request", json!({"detail": "LEAK_TEST_INVALID_CODE"})));
                };
                let computed = base64url_encode_nopad(&sha256(verifier.as_bytes()));
                if computed != issued.code_challenge {
                    return AuthHttpOutcome::Handled(json_resp("400 Bad Request", json!({"detail": "PKCE mismatch"})));
                }
                let payload = self.mint_bearer(&issued.provider, &issued.username);
                AuthHttpOutcome::Handled(json_resp("200 OK", payload))
            }
            ("POST", "/auth/native/refresh") => {
                self.refresh_calls += 1;
                if let Some(code) = self.refresh_status {
                    let body = if code == 401 {
                        json!({"error": "session_expired", "detail": "LEAK_TEST_REFRESH_EXPIRED"})
                    } else {
                        json!({"detail": "LEAK_TEST_REFRESH_DETAIL"})
                    };
                    return AuthHttpOutcome::Handled(json_resp(status_line(code), body));
                }
                let rt = body["refresh_token"].as_str().unwrap_or_default();
                let provider = body["provider"].as_str().filter(|s| !s.is_empty()).unwrap_or("basic").to_owned();
                if let Some(username) = self.active_refresh_tokens.remove(rt) {
                    let payload = self.mint_bearer(&provider, &username);
                    AuthHttpOutcome::Handled(json_resp("200 OK", payload))
                } else {
                    AuthHttpOutcome::Handled(json_resp("401 Unauthorized", json!({
                        "error": "session_expired",
                        "detail": "Refresh token expired or invalid; start a new sign-in."
                    })))
                }
            }
            ("POST", "/api/auth/ws-ticket") => {
                self.ws_ticket_calls += 1;
                if !self.check_bearer(headers) {
                    return AuthHttpOutcome::Handled(json_resp("401 Unauthorized", json!({
                        "error": "session_expired", "detail": "Unauthorized", "reason": "invalid_or_expired_session"
                    })));
                }
                let ticket = self.next_id("wt");
                self.ws_tickets.insert(ticket.clone());
                AuthHttpOutcome::Handled(json_resp("200 OK", json!({"ticket": ticket, "ttl_seconds": 30})))
            }
            _ => {
                if let Some(code) = self.rest_auth_status {
                    return AuthHttpOutcome::Handled(json_resp(status_line(code), json!({"detail": "LEAK_TEST_REST_AUTH_DETAIL"})));
                }
                if self.check_bearer(headers) {
                    AuthHttpOutcome::Authorized
                } else {
                    AuthHttpOutcome::Handled(json_resp("401 Unauthorized", json!({
                        "error": "session_expired", "detail": "Unauthorized", "reason": "invalid_or_expired_session"
                    })))
                }
            }
        }
    }
}
