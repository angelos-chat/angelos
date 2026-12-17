//! In-app RFC 8252 PKCE password sign-in, bearer token refresh, and WS-ticket minting.
//!
//! Mirrors upstream `hermes_cli/dashboard_auth/{routes,native_flow,cookies,middleware}.py`.
//! Secrets live in `Zeroizing`, never appear in `Debug` or errors, and server `detail` is never echoed.

use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rand::RngCore;
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE, COOKIE, LOCATION, SET_COOKIE};
use reqwest::{RequestBuilder, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use url::Url;
use zeroize::Zeroizing;

use crate::connection::Connection;
use crate::error::{HermesError, Result};
use crate::models::{GatewayConfig, MODE_REMOTE};
use crate::p2p::crypto::{base64url_encode_nopad, ct_eq, sha256};
use crate::secrets::{SecretStore, SecretStoreError, UNREADABLE_TOKEN_REASON};

const NATIVE_REDIRECT_URI: &str = "http://127.0.0.1/callback";
const MAX_AUTH_BODY_BYTES: usize = 64 * 1024;
const AUTH_UNAVAILABLE_MSG: &str = "The gateway couldn't check your password right now. Try again later.";
pub(crate) const DEFAULT_AUTH_TIMEOUT: Duration = Duration::from_secs(15);

fn refused(reason: &str, message: impl Into<String>) -> HermesError { HermesError::Refused { reason: reason.into(), message: message.into() } }
pub(crate) fn sign_in_required_message(name: &str) -> String { format!("Your sign-in to {name} expired. Sign in again.") }
pub(crate) fn sign_in_required(name: &str) -> HermesError { refused("sign_in_required", sign_in_required_message(name)) }
fn no_password_login() -> HermesError { refused("no_password_login", "This gateway doesn't offer password sign-in. Use Session token, or set one up with `hermes webapp password`.") }
fn rate_limited() -> HermesError { refused("rate_limited", "Too many sign-in attempts. Wait a few minutes and try again.") }
fn auth_unavailable() -> HermesError { refused("auth_unavailable", AUTH_UNAVAILABLE_MSG) }
fn sign_in_interrupted() -> HermesError { refused("sign_in_interrupted", "Sign-in was interrupted. Try again.") }
pub(crate) fn refresh_unavailable() -> HermesError { HermesError::Unavailable { message: AUTH_UNAVAILABLE_MSG.into() } }
fn conn_closed() -> HermesError { HermesError::Connection { message: "connection closed".into() } }
fn is_unavailable(s: StatusCode) -> bool { s == StatusCode::SERVICE_UNAVAILABLE || s.is_server_error() }
fn unix_now_secs() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) }
pub(crate) async fn spawn_storage<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f).await.map_err(|e| HermesError::Storage { message: e.to_string() })
}

pub(crate) fn compute_refresh_after(now: u64, expires_at: u64) -> u64 {
    let ttl = expires_at.saturating_sub(now);
    if ttl <= 5 { return u64::MAX; }
    expires_at.saturating_sub((ttl / 5).clamp(10, 300).min(ttl.saturating_sub(1)))
}

pub fn normalize_password_endpoint(endpoint: &str) -> Result<Url> {
    let mut url = crate::client::websocket_url(endpoint)?;
    if url.host_str().is_none() { return Err(HermesError::InvalidConfig { message: format!("endpoint {endpoint:?} has no host") }); }
    let trimmed = url.path().trim_end_matches('/');
    let path = if trimmed.ends_with("/api/ws") { trimmed.to_owned() } else { format!("{trimmed}/api/ws") };
    url.set_path(&path);
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}

pub(crate) fn session_target(base: &Url, pinned_ca_pem: Option<&str>) -> (String, String, Option<String>) {
    let ca = pinned_ca_pem.map(str::trim).filter(|s| !s.is_empty()).map(|p| crate::p2p::crypto::hex_encode(&sha256(p.as_bytes())));
    (base.origin().ascii_serialization(), base.path().trim_end_matches('/').to_owned(), ca)
}

