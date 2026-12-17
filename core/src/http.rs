//! The gateway's REST API beside `/api/ws` (`docs/canonical-gateway-protocol.md`).
//!
//! Credentials follow the dial: through an SSH control socket every request mints a fresh grant
//! (`native-http`, or a profile registry grant: `native_grant`) sent only in
//! `X-Hermes-Gateway-Ticket`; a token-mode gateway (or a served dashboard token) sends
//! `X-Hermes-Session-Token`. Requests only ever go to the gateway's own origin (`base`), never to
//! a URL taken from a response.

use std::time::Duration;

use serde_json::Value;
use url::Url;

use crate::connection::{HttpAuth, HttpTarget};
use crate::error::{HermesError, Result};

pub const GATEWAY_TICKET_HEADER: &str = "X-Hermes-Gateway-Ticket";
pub const SESSION_TOKEN_HEADER: &str = "X-Hermes-Session-Token";
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);
/// Largest response body read by default. Callers that know the route's own cap pass a tighter
/// one (`request_json_limited`).
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

/// `http(s)://host[:port]<prefix>` for a `ws(s)://host[:port]<prefix>/api/ws` socket URL.
pub fn http_base(ws_url: &Url) -> Url {
    let mut base = ws_url.clone();
    let scheme = if ws_url.scheme() == "wss" { "https" } else { "http" };
    let _ = base.set_scheme(scheme);
    let prefix = ws_url.path().strip_suffix("/api/ws").unwrap_or("").to_owned();
    base.set_path(&prefix);
    base.set_query(None);
    base.set_fragment(None);
    base
}

/// The absolute URL for `path_and_query` (which must be a `/api/…` path on the gateway itself).
/// Checked after parsing, so dot segments (`/api/../x`, `/api/%2e%2e/x`), which the URL parser
/// normalises away, cannot climb out of the gateway's `/api/`.
pub fn resolve(base: &Url, path_and_query: &str) -> Result<Url> {
    let refuse = || HermesError::InvalidConfig { message: format!("not a gateway API path: {path_and_query:?}") };
    if !path_and_query.starts_with("/api/") || path_and_query.contains("://") || path_and_query.contains('\\') {
        return Err(refuse());
    }
    let joined = format!("{}{}", base.as_str().trim_end_matches('/'), path_and_query);
    let url = Url::parse(&joined).map_err(|e| HermesError::InvalidConfig { message: e.to_string() })?;
    if url.origin() != base.origin() {
        return Err(HermesError::InvalidConfig { message: "request left the gateway's origin".into() });
    }
    let api_root = format!("{}/api/", base.path().trim_end_matches('/'));
    if !url.path().starts_with(&api_root) {
        return Err(refuse());
    }
    Ok(url)
}

/// One URL path segment for an id, refusing the dot segments a URL parser would interpret.
pub fn path_segment(id: &str) -> Result<String> {
    if id.is_empty() || id == "." || id == ".." {
        return Err(HermesError::InvalidConfig { message: format!("not a usable id: {id:?}") });
    }
    let encoded: String = url::form_urlencoded::byte_serialize(id.as_bytes()).collect();
    Ok(encoded.replace('+', "%20"))
}

/// `PROFILE_COLLECTION_ROUTES` (`dashboard_auth/native_http.py:117-121`): the `/api/profiles/`
/// suffixes that are collection routes for `method`, not a profile of that name.
fn profile_collection_route(suffix: &str, method: &str) -> bool {
    matches!(
        (suffix, method),
        ("active", "GET" | "POST")
            | ("import", "POST")
            | ("projects/tree", "GET")
            | ("sessions", "GET")
            | ("sessions/pull-requests", "POST")
            | ("sessions/sidebar", "GET")
    )
}