pub(crate) fn same_password_target(a: &GatewayConfig, b: &GatewayConfig) -> bool {
    if a.mode != MODE_REMOTE || b.mode != MODE_REMOTE { return false; }
    fn ca(c: &GatewayConfig) -> Option<&str> { c.pinned_ca_pem.as_deref().map(str::trim).filter(|s| !s.is_empty()) }
    let (Ok(ws_a), Ok(ws_b)) = (normalize_password_endpoint(&a.endpoint), normalize_password_endpoint(&b.endpoint)) else { return false };
    let (base_a, base_b) = (crate::http::http_base(&ws_a), crate::http::http_base(&ws_b));
    base_a.origin() == base_b.origin() && base_a.path().trim_end_matches('/') == base_b.path().trim_end_matches('/') && ca(a) == ca(b)
}

pub(crate) fn validate_credentials(username: String, password: String) -> Result<(String, Zeroizing<String>)> {
    let (username, password) = (username.trim().to_owned(), Zeroizing::new(password));
    if username.is_empty() { return Err(HermesError::InvalidConfig { message: "Username must not be empty.".into() }); }
    if password.is_empty() { return Err(HermesError::InvalidConfig { message: "Password must not be empty.".into() }); }
    Ok((username, password))
}

mod zstr {
    use serde::{Deserialize, Deserializer, Serializer};
    use zeroize::Zeroizing;
    pub fn serialize<S: Serializer>(v: &Zeroizing<String>, s: S) -> Result<S::Ok, S::Error> { s.serialize_str(v) }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Zeroizing<String>, D::Error> { String::deserialize(d).map(Zeroizing::new) }
}

/// Versioned session bundle stored in `gateway-session/<id>` (D3).
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct StoredSession {
    pub v: u64,
    #[serde(with = "zstr")] pub access_token: Zeroizing<String>,
    #[serde(default, with = "zstr")] pub refresh_token: Zeroizing<String>,
    pub expires_at: u64,
    pub refresh_after: u64,
    #[serde(default)] pub provider: String,
    #[serde(default)] pub username: String,
    #[serde(default)] pub origin: String,
    #[serde(default)] pub path_prefix: String,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub pinned_ca_sha256: Option<String>,
}

impl std::fmt::Debug for StoredSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredSession")
            .field("v", &self.v).field("access_token", &"<redacted>").field("refresh_token", &"<redacted>")
            .field("expires_at", &self.expires_at).field("refresh_after", &self.refresh_after)
            .field("provider", &self.provider).field("username", &self.username).finish()
    }
}

impl StoredSession {
    pub(crate) fn to_bytes(&self) -> Result<Zeroizing<Vec<u8>>> { Ok(Zeroizing::new(serde_json::to_vec(self)?)) }
    pub(crate) fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let bad = || HermesError::Storage { message: UNREADABLE_TOKEN_REASON.into() };
        let s: Self = serde_json::from_slice(bytes).map_err(|_| bad())?;
        if s.v != 1 || s.access_token.is_empty() { return Err(bad()); }
        Ok(s)
    }
    pub(crate) fn matches_target(&self, base: &Url, pinned_ca_pem: Option<&str>) -> bool {
        let (origin, prefix, ca) = session_target(base, pinned_ca_pem);
        base.origin().is_tuple() && !self.origin.is_empty() && self.origin == origin && self.path_prefix == prefix && self.pinned_ca_sha256 == ca
    }
    pub(crate) fn matches_gateway(&self, g: &GatewayConfig) -> bool {
        g.mode == MODE_REMOTE && normalize_password_endpoint(&g.endpoint).ok()
            .is_some_and(|ws| self.matches_target(&crate::http::http_base(&ws), g.pinned_ca_pem.as_deref()))
    }
}

fn auth_url(base: &Url, path_and_query: &str) -> Result<Url> {
    let url = Url::parse(&format!("{}{}", base.as_str().trim_end_matches('/'), path_and_query))
        .map_err(|e| HermesError::InvalidConfig { message: e.to_string() })?;
    let prefix = base.path().trim_end_matches('/');
    if url.origin() != base.origin() || (!prefix.is_empty() && !url.path().starts_with(prefix)) {
        return Err(HermesError::InvalidConfig { message: "auth request left the gateway's origin".into() });
    }
    Ok(url)
}

fn rand_b64u() -> Zeroizing<String> {
    let mut buf = Zeroizing::new([0u8; 32]);
    rand::rngs::OsRng.fill_bytes(&mut *buf);
    Zeroizing::new(base64url_encode_nopad(&*buf))
}

/// Extract ONLY the matching `hermes_session_pkce[_<gw>]` cookie (plain, `__Secure-`, or `__Host-`).
fn extract_pkce_cookie(headers: &HeaderMap) -> Option<Zeroizing<String>> {
    let mut best: Option<(u8, Zeroizing<String>)> = None;
    for raw in headers.get_all(SET_COOKIE).iter().filter_map(|v| v.to_str().ok()) {
        let mut parts = raw.split(';');
        let Some(pair) = parts.next().map(str::trim) else { continue };
        if parts.any(|a| a.trim().split_once('=').is_some_and(|(k, v)| k.trim().eq_ignore_ascii_case("max-age") && v.trim() == "0")) { continue; }
        let Some((name, val)) = pair.split_once('=').map(|(k, v)| (k.trim(), v.trim())).filter(|(_, v)| !v.is_empty()) else { continue };
        let (prio, bare) = name.strip_prefix("__Host-").map(|b| (2, b))
            .or_else(|| name.strip_prefix("__Secure-").map(|b| (1, b))).unwrap_or((0, name));
        if (bare == "hermes_session_pkce" || bare.starts_with("hermes_session_pkce_")) && best.as_ref().is_none_or(|(p, _)| prio >= *p) {
            best = Some((prio, Zeroizing::new(format!("{name}={val}"))));
        }
    }
    best.map(|(_, c)| c)
}

fn validate_callback_next(next: &str, expected_state: &str) -> Result<Zeroizing<String>> {
    let url = Url::parse(next).map_err(|_| sign_in_interrupted())?;
    if url.scheme() != "http" || url.host_str() != Some("127.0.0.1") || url.port().is_some()
        || url.path() != "/callback" || !url.username().is_empty() || url.password().is_some() || url.fragment().is_some()
    {
        return Err(sign_in_interrupted());
    }
    let (mut code, mut state) = (None, None);
    for (k, v) in url.query_pairs() {
        if k == "code" { code = Some(Zeroizing::new(v.into_owned())); } else if k == "state" { state = Some(v.into_owned()); }
    }
    if !state.is_some_and(|s| ct_eq(s.as_bytes(), expected_state.as_bytes())) { return Err(sign_in_interrupted()); }
    code.filter(|c| !c.is_empty()).ok_or_else(sign_in_interrupted)
}

fn req_err(e: reqwest::Error) -> HermesError { crate::http::req_err("auth request", e) }

async fn read_bounded(mut resp: Response) -> Result<Zeroizing<Vec<u8>>> {
    let mut raw = Zeroizing::new(Vec::new());
    while let Some(chunk) = resp.chunk().await.map_err(req_err)? {
        if raw.len() + chunk.len() > MAX_AUTH_BODY_BYTES { return Err(sign_in_interrupted()); }
        raw.extend_from_slice(&chunk);
    }
    Ok(raw)
}

async fn read_json(resp: Response) -> Result<Value> {
    serde_json::from_slice(&read_bounded(resp).await?).map_err(|_| sign_in_interrupted())
}

async fn post_json(client: &reqwest::Client, url: Url, timeout: Duration, cookie: Option<&str>, body: Value) -> Result<Response> {
    let mut req = client.post(url).timeout(timeout).header(ACCEPT, "application/json").header(CONTENT_TYPE, "application/json");
    if let Some(c) = cookie {
        let mut hv = HeaderValue::from_str(c).map_err(|_| sign_in_interrupted())?;
        hv.set_sensitive(true);
        req = req.header(COOKIE, hv);
    }
    req.body(serde_json::to_vec(&body)?).send().await.map_err(req_err)
}

fn parse_session(body: &[u8], fallback_provider: &str, fallback_refresh: Option<&str>, username: &str, base: &Url, pinned_ca_pem: Option<&str>) -> Result<StoredSession> {
    let v: Value = serde_json::from_slice(body).map_err(|_| sign_in_interrupted())?;
    let access_token = Zeroizing::new(v["access_token"].as_str().unwrap_or_default().to_owned());
    let expires_at = v["expires_at"].as_u64().ok_or_else(sign_in_interrupted)?;
    if access_token.is_empty() || !v["token_type"].as_str().unwrap_or_default().eq_ignore_ascii_case("bearer") { return Err(sign_in_interrupted()); }
    let rt = v["refresh_token"].as_str().filter(|s| !s.is_empty()).or(fallback_refresh).unwrap_or_default();
    let provider = v["provider"].as_str().filter(|s| !s.is_empty()).unwrap_or(fallback_provider).to_owned();
    let refresh_after = if rt.is_empty() { u64::MAX } else { compute_refresh_after(unix_now_secs(), expires_at) };
    let (origin, path_prefix, pinned_ca_sha256) = session_target(base, pinned_ca_pem);
    Ok(StoredSession { v: 1, access_token, refresh_token: Zeroizing::new(rt.to_owned()), expires_at, refresh_after, provider, username: username.to_owned(), origin, path_prefix, pinned_ca_sha256 })
}