/// The control-socket grant a request rides and the profile it is minted for, as desktop picks
/// them (`electron/local-gateway.ts`, `nativeGrantPurpose`, `scopedProfileOf`). Creating a profile
/// and renaming or deleting the one a path names have grants of their own
/// (`dashboard_auth/native_http.py:164-181`, `_redeem_http_ticket`); a `/api/profiles/<name>…`
/// route is minted for `<name>`, the profile the gateway checks it against (`_check_profile_scope`,
/// `_check_registry_scope`). Every other request is `native-http` for `profile`.
fn native_grant(method: &str, path_and_query: &str, profile: Option<&str>) -> (&'static str, Option<String>) {
    let method = method.to_ascii_uppercase();
    let path = path_and_query.split(['?', '#']).next().unwrap_or_default().trim_end_matches('/');
    let given = profile.map(str::to_owned);
    if method == "POST" && path == "/api/profiles" {
        return ("native-profile-create", given);
    }
    let Some(suffix) = path.strip_prefix("/api/profiles/").filter(|s| !s.is_empty()) else {
        return ("native-http", given);
    };
    if profile_collection_route(suffix, &method) {
        return ("native-http", given);
    }
    let segment = suffix.split('/').next().unwrap_or_default();
    let named = url::form_urlencoded::parse(segment.as_bytes()).next().map(|(name, _)| name.into_owned());
    let registry = matches!(method.as_str(), "PATCH" | "DELETE") && !suffix.contains('/');
    (if registry { "native-profile-registry" } else { "native-http" }, named.or(given))
}

/// Whether `target`'s requests ride server-minted tickets (SSH control socket or P2P proxy),
/// which reach one profile per request and share upstream ticket restrictions (N3).
pub(crate) fn mints_tickets(target: &HttpTarget) -> bool {
    matches!(target.auth, HttpAuth::ControlTicket { .. } | HttpAuth::P2pProxy)
        || target.ssh.as_ref().is_some_and(|ssh| ssh.control.is_some())
}

/// One JSON request. `body` is sent as JSON for non-GET methods. `profile` is the profile the
/// request reads (a control-socket ticket is minted for it; a `/api/profiles/<name>…` route's
/// ticket is `<name>`'s, `native_grant`).
pub(crate) async fn request_json(
    target: &HttpTarget,
    method: &str,
    path_and_query: &str,
    profile: Option<&str>,
    body: Option<Value>,
) -> Result<Value> {
    request_json_limited(target, method, path_and_query, profile, body, DEFAULT_MAX_RESPONSE_BYTES).await
}

/// `request_json` that stops reading (and fails) once the body passes `max_bytes`, so a route
/// answering more than its own cap allows cannot make the client buffer it.
pub(crate) async fn request_json_limited(
    target: &HttpTarget,
    method: &str,
    path_and_query: &str,
    profile: Option<&str>,
    body: Option<Value>,
    max_bytes: usize,
) -> Result<Value> {
    request_json_timed(target, method, path_and_query, profile, body, max_bytes, HTTP_TIMEOUT).await
}