pub(crate) async fn password_login(
    base: &Url, pinned_ca_pem: Option<&str>, username: &str, password: &Zeroizing<String>, timeout: Duration,
) -> Result<StoredSession> {
    let client = crate::tls::http_client(pinned_ca_pem)?;
    let resp = client.get(auth_url(base, "/api/auth/providers")?).timeout(timeout).header(ACCEPT, "application/json").send().await.map_err(req_err)?;
    match resp.status() {
        StatusCode::OK => {}
        s if is_unavailable(s) => return Err(auth_unavailable()),
        _ => return Err(no_password_login()),
    }
    let val = read_json(resp).await?;
    let list = val["providers"].as_array().ok_or_else(sign_in_interrupted)?;
    if list.is_empty() { return Err(refused("no_sign_in", "This gateway has no sign-in. Choose Session token and leave it empty.")); }
    let pw: Vec<&str> = list.iter().filter(|p| p["supports_password"] == true).filter_map(|p| p["name"].as_str()).collect();
    if pw.is_empty() { return Err(refused("browser_sign_in_only", "This gateway signs in through a browser, which this app doesn't support yet.")); }
    let provider = pw.iter().copied().find(|&n| n == "basic").or_else(|| (pw.len() == 1).then(|| pw[0])).ok_or_else(no_password_login)?.to_owned();
    let (verifier, state) = (rand_b64u(), rand_b64u());
    let challenge = base64url_encode_nopad(&sha256(verifier.as_bytes()));
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("provider", &provider).append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256").append_pair("redirect_uri", NATIVE_REDIRECT_URI).append_pair("state", &state).finish();
    let auth_resp = client.get(auth_url(base, &format!("/auth/native/authorize?{query}"))?).timeout(timeout).send().await.map_err(req_err)?;
    let pkce_cookie = match auth_resp.status() {
        s if s.is_redirection() => {
            if let Some(loc) = auth_resp.headers().get(LOCATION).and_then(|v| v.to_str().ok()).and_then(|l| Url::parse(l).ok()).filter(|l| l.origin() != base.origin()) {
                let host = loc.host_str().unwrap_or_default();
                let display = loc.port().map_or_else(|| host.to_owned(), |p| format!("{host}:{p}"));
                return Err(refused("wrong_host", format!("This gateway signs in at {display}. Use that address.")));
            }
            extract_pkce_cookie(auth_resp.headers()).ok_or_else(sign_in_interrupted)?
        }
        StatusCode::SERVICE_UNAVAILABLE | StatusCode::TOO_MANY_REQUESTS => return Err(rate_limited()),
        StatusCode::NOT_FOUND => return Err(no_password_login()),
        _ => return Err(sign_in_interrupted()),
    };
    let login_resp = post_json(&client, auth_url(base, "/auth/password-login")?, timeout, Some(&pkce_cookie),
        json!({"provider": provider, "username": username, "password": password.as_str(), "next": ""})).await?;
    match login_resp.status() {
        StatusCode::OK => {}
        StatusCode::UNAUTHORIZED => return Err(refused("wrong_password", "Wrong username or password.")),
        StatusCode::TOO_MANY_REQUESTS => return Err(rate_limited()),
        StatusCode::NOT_FOUND => return Err(no_password_login()),
        s if is_unavailable(s) => return Err(auth_unavailable()),
        _ => return Err(sign_in_interrupted()),
    }
    let login_val = read_json(login_resp).await?;
    if login_val["ok"] != true { return Err(sign_in_interrupted()); }
    let code = validate_callback_next(login_val["next"].as_str().ok_or_else(sign_in_interrupted)?, &state)?;
    let token_resp = post_json(&client, auth_url(base, "/auth/native/token")?, timeout, None,
        json!({"code": code.as_str(), "code_verifier": verifier.as_str()})).await?;
    match token_resp.status() {
        StatusCode::OK => parse_session(&read_bounded(token_resp).await?, &provider, None, username, base, pinned_ca_pem),
        s if is_unavailable(s) => Err(auth_unavailable()),
        _ => Err(sign_in_interrupted()),
    }
}