pub(crate) async fn wait_cancelled(cancel: &mut tokio::sync::watch::Receiver<bool>) {
    while !*cancel.borrow_and_update() {
        if cancel.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

async fn run_cancellable<T>(
    target: &HttpTarget,
    fut: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    let mut cancel = target.cancel.clone();
    if *cancel.borrow() {
        return Err(HermesError::Connection { message: "connection closed".into() });
    }
    tokio::select! {
        biased;
        _ = wait_cancelled(&mut cancel) => Err(HermesError::Connection { message: "connection closed".into() }),
        res = fut => res,
    }
}

/// `request_json_limited` with its own time limit, for a route that answers only when its work
/// is done (a cron job run now).
pub(crate) async fn request_json_timed(
    target: &HttpTarget,
    method: &str,
    path_and_query: &str,
    profile: Option<&str>,
    body: Option<Value>,
    max_bytes: usize,
    timeout: Duration,
) -> Result<Value> {
    let exchange = async {
        let url = resolve(&target.base, path_and_query)?;
        let body = body.map(|body| serde_json::to_vec(&body)).transpose()?;
        let mut response = if let Some(p2p) = &target.p2p {
            // N3: P2P never falls back to direct networking; uses keep-alive stream pool.
            Response::P2p(p2p.send_http(method, &url, "application/json", body, true).await?)
        } else if let Some(ssh) = &target.ssh {
            let auth = authorization(target, method, path_and_query, profile).await?;
            Response::Ssh(ssh_request(ssh, target.pinned_ca_pem.as_deref(), method, &url, "application/json", auth, body).await?)
        } else {
            let client = crate::tls::http_client(target.pinned_ca_pem.as_deref())?;
            let verb = reqwest::Method::from_bytes(method.as_bytes())
                .map_err(|e| HermesError::InvalidConfig { message: e.to_string() })?;
            let resp = send_direct(target, method, path_and_query, profile, || {
                let mut req = client.request(verb.clone(), url.clone()).timeout(timeout).header("Accept", "application/json");
                if let Some(ref body) = body { req = req.header("Content-Type", "application/json").body(body.clone()); }
                req
            }).await?;
            Response::Direct(resp)
        };
        let status = response.status();
        let too_large = || HermesError::Unavailable { message: format!("The gateway's answer is larger than {} MB", max_bytes / (1024 * 1024)) };
        if response.content_length().is_some_and(|n| n > max_bytes as u64) {
            return Err(too_large());
        }
        let mut raw = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if raw.len() + chunk.len() > max_bytes {
                return Err(too_large());
            }
            raw.extend_from_slice(&chunk);
        }
        let text = String::from_utf8_lossy(&raw).into_owned();
        if !status.is_success() {
            return Err(status_error(&target.auth, status, &text));
        }
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        Ok(serde_json::from_str(&text)?)
    };
    let timed = async {
        if target.ssh.is_some() {
            tokio::time::timeout(timeout, exchange).await.map_err(|_| HermesError::Timeout { method: "SSH HTTP request".into() })?
        } else if target.p2p.is_some() {
            tokio::time::timeout(timeout, exchange).await.map_err(|_| HermesError::Timeout { method: "P2P HTTP request".into() })?
        } else {
            exchange.await
        }
    };
    run_cancellable(target, timed).await
}

pub(crate) fn req_err(method: &str, e: reqwest::Error) -> HermesError {
    if e.is_timeout() { HermesError::Timeout { method: method.into() } }
    else { HermesError::Connection { message: e.without_url().to_string() } }
}

async fn send_direct(
    target: &HttpTarget, method: &str, path_and_query: &str, profile: Option<&str>,
    build: impl Fn() -> reqwest::RequestBuilder,
) -> Result<reqwest::Response> {
    if let HttpAuth::Bearer(bearer) = &target.auth {
        Box::pin(bearer.send_authed("HTTP request", |tok| crate::native_auth::apply_bearer(build(), tok))).await
    } else {
        let mut req = build();
        if let Some((name, credential)) = authorization(target, method, path_and_query, profile).await? {
            req = req.header(name, credential);
        }
        req.send().await.map_err(|e| req_err("HTTP request", e))
    }
}

/// The credential a request carries (see the module notes).
async fn authorization(
    target: &HttpTarget, method: &str, path_and_query: &str, profile: Option<&str>,
) -> Result<Option<(&'static str, String)>> {
    if let Some(ssh) = &target.ssh {
        ssh.route.check_scope()?;
        if let Some(control) = &ssh.control {
            let (purpose, profile) = native_grant(method, path_and_query, profile.or(ssh.route.profile.as_deref()));
            let (identity, origin) = control.identify().await?;
            if origin != ssh.origin || Some(identity.instance_id.as_str()) != ssh.instance_id.as_deref() {
                return Err(crate::ssh_client::failure("The gateway's SSH API identity changed. Reconnect before sending requests."));
            }
            let ticket = control.ticket(&identity, profile.as_deref(), purpose).await?;
            return Ok(Some((GATEWAY_TICKET_HEADER, ticket)));
        }
    }
    Ok(match &target.auth {
        HttpAuth::None | HttpAuth::P2pProxy | HttpAuth::Bearer(_) => None,
        HttpAuth::SessionToken(token) => Some((SESSION_TOKEN_HEADER, token.clone())),
        HttpAuth::ControlTicket { control_port } => {
            let (purpose, grant_profile) = native_grant(method, path_and_query, profile);
            let identity = crate::gateway_control::gateway_identify(*control_port).await?;
            let ticket = crate::gateway_control::session_ticket(*control_port, &identity, grant_profile.as_deref(), purpose).await?;
            Some((GATEWAY_TICKET_HEADER, ticket))
        }
    })
}

enum Response {
    Direct(reqwest::Response),
    Ssh(SshResponse),
    P2p(crate::p2p::endpoint::P2pHttpResponse),
}

struct HttpDriver(tokio::task::AbortHandle);

impl Drop for HttpDriver {
    fn drop(&mut self) { self.0.abort(); }
}

struct SshResponse {
    response: hyper::Response<hyper::body::Incoming>,
    _driver: HttpDriver,
}

impl Response {
    fn status(&self) -> reqwest::StatusCode {
        match self {
            Self::Direct(response) => response.status(),
            Self::Ssh(response) => response.response.status(),
            Self::P2p(response) => response.status(),
        }
    }

    fn content_length(&self) -> Option<u64> {
        use hyper::body::Body;
        match self {
            Self::Direct(response) => response.content_length(),
            Self::Ssh(response) => response.response.body().size_hint().exact(),
            Self::P2p(response) => response.content_length(),
        }
    }

    async fn chunk(&mut self) -> Result<Option<bytes::Bytes>> {
        use http_body_util::BodyExt;
        match self {
            Self::Direct(response) => response.chunk().await.map_err(|e| req_err("HTTP request", e)),
            Self::Ssh(response) => {
                while let Some(frame) = response.response.body_mut().frame().await {
                    let frame = frame.map_err(|_| crate::ssh_client::failure("The SSH HTTP response ended early."))?;
                    if let Ok(data) = frame.into_data() {
                        return Ok(Some(data));
                    }
                }
                Ok(None)
            }
            Self::P2p(response) => response.chunk().await,
        }
    }
}

async fn ssh_request(
    endpoint: &crate::ssh_client::Endpoint, pinned_ca: Option<&str>, method: &str, url: &Url, accept: &str,
    auth: Option<(&str, String)>, body: Option<Vec<u8>>,
) -> Result<SshResponse> {
    use http_body_util::Full;
    use hyper::header::HeaderValue;
    use hyper_util::rt::TokioIo;

    // An origin-form HTTP/1.1 request with a fixed channel destination. Hyper owns framing and
    // never creates a socket, follows a redirect, or uses proxy settings.
    let host = &url[url::Position::BeforeHost..url::Position::AfterPort];
    let path = &url[url::Position::BeforePath..url::Position::AfterQuery];
    let mut request = hyper::Request::builder().method(method).uri(path)
        .header("Host", host).header("Accept", accept).header("Connection", "close");
    if let Some((name, value)) = auth {
        let mut value = HeaderValue::from_str(&value).map_err(|_| crate::ssh_client::failure("The gateway credential is not a valid HTTP header."))?;
        value.set_sensitive(true);
        request = request.header(name, value);
    }
    if body.is_some() {
        request = request.header("Content-Type", "application/json");
    }
    let request = request.body(Full::new(bytes::Bytes::from(body.unwrap_or_default())))
        .map_err(|_| crate::ssh_client::failure("Could not build the SSH HTTP request."))?;
    let stream = crate::tls::secure_stream(url, endpoint.open().await?, pinned_ca).await?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await
        .map_err(|_| crate::ssh_client::failure("Could not initialize HTTP over SSH."))?;
    let driver = HttpDriver(tokio::spawn(conn).abort_handle());
    let response = sender.send_request(request).await
        .map_err(|_| crate::ssh_client::failure("The gateway did not answer the SSH HTTP request."))?;
    Ok(SshResponse { response, _driver: driver })
}

pub(crate) async fn ssh_index(endpoint: &crate::ssh_client::Endpoint, url: &Url, pinned_ca: Option<&str>) -> Result<Option<String>> {
    let fetch = async {
        let path = crate::client::index_path(url);
        let url = http_base(url).join(&path).map_err(|_| crate::ssh_client::failure("The gateway's index address is invalid."))?;
        let mut response = Response::Ssh(ssh_request(endpoint, pinned_ca, "GET", &url, "text/html", None, None).await?);
        if !response.status().is_success() {
            return Ok(None);
        }
        let mut page = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if page.len() + chunk.len() > 4 * 1024 * 1024 {
                return Err(crate::ssh_client::failure("The gateway's index exceeded the response limit."));
            }
            page.extend_from_slice(&chunk);
        }
        Ok(crate::client::extract_session_token(&String::from_utf8_lossy(&page)))
    };
    tokio::time::timeout(Duration::from_secs(5), fetch).await
        .map_err(|_| HermesError::Timeout { method: "SSH dashboard index".into() })?
}