#[derive(Default)]
pub(crate) struct RefreshCoordinator {
    lock: tokio::sync::Mutex<()>,
    gen: Mutex<u64>,
    expiry_targets: Mutex<Vec<(Weak<Connection>, u64)>>,
}

impl RefreshCoordinator {
    pub(crate) fn lock_gen(&self) -> std::sync::MutexGuard<'_, u64> { self.gen.lock().unwrap_or_else(|e| e.into_inner()) }
    pub(crate) fn generation(&self) -> u64 { *self.lock_gen() }
    pub(crate) fn bump_generation(&self) { let mut g = self.lock_gen(); *g = g.wrapping_add(1); }
    fn register_expiry(&self, conn: Weak<Connection>, epoch: u64) {
        let mut t = self.expiry_targets.lock().unwrap_or_else(|e| e.into_inner());
        t.retain(|(w, _)| w.strong_count() > 0 && !w.ptr_eq(&conn));
        t.push((conn, epoch));
    }
    fn notify_expired(&self, message: &str) {
        let mut live = Vec::new();
        self.expiry_targets.lock().unwrap_or_else(|e| e.into_inner()).retain(|(w, ep)| {
            if let Some(c) = w.upgrade() { live.push((c, *ep)); true } else { false }
        });
        for (conn, epoch) in live { conn.expire_auth_for_epoch(epoch, message.to_owned()); }
    }
}

#[derive(Clone)]
pub(crate) struct BearerAuth {
    manager: Arc<crate::manager::MultiGatewayManager>,
    gateway_id: String,
    gateway_name: String,
    base: Url,
    pinned_ca_pem: Option<String>,
    coordinator: Arc<RefreshCoordinator>,
}

impl std::fmt::Debug for BearerAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BearerAuth").field("gateway_id", &self.gateway_id).field("base", &self.base.as_str()).finish()
    }
}

pub(crate) fn apply_bearer(req: RequestBuilder, token: &str) -> Result<RequestBuilder> {
    let mut hv = HeaderValue::from_str(&Zeroizing::new(format!("Bearer {token}")))
        .map_err(|_| HermesError::Protocol { message: "Invalid bearer token header.".into() })?;
    hv.set_sensitive(true);
    Ok(req.header(AUTHORIZATION, hv))
}

impl BearerAuth {
    pub(crate) fn for_connection(
        manager: Arc<crate::manager::MultiGatewayManager>, gateway_id: String, gateway_name: String,
        base: Url, pinned_ca_pem: Option<String>, conn: Weak<Connection>, epoch: u64,
    ) -> Self {
        let coordinator = manager.session_coordinator(&gateway_id);
        coordinator.register_expiry(conn, epoch);
        Self { manager, gateway_id, gateway_name, base, pinned_ca_pem, coordinator }
    }
    pub(crate) fn gateway_name(&self) -> &str { &self.gateway_name }
    fn expire_and_refuse(&self) -> HermesError {
        self.coordinator.notify_expired(&sign_in_required_message(&self.gateway_name));
        sign_in_required(&self.gateway_name)
    }
    async fn with_gen<T: Send + 'static>(&self, expected_gen: u64, f: impl FnOnce(&crate::manager::MultiGatewayManager, &str) -> Result<T> + Send + 'static) -> Result<T> {
        let (m, id, coord) = (self.manager.clone(), self.gateway_id.clone(), self.coordinator.clone());
        spawn_storage(move || {
            let _g = coord.lock_gen();
            if *_g != expected_gen { return Err(conn_closed()); }
            f(&m, &id)
        }).await?
    }
    async fn commit_expired<T>(&self, expected_gen: u64) -> Result<T> {
        self.with_gen(expected_gen, |m, id| { m.delete_gateway_session_deferred(id); Ok(()) }).await?;
        Err(self.expire_and_refuse()) // No `.await` after this: keeps `sign_in_required` ahead of cancel.
    }
    async fn read_session(&self, expected_gen: u64) -> Result<StoredSession> {
        match self.with_gen(expected_gen, |m, id| m.read_gateway_session(id)).await? {
            None => Err(self.expire_and_refuse()),
            Some(s) if !s.matches_target(&self.base, self.pinned_ca_pem.as_deref()) => Err(sign_in_required(&self.gateway_name)),
            Some(s) => Ok(s),
        }
    }
    pub(crate) async fn send_authed(&self, timeout_method: &str, build: impl Fn(&str) -> Result<RequestBuilder>) -> Result<Response> {
        let expected_gen = self.coordinator.generation();
        let s = self.read_session(expected_gen).await?;
        let token = if unix_now_secs() >= s.refresh_after {
            Box::pin(self.refresh_locked(s.access_token.as_str(), true, expected_gen)).await?
        } else { s.access_token };
        let first = build(token.as_str())?.send().await.map_err(|e| crate::http::req_err(timeout_method, e))?;
        if first.status() == StatusCode::UNAUTHORIZED {
            let fresh = Box::pin(self.refresh_locked(token.as_str(), false, expected_gen)).await?;
            build(fresh.as_str())?.send().await.map_err(|e| crate::http::req_err(timeout_method, e))
        } else { Ok(first) }
    }
    async fn refresh_locked(&self, seen_token: &str, proactive: bool, expected_gen: u64) -> Result<Zeroizing<String>> {
        let _guard = self.coordinator.lock.lock().await;
        let current = self.read_session(expected_gen).await?;
        if (proactive && unix_now_secs() < current.refresh_after) || (!proactive && current.access_token.as_str() != seen_token) {
            return Ok(current.access_token);
        }
        if current.refresh_token.is_empty() { return self.commit_expired(expected_gen).await; }
        let client = crate::tls::http_client(self.pinned_ca_pem.as_deref())?;
        let resp = post_json(&client, auth_url(&self.base, "/auth/native/refresh")?, DEFAULT_AUTH_TIMEOUT, None,
            json!({"refresh_token": current.refresh_token.as_str(), "provider": current.provider})).await.map_err(|_| refresh_unavailable())?;
        let (status, raw) = (resp.status(), read_bounded(resp).await.map_err(|_| refresh_unavailable())?);
        match status {
            StatusCode::OK => {
                let next = parse_session(&raw, &current.provider, Some(current.refresh_token.as_str()), &current.username, &self.base, self.pinned_ca_pem.as_deref())
                    .map_err(|_| HermesError::Protocol { message: "Token refresh returned an invalid payload.".into() })?;
                let token = next.access_token.clone();
                self.with_gen(expected_gen, move |m, id| m.write_gateway_session(id, &next)).await?;
                Ok(token)
            }
            StatusCode::UNAUTHORIZED if serde_json::from_slice::<Value>(&raw).ok().is_some_and(|v| v["error"] == "session_expired") => {
                self.commit_expired(expected_gen).await
            }
            s if is_unavailable(s) => Err(refresh_unavailable()),
            _ => Err(HermesError::Protocol { message: format!("Token refresh failed (HTTP {}).", status.as_u16()) }),
        }
    }
    pub(crate) async fn mint_ws_ticket(&self, timeout: Duration) -> Result<Zeroizing<String>> {
        let client = crate::tls::http_client(self.pinned_ca_pem.as_deref())?;
        let url = auth_url(&self.base, "/api/auth/ws-ticket")?;
        let resp = self.send_authed("auth request", |tok| apply_bearer(client.post(url.clone()).timeout(timeout).header(ACCEPT, "application/json"), tok)).await?;
        let (status, raw) = (resp.status(), read_bounded(resp).await?);
        if status.is_success() {
            let ticket = serde_json::from_slice::<Value>(&raw).ok()
                .and_then(|v| v["ticket"].as_str().map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned))
                .ok_or_else(|| HermesError::Protocol { message: "WS ticket response was invalid.".into() })?;
            return Ok(Zeroizing::new(ticket));
        }
        if is_unavailable(status) { return Err(refresh_unavailable()); }
        Err(HermesError::Protocol { message: format!("Could not mint WebSocket ticket (HTTP {}).", status.as_u16()) })
    }
}

#[derive(Default)]
pub(crate) struct EphemeralSessionStore(Mutex<Option<(String, Zeroizing<Vec<u8>>)>>);