/// A failed answer as `Rpc { code: <HTTP status> }`, with the server's `detail` when it gave one.
/// Bearer auth failures (`401`/`503`) map to local copy so server `detail` is never echoed.
fn status_error(auth: &HttpAuth, status: reqwest::StatusCode, text: &str) -> HermesError {
    if let HttpAuth::Bearer(b) = auth {
        if status == reqwest::StatusCode::UNAUTHORIZED { return crate::native_auth::sign_in_required(b.gateway_name()); }
        if status == reqwest::StatusCode::SERVICE_UNAVAILABLE { return crate::native_auth::refresh_unavailable(); }
    }
    let detail = serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|v| v.get("detail").or_else(|| v.get("error")).map(crate::protocol::value_text))
        .unwrap_or_else(|| status.canonical_reason().unwrap_or("error").to_owned());
    HermesError::Rpc { code: i64::from(status.as_u16()), message: detail }
}

/// How long a download may wait for its next bytes. There is no limit on the whole download: a
/// large file over a slow link takes as long as it takes.
const DOWNLOAD_STALL_TIMEOUT: Duration = Duration::from_secs(60);

/// GET a file route (`/api/fs/download`) and write the body to `destination` on this Mac as it
/// arrives, so its size is not bounded by memory. The bytes go to a hidden file beside
/// `destination` first and replace it only once complete, so a failed download leaves no partial
/// file and keeps whatever was there. Answers the number of bytes written.
pub(crate) async fn download_to_file(
    target: &HttpTarget,
    path_and_query: &str,
    profile: Option<&str>,
    destination: &std::path::Path,
) -> Result<u64> {
    use tokio::io::AsyncWriteExt;

    let url = resolve(&target.base, path_and_query)?;
    let name = destination.file_name().ok_or_else(|| HermesError::InvalidConfig { message: "The download has no file name".into() })?;
    let partial = destination.with_file_name(format!(".{}.download", name.to_string_lossy()));
    let written = run_cancellable(target, async {
        let mut response = if let Some(p2p) = &target.p2p {
            let request = p2p.send_http("GET", &url, "*/*", None, false);
            Response::P2p(tokio::time::timeout(HTTP_TIMEOUT, request).await
                .map_err(|_| HermesError::Timeout { method: "P2P download".into() })??)
        } else if let Some(ssh) = &target.ssh {
            let auth = authorization(target, "GET", path_and_query, profile).await?;
            let request = ssh_request(ssh, target.pinned_ca_pem.as_deref(), "GET", &url, "*/*", auth, None);
            Response::Ssh(tokio::time::timeout(HTTP_TIMEOUT, request).await
                .map_err(|_| HermesError::Timeout { method: "SSH download".into() })??)
        } else {
            let client = crate::tls::http_client_builder(target.pinned_ca_pem.as_deref())?
                .connect_timeout(HTTP_TIMEOUT)
                .read_timeout(DOWNLOAD_STALL_TIMEOUT)
                .build().map_err(|e| req_err("HTTP request", e))?;
            Response::Direct(send_direct(target, "GET", path_and_query, profile, || client.get(url.clone())).await?)
        };
        let status = response.status();
        if !status.is_success() {
            // An error answer is a short JSON `detail`; read at most 64 KB of it.
            let mut raw = Vec::new();
            while let Some(chunk) = tokio::time::timeout(DOWNLOAD_STALL_TIMEOUT, response.chunk()).await
                    .map_err(|_| HermesError::Timeout { method: "download body".into() })?? {
                raw.extend_from_slice(&chunk);
                if raw.len() > 64 * 1024 {
                    break;
                }
            }
            return Err(status_error(&target.auth, status, &String::from_utf8_lossy(&raw)));
        }
        let local = |e: std::io::Error| HermesError::Unavailable { message: format!("Could not write {}: {e}", destination.display()) };
        // Read before the body: the hint shrinks as chunks are taken.
        let expected = response.content_length();
        let mut file = tokio::fs::File::create(&partial).await.map_err(local)?;
        let mut written: u64 = 0;
        while let Some(chunk) = tokio::time::timeout(DOWNLOAD_STALL_TIMEOUT, response.chunk()).await
                .map_err(|_| HermesError::Timeout { method: "download body".into() })?? {
            file.write_all(&chunk).await.map_err(local)?;
            written += chunk.len() as u64;
        }
        file.flush().await.map_err(local)?;
        file.sync_all().await.map_err(local)?;
        if expected.is_some_and(|n| n != written) {
            return Err(HermesError::Connection { message: "The download ended early".into() });
        }
        tokio::fs::rename(&partial, destination).await.map_err(local)?;
        Ok(written)
    })
    .await;
    if written.is_err() {
        let _ = tokio::fs::remove_file(&partial).await;
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_sits_beside_the_socket() {
        let base = |u: &str| http_base(&Url::parse(u).unwrap()).to_string();
        assert_eq!(base("ws://127.0.0.1:5/api/ws?token=x"), "http://127.0.0.1:5/");
        assert_eq!(base("wss://h.example/hermes/api/ws"), "https://h.example/hermes");
    }

    #[test]
    fn only_gateway_api_paths_resolve() {
        let base = Url::parse("https://h.example/hermes").unwrap();
        assert_eq!(resolve(&base, "/api/sessions/a%20b/messages?limit=5").unwrap().as_str(), "https://h.example/hermes/api/sessions/a%20b/messages?limit=5");
        assert!(resolve(&base, "https://evil.example/api/x").is_err());
        assert!(resolve(&base, "/other").is_err());
        assert!(resolve(&base, "/api/x?u=http://y").is_err());
        for escape in ["/api/../x", "/api/%2e%2e/x", "/api/%2E%2E/%2e%2e/x", "/api/./../admin"] {
            assert!(resolve(&base, escape).is_err(), "{escape} must stay under /api/");
        }
        let root = Url::parse("http://127.0.0.1:5/").unwrap();
        assert!(resolve(&root, "/api/%2e%2e/index.html").is_err());
        assert!(resolve(&root, "/api/sessions/a/messages").is_ok());
    }

    /// P1 #5: profile registry writes ride their own grants, minted for the profile the path names.
    #[test]
    fn profile_routes_pick_the_grant_upstream_redeems() {
        let grant = |m: &str, p: &str, profile: Option<&str>| {
            let (purpose, named) = native_grant(m, p, profile);
            (purpose, named.unwrap_or_default())
        };
        assert_eq!(grant("POST", "/api/profiles", None), ("native-profile-create", String::new()));
        assert_eq!(grant("GET", "/api/profiles", None), ("native-http", String::new()));
        assert_eq!(grant("PATCH", "/api/profiles/work", None), ("native-profile-registry", "work".into()));
        assert_eq!(grant("delete", "/api/profiles/ops%20x/", None), ("native-profile-registry", "ops x".into()));
        assert_eq!(grant("PUT", "/api/profiles/work/soul", None), ("native-http", "work".into()));
        assert_eq!(grant("GET", "/api/profiles/default/setup-command?x=1", Some("work")), ("native-http", "default".into()));
        // Collection routes keep the caller's profile; PATCH of `active` names a profile called `active`.
        assert_eq!(grant("GET", "/api/profiles/sessions/sidebar?recents_profile=work", Some("work")), ("native-http", "work".into()));
        assert_eq!(grant("POST", "/api/profiles/import", None), ("native-http", String::new()));
        assert_eq!(grant("PATCH", "/api/profiles/active", None), ("native-profile-registry", "active".into()));
        // Every other route is unchanged.
        assert_eq!(grant("DELETE", "/api/cron/jobs/j1?profile=work", Some("work")), ("native-http", "work".into()));
        assert_eq!(grant("GET", "/api/config", None), ("native-http", String::new()));
    }

    #[test]
    fn ids_are_one_segment() {
        assert_eq!(path_segment("a b/c").unwrap(), "a%20b%2Fc");
        assert!(path_segment("..").is_err());
        assert!(path_segment(".").is_err());
        assert!(path_segment("").is_err());
        assert_eq!(path_segment("..x").unwrap(), "..x");
    }

    #[tokio::test]
    async fn bearer_rest_timeout_reports_http_request() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let _accept = tokio::spawn(async move {
            let (_s, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let store = std::sync::Arc::new(crate::native_auth::EphemeralSessionStore::default());
        let mgr = crate::manager::MultiGatewayManager::in_memory_with_p2p_key_store(Some(store));
        let base = Url::parse(&format!("http://127.0.0.1:{port}")).unwrap();
        let (origin, path_prefix, pinned_ca_sha256) = crate::native_auth::session_target(&base, None);
        let session = crate::native_auth::StoredSession {
            v: 1, access_token: zeroize::Zeroizing::new("at".into()), refresh_token: zeroize::Zeroizing::new("rt".into()),
            expires_at: u64::MAX, refresh_after: u64::MAX, provider: "basic".into(), username: "admin".into(),
            origin, path_prefix, pinned_ca_sha256,
        };
        mgr.write_gateway_session("g1", &session).unwrap();
        let bearer = crate::native_auth::BearerAuth::for_connection(mgr, "g1".into(), "Lab".into(), base.clone(), None, std::sync::Weak::new(), 1);
        let target = HttpTarget { base, auth: HttpAuth::Bearer(bearer), pinned_ca_pem: None, ssh: None, p2p: None, cancel: tokio::sync::watch::channel(false).1 };
        let err = request_json_timed(&target, "GET", "/api/cron/jobs", None, None, 1024, Duration::from_millis(50)).await.unwrap_err();
        assert!(matches!(&err, HermesError::Timeout { method } if method == "HTTP request"), "got {err:?}");
    }
}