impl SecretStore for EphemeralSessionStore {
    fn read(&self, name: String) -> std::result::Result<Option<Vec<u8>>, SecretStoreError> {
        Ok(self.0.lock().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|(k, _)| k == &name).map(|(_, v)| v.to_vec()))
    }
    fn write(&self, name: String, value: Vec<u8>) -> std::result::Result<(), SecretStoreError> {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some((name, Zeroizing::new(value)));
        Ok(())
    }
    fn delete(&self, name: String) -> std::result::Result<(), SecretStoreError> {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if g.as_ref().is_some_and(|(k, _)| k == &name) { *g = None; }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_session_debug_redacts_secrets_and_roundtrips() {
        let s = StoredSession {
            v: 1, access_token: Zeroizing::new("secret-at-999".into()),
            refresh_token: Zeroizing::new("secret-rt-888".into()),
            expires_at: 2000, refresh_after: 1800, provider: "basic".into(), username: "admin".into(),
            origin: "https://gw.example".into(), path_prefix: "/hermes".into(), pinned_ca_sha256: None,
        };
        let dbg = format!("{s:?}");
        assert!(dbg.contains("<redacted>"));
        assert!(!dbg.contains("secret-at-999") && !dbg.contains("secret-rt-888"));
        let bytes = s.to_bytes().unwrap();
        let back = StoredSession::from_bytes(&bytes).unwrap();
        assert_eq!(back.access_token.as_str(), "secret-at-999");
        assert_eq!(back.refresh_token.as_str(), "secret-rt-888");
        assert_eq!((back.expires_at, back.refresh_after, back.provider.as_str(), back.username.as_str()), (2000, 1800, "basic", "admin"));
    }

    #[test]
    fn refresh_after_scales_with_ttl_and_guards_clock_skew() {
        assert_eq!(compute_refresh_after(1000, 1060), 1048); // 60 s -> 12 s lead
        assert_eq!(compute_refresh_after(1000, 4600), 4300); // 3600 s -> 300 s cap
        assert_eq!(compute_refresh_after(1000, 1020), 1010); // 20 s -> 10 s floor
        assert_eq!(compute_refresh_after(1000, 1008), 1001); // 8 s -> capped below ttl
        assert_eq!(compute_refresh_after(1000, 1005), u64::MAX); // clock skew
        assert_eq!(compute_refresh_after(1000, 900), u64::MAX); // already expired
    }

    #[test]
    fn pkce_cookie_extraction_and_callback_validation() {
        let mut h = HeaderMap::new();
        h.append(SET_COOKIE, HeaderValue::from_static("other=1; Path=/"));
        h.append(SET_COOKIE, HeaderValue::from_static("hermes_session_pkce=plain; Path=/"));
        h.append(SET_COOKIE, HeaderValue::from_static("__Host-hermes_session_pkce_gw1=del; Max-Age=0"));
        h.append(SET_COOKIE, HeaderValue::from_static("__Secure-hermes_session_pkce_gw1=sec; Path=/hermes"));
        assert_eq!(extract_pkce_cookie(&h).as_deref().map(String::as_str), Some("__Secure-hermes_session_pkce_gw1=sec"));

        assert_eq!(validate_callback_next("http://127.0.0.1/callback?code=c1&state=st", "st").unwrap().as_str(), "c1");
        assert!(validate_callback_next("http://127.0.0.1/callback?code=c1&state=wrong", "st").is_err());
        assert!(validate_callback_next("https://evil.example/callback?code=c1&state=st", "st").is_err());
        assert!(validate_callback_next("http://127.0.0.1:9999/callback?code=c1&state=st", "st").is_err());
        assert!(validate_callback_next("http://127.0.0.1/callback?code=c1&state=st#frag", "st").is_err());

        // Query parameters and fragments are stripped from password endpoints; empty refresh_token gets u64::MAX.
        assert_eq!(normalize_password_endpoint("https://gw.example/hermes?token=leak&next=/x#h").unwrap().as_str(), "wss://gw.example/hermes/api/ws");
        let base = Url::parse("https://gw.example/hermes").unwrap();
        let no_rt = parse_session(br#"{"access_token":"at1","token_type":"Bearer","expires_at":9999999999}"#, "basic", None, "admin", &base, None).unwrap();
        assert_eq!(no_rt.refresh_after, u64::MAX);
        assert!(no_rt.matches_target(&base, None));
    }
}
