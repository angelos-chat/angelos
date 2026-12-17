//! Local loopback listener and HTTP/1.1 Upgrade client for forwarding gateway-host localhost
//! dev servers over an existing P2P route (Preview 2b, D2/D5).
//!
//! Wire protocol (`hermes-p2p` `v1.0.0-rc.6+`, `docs/protocol-v1.md` §2):
//! - Request: `GET /_hermes-p2p/v1/tcp/<port> HTTP/1.1` with `Host: hermes-p2p.invalid`,
//!   `Connection: Upgrade`, `Upgrade: hermes-p2p-tcp`, omitting `Origin`, `Sec-Fetch-Site`,
//!   `Content-Length`, and `Transfer-Encoding`, with zero pipelined bytes before `101`.
//! - Reply: `101 Switching Protocols` with `X-Hermes-P2P-Forward: 1`, followed by raw
//!   bidirectional TCP bytes (supporting HTTP/1.1 keep-alive and WebSocket/HMR).
//! - Compatibility: an unmarked `403` or `404` on an authenticated stream indicates an older
//!   `hermes-p2p` server (`<= rc.5`) and maps to the upgrade prompt.
//!
//! No `Host` header rewriting is performed: browsers send `Host: 127.0.0.1:<local_port>`.
//! Default Vite, Next.js, Django, Flask, and Go dev servers accept `127.0.0.1`; dev servers
//! configured with strict custom host allowlists must allow `127.0.0.1` (e.g., Vite `--host`
//! or `server.allowedHosts`).

use std::collections::{HashMap, HashSet};
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Weak};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};

use super::endpoint::P2pEndpoint;
use super::transport::{P2pDialError, P2pStream, P2pStreamKind};
use crate::connection::Connection;
use crate::error::{gateway_paused_error, HermesError, Result};
use crate::ssh_preview::{next_generation, SshPreview};

pub(crate) const FORWARD_PATH_PREFIX: &str = "/_hermes-p2p/v1/tcp";
pub(crate) const FORWARD_POLICY_PATH: &str = "/_hermes-p2p/v1/forward/policy";
pub(crate) const FORWARD_UPGRADE_PROTOCOL: &str = "hermes-p2p-tcp";
pub(crate) const FORWARD_MARKER_HEADER: &str = "x-hermes-p2p-forward";
pub(crate) const LEGACY_SERVER_TOO_OLD_MESSAGE: &str =
    "This gateway's P2P server is too old for dev-server preview; upgrade hermes-p2p";

const MAX_PEERS_PER_PREVIEW: usize = 12;
const FORWARD_OPEN_TIMEOUT: Duration = Duration::from_secs(20);
const FORWARD_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_FORWARD_RESP_HEAD_BYTES: usize = 16 * 1024;
const MAX_FORWARD_ERROR_BODY_BYTES: usize = 4 * 1024;
const MAX_POLICY_BODY_BYTES: usize = 64 * 1024;
const ERROR_BODY_READ_TIMEOUT: Duration = Duration::from_secs(2);

/// Stream wrapper preserving any raw TCP bytes received in the same chunk after `101\r\n\r\n`.
pub(crate) struct PrefixedStream<S> {
    inner: S,
    prefix: Vec<u8>,
    offset: usize,
}

impl<S> PrefixedStream<S> {
    fn new(inner: S, prefix: Vec<u8>) -> Self {
        Self { inner, prefix, offset: 0 }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for PrefixedStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.offset < self.prefix.len() {
            let remaining = &self.prefix[self.offset..];
            let n = remaining.len().min(buf.remaining());
            buf.put_slice(&remaining[..n]);
            self.offset += n;
            if self.offset >= self.prefix.len() {
                self.prefix.clear();
                self.offset = 0;
            }
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for PrefixedStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Format the exact HTTP/1.1 Upgrade request head for `port`.
/// Never includes `Origin`, `Sec-Fetch-Site`, `Content-Length`, `Transfer-Encoding`, or body bytes.
pub(crate) fn format_forward_upgrade_request(port: u16) -> String {
    format!(
        "GET {FORWARD_PATH_PREFIX}/{port} HTTP/1.1\r\n\
         Host: hermes-p2p.invalid\r\n\
         Connection: Upgrade\r\n\
         Upgrade: {FORWARD_UPGRADE_PROTOCOL}\r\n\
         \r\n"
    )
}

/// Map a non-101 HTTP reply on `/_hermes-p2p/v1/tcp/<port>` to a user-facing `HermesError`.
pub(crate) fn map_forward_error(
    status: u16,
    has_marker: bool,
    body: &[u8],
    port: u16,
) -> HermesError {
    if !has_marker && matches!(status, 403 | 404) {
        return HermesError::Unavailable {
            message: LEGACY_SERVER_TOO_OLD_MESSAGE.into(),
        };
    }
    if has_marker {
        let code = serde_json::from_slice::<serde_json::Value>(body)
            .ok()
            .and_then(|v| v.get("code").and_then(|c| c.as_str()).map(str::to_owned));
        let message = match code.as_deref() {
            Some("disabled") => {
                "Dev-server preview forwarding is disabled on this gateway (P2P_FORWARD=off)."
                    .into()
            }
            Some("port_not_allowed") => crate::preview_ports::p2p_port_refused_message(port),
            Some("forbidden") => {
                "This device is not authorized to forward ports on this gateway.".into()
            }
            Some("connect_refused") => {
                format!("Nothing is listening on localhost:{port} on the gateway host.")
            }
            Some("connect_timeout") => {
                format!("Timed out connecting to localhost:{port} on the gateway host.")
            }
            Some("busy") => {
                "Too many forwarded connections are open on this gateway; close a preview tab and try again."
                    .into()
            }
            Some("unavailable") => {
                "Gateway forwarding is temporarily unavailable; try again once the gateway is ready."
                    .into()
            }
            Some("bad_request") => {
                format!("The gateway rejected the preview forward request for port {port}.")
            }
            Some("method_not_allowed") => {
                "The gateway rejected the preview forward method.".into()
            }
            Some("upgrade_required") => {
                "The gateway required a P2P TCP upgrade for preview forwarding.".into()
            }
            _ => match status {
                403 => crate::preview_ports::p2p_port_refused_message(port),
                429 => "Too many forwarded connections are open on this gateway; close a preview tab and try again.".into(),
                502 => format!("Nothing is listening on localhost:{port} on the gateway host."),
                503 => "Gateway forwarding is temporarily unavailable; try again once the gateway is ready.".into(),
                504 => format!("Timed out connecting to localhost:{port} on the gateway host."),
                _ => format!("Gateway preview forwarding failed (HTTP {status})."),
            },
        };
        return HermesError::Unavailable { message };
    }
    HermesError::Unavailable {
        message: format!("Gateway preview forwarding failed (HTTP {status})."),
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Send the P2P TCP forward Upgrade request head and parse the server's reply before any
/// application bytes are sent. On `101 Switching Protocols`, returns the raw upgraded stream.
pub(crate) async fn upgrade_forward_stream<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    port: u16,
) -> Result<PrefixedStream<S>> {
    if port == 0 {
        return Err(HermesError::InvalidConfig {
            message: "Port 0 cannot be forwarded.".into(),
        });
    }
    let req = format_forward_upgrade_request(port);
    tokio::time::timeout(FORWARD_HANDSHAKE_TIMEOUT, async {
        stream.write_all(req.as_bytes()).await?;
        stream.flush().await
    })
    .await
    .map_err(|_| HermesError::Unavailable {
        message: format!("Timed out requesting preview forward for port {port}."),
    })?
    .map_err(|e| HermesError::Connection {
        message: format!("Could not send preview forward request: {e}"),
    })?;

    let mut raw = Vec::with_capacity(512);
    let mut chunk = [0u8; 1024];
    let head_end = tokio::time::timeout(FORWARD_HANDSHAKE_TIMEOUT, async {
        loop {
            if let Some(pos) = find_header_end(&raw) {
                return Ok(pos);
            }
            if raw.len() >= MAX_FORWARD_RESP_HEAD_BYTES {
                return Err(HermesError::Protocol {
                    message: "Preview forward response headers were too large.".into(),
                });
            }
            let n = stream.read(&mut chunk).await.map_err(|e| HermesError::Connection {
                message: format!("Failed reading preview forward response: {e}"),
            })?;
            if n == 0 {
                return Err(HermesError::Connection {
                    message: "The gateway closed the preview forward stream before replying."
                        .into(),
                });
            }
            let allowed = (MAX_FORWARD_RESP_HEAD_BYTES + 4).saturating_sub(raw.len());
            raw.extend_from_slice(&chunk[..n.min(allowed)]);
        }
    })
    .await
    .map_err(|_| HermesError::Unavailable {
        message: format!("Timed out waiting for gateway reply on port {port}."),
    })??;

    let head_bytes = &raw[..head_end];
    let mut trailing = raw[head_end + 4..].to_vec();
    let head_str = std::str::from_utf8(head_bytes).map_err(|_| HermesError::Protocol {
        message: "Gateway returned non-UTF-8 preview forward headers.".into(),
    })?;

    let mut lines = head_str.split("\r\n");
    let status_line = lines.next().ok_or_else(|| HermesError::Protocol {
        message: "Gateway returned an empty preview forward response.".into(),
    })?;
    let mut status_parts = status_line.split_whitespace();
    let version = status_parts.next().unwrap_or("");
    if !version.starts_with("HTTP/1.") {
        return Err(HermesError::Protocol {
            message: "Gateway returned an invalid HTTP preview forward response.".into(),
        });
    }
    let status: u16 = status_parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| HermesError::Protocol {
            message: "Gateway returned an invalid HTTP status in preview forward response.".into(),
        })?;

    let mut has_marker = false;
    let mut upgrade_ok = false;
    let mut conn_upgrade = false;
    let mut content_length: Option<usize> = None;

    for line in lines {
        let Some((name, val)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        let val = val.trim();
        if name.eq_ignore_ascii_case(FORWARD_MARKER_HEADER) {
            has_marker = val == "1";
        } else if name.eq_ignore_ascii_case("upgrade") {
            upgrade_ok = val.eq_ignore_ascii_case(FORWARD_UPGRADE_PROTOCOL);
        } else if name.eq_ignore_ascii_case("connection") {
            conn_upgrade = val
                .split(',')
                .any(|tok| tok.trim().eq_ignore_ascii_case("upgrade"));
        } else if name.eq_ignore_ascii_case("content-length") {
            content_length = val.parse::<usize>().ok();
        }
    }

    if status == 101 {
        if !has_marker || !upgrade_ok || !conn_upgrade {
            return Err(HermesError::Protocol {
                message: "The gateway returned an invalid preview forward upgrade response.".into(),
            });
        }
        return Ok(PrefixedStream::new(stream, trailing));
    }

    // Error response: read bounded JSON error body if not already fully buffered.
    let target_len = content_length
        .unwrap_or(MAX_FORWARD_ERROR_BODY_BYTES)
        .min(MAX_FORWARD_ERROR_BODY_BYTES);
    if trailing.len() < target_len {
        let _ = tokio::time::timeout(ERROR_BODY_READ_TIMEOUT, async {
            while trailing.len() < target_len {
                let want = (target_len - trailing.len()).min(chunk.len());
                match stream.read(&mut chunk[..want]).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => trailing.extend_from_slice(&chunk[..n]),
                }
            }
        })
        .await;
    } else if trailing.len() > MAX_FORWARD_ERROR_BODY_BYTES {
        trailing.truncate(MAX_FORWARD_ERROR_BODY_BYTES);
    }

    Err(map_forward_error(status, has_marker, &trailing, port))
}

struct Forward {
    task: JoinHandle<()>,
    local_port: u16,
    generation: u64,
    conn_gen: u64,
    leases: HashSet<String>,
}

impl Drop for Forward {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn stop(mut forward: Forward) {
    forward.task.abort();
    let _ = (&mut forward.task).await;
}

#[derive(Clone, Debug)]
pub(crate) enum CachedForwardPolicy {
    Known(crate::preview_ports::P2pForwardPolicy),
    Legacy,
}

pub(crate) struct P2pPreviewState {
    forwards: HashMap<u16, Forward>,
    ended_tx: watch::Sender<bool>,
    retire_epoch: u64,
}

impl Default for P2pPreviewState {
    fn default() -> Self {
        let (ended_tx, _) = watch::channel(false);
        Self {
            forwards: HashMap::new(),
            ended_tx,
            retire_epoch: 0,
        }
    }
}

impl P2pPreviewState {
    pub fn retire_all(&mut self) {
        self.retire_epoch = self.retire_epoch.wrapping_add(1);
        let _ = self.ended_tx.send(true);
        let (next_tx, _) = watch::channel(false);
        self.ended_tx = next_tx;
        self.forwards.clear();
    }
}

impl P2pEndpoint {
    pub(crate) fn cached_forward_policy(&self, conn_gen: u64) -> Option<CachedForwardPolicy> {
        let guard = self.forward_policy.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .filter(|(g, _)| *g == conn_gen)
            .map(|(_, pol)| pol.clone())
    }

    pub(crate) async fn fetch_forward_policy(
        self: &Arc<Self>,
        conn_gen: u64,
    ) -> Result<Option<crate::preview_ports::P2pForwardPolicy>> {
        match self.cached_forward_policy(conn_gen) {
            Some(CachedForwardPolicy::Known(policy)) => return Ok(Some(policy)),
            Some(CachedForwardPolicy::Legacy) => return Ok(None),
            None => {}
        }
        let url = url::Url::parse(&format!(
            "{}{}",
            super::endpoint::P2P_INTERNAL_HTTP_BASE.trim_end_matches('/'),
            FORWARD_POLICY_PATH
        ))
        .map_err(|e| HermesError::Protocol {
            message: format!("Invalid forward policy URL: {e}"),
        })?;
        let mut resp = self
            .send_http("GET", &url, "application/json", None, false)
            .await?;
        let status = resp.status().as_u16();
        let has_marker = resp
            .header(FORWARD_MARKER_HEADER)
            .is_some_and(|v| v.trim() == "1");
        if status == 200 && has_marker {
            let mut body = Vec::new();
            while let Some(chunk) = resp.chunk().await? {
                if body.len().saturating_add(chunk.len()) > MAX_POLICY_BODY_BYTES {
                    return Ok(None);
                }
                body.extend_from_slice(&chunk);
            }
            if let Ok(policy) =
                serde_json::from_slice::<crate::preview_ports::P2pForwardPolicy>(&body)
            {
                let mut guard = self.forward_policy.lock().unwrap_or_else(|e| e.into_inner());
                *guard = Some((conn_gen, CachedForwardPolicy::Known(policy.clone())));
                return Ok(Some(policy));
            }
            return Ok(None);
        }
        if matches!(status, 403 | 404 | 405) {
            let mut guard = self.forward_policy.lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some((conn_gen, CachedForwardPolicy::Legacy));
        }
        Ok(None)
    }

    pub(crate) async fn open_forward_stream(
        &self,
        port: u16,
    ) -> Result<PrefixedStream<P2pStream>> {
        let stream = self
            .open_p2p_stream(FORWARD_OPEN_TIMEOUT, P2pStreamKind::Forward)
            .await
            .map_err(P2pDialError::into_hermes_error)?;
        upgrade_forward_stream(stream, port).await
    }

    /// Acquire or share a loopback listener for `remote_port`, pinned to `conn_gen`.
    /// Runs a pre-flight upgraded stream before binding a new listener so capability, policy,
    /// and reachability failures surface as typed errors before any WebView loads.
    pub(crate) async fn forward_preview(
        self: &Arc<Self>,
        connection: &Connection,
        conn_gen: u64,
        remote_port: u16,
    ) -> Result<SshPreview> {
        if remote_port == 0 {
            return Err(HermesError::InvalidConfig {
                message: "Port 0 cannot be forwarded.".into(),
            });
        }
        if self
            .manager
            .check_pause_generation(&self.gateway_id, &self.pause_gen)
            .is_err()
        {
            return Err(gateway_paused_error());
        }
        if self.hub.is_suspended() {
            return Err(P2pDialError::suspended().into_hermes_error());
        }
        if !connection.is_open() || connection.transport_generation() != Some(conn_gen) {
            return Err(HermesError::NotConnected);
        }
        match self.cached_forward_policy(conn_gen) {
            Some(CachedForwardPolicy::Known(policy)) => {
                if !policy.allows_port(remote_port) {
                    return Err(HermesError::Unavailable {
                        message: policy.refused_message(remote_port),
                    });
                }
            }
            Some(CachedForwardPolicy::Legacy) | None => {
                if crate::preview_ports::p2p_port_hard_denied(remote_port) {
                    return Err(HermesError::Unavailable {
                        message: crate::preview_ports::p2p_port_refused_message(remote_port),
                    });
                }
            }
        }

        // Reuse an already-validated listener on this exact connection generation.
        let (start_epoch, mut ended_rx) = {
            let mut state = self.preview.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(forward) = state.forwards.get_mut(&remote_port) {
                if forward.conn_gen == conn_gen {
                    let lease_id = uuid::Uuid::new_v4().to_string();
                    forward.leases.insert(lease_id.clone());
                    return Ok(SshPreview {
                        local_port: forward.local_port,
                        remote_port,
                        generation: forward.generation,
                        lease_id,
                    });
                }
            }
            (state.retire_epoch, state.ended_tx.subscribe())
        };

        // Pre-flight stream validates capability, policy, and reachability before binding.
        let preflight = tokio::select! {
            biased;
            _ = self.manager.wait_for_pause(&self.gateway_id, &self.pause_gen) => {
                return Err(gateway_paused_error());
            }
            _ = ended_rx.changed() => {
                return Err(HermesError::NotConnected);
            }
            res = self.open_forward_stream(remote_port) => res?,
        };
        drop(preflight);

        // Re-verify pause, suspension, retire epoch, and connection generation after await.
        if self
            .manager
            .check_pause_generation(&self.gateway_id, &self.pause_gen)
            .is_err()
        {
            return Err(gateway_paused_error());
        }
        if self.hub.is_suspended() {
            return Err(P2pDialError::suspended().into_hermes_error());
        }

        let mut state = self.preview.lock().unwrap_or_else(|e| e.into_inner());
        if state.retire_epoch != start_epoch
            || !connection.is_open()
            || connection.transport_generation() != Some(conn_gen)
        {
            return Err(HermesError::NotConnected);
        }

        let ended_rx = state.ended_tx.subscribe();
        let forward = match state.forwards.entry(remote_port) {
            std::collections::hash_map::Entry::Occupied(entry) => {
                let fwd = entry.into_mut();
                if fwd.conn_gen != conn_gen {
                    return Err(HermesError::NotConnected);
                }
                fwd
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                let std_listener = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|_| {
                    HermesError::Connection {
                        message: "Could not bind the loopback preview listener.".into(),
                    }
                })?;
                std_listener.set_nonblocking(true)?;
                let local_port = std_listener.local_addr()?.port();
                let listener = TcpListener::from_std(std_listener)?;
                let task = tokio::spawn(run_p2p_forward(
                    listener,
                    Arc::downgrade(self),
                    ended_rx,
                    remote_port,
                ));
                entry.insert(Forward {
                    task,
                    local_port,
                    generation: next_generation(),
                    conn_gen,
                    leases: HashSet::new(),
                })
            }
        };

        let lease_id = uuid::Uuid::new_v4().to_string();
        forward.leases.insert(lease_id.clone());
        Ok(SshPreview {
            local_port: forward.local_port,
            remote_port,
            generation: forward.generation,
            lease_id,
        })
    }

    pub(crate) async fn release_preview(&self, preview: SshPreview) {
        let retired = {
            let mut state = self.preview.lock().unwrap_or_else(|e| e.into_inner());
            match state.forwards.get_mut(&preview.remote_port) {
                Some(forward) if forward.generation == preview.generation => {
                    forward.leases.remove(&preview.lease_id);
                    if forward.leases.is_empty() {
                        state.forwards.remove(&preview.remote_port)
                    } else {
                        None
                    }
                }
                _ => None,
            }
        };
        if let Some(forward) = retired {
            stop(forward).await;
        }
    }
}

async fn run_p2p_forward(
    listener: TcpListener,
    endpoint: Weak<P2pEndpoint>,
    mut ended: watch::Receiver<bool>,
    port: u16,
) {
    let mut peers = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = ended.changed() => return,
            _ = peers.join_next(), if !peers.is_empty() => {},
            accepted = listener.accept() => {
                let Ok((mut local, _)) = accepted else { return };
                if peers.len() >= MAX_PEERS_PER_PREVIEW {
                    continue;
                }
                let endpoint = endpoint.clone();
                let mut peer_ended = ended.clone();
                peers.spawn(async move {
                    let Some(ep) = endpoint.upgrade() else { return };
                    let opened = tokio::select! {
                        biased;
                        _ = peer_ended.changed() => return,
                        res = ep.open_forward_stream(port) => res,
                    };
                    drop(ep);
                    let Ok(mut remote) = opened else { return };
                    let _ = tokio::select! {
                        biased;
                        _ = peer_ended.changed() => {},
                        _ = tokio::io::copy_bidirectional(&mut local, &mut remote) => {},
                    };
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn upgrade_sends_exact_head_with_no_pipelining_and_preserves_trailing_bytes() {
        let (client, mut server) = tokio::io::duplex(4096);
        let server_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            let mut tmp = [0u8; 256];
            loop {
                let n = server.read(&mut tmp).await.unwrap();
                assert!(n > 0, "client closed before request head");
                buf.extend_from_slice(&tmp[..n]);
                if find_header_end(&buf).is_some() {
                    break;
                }
            }
            let req = std::str::from_utf8(&buf).unwrap().to_owned();
            assert_eq!(
                req,
                "GET /_hermes-p2p/v1/tcp/5173 HTTP/1.1\r\n\
                 Host: hermes-p2p.invalid\r\n\
                 Connection: Upgrade\r\n\
                 Upgrade: hermes-p2p-tcp\r\n\
                 \r\n"
            );
            assert!(!req.to_ascii_lowercase().contains("origin:"));
            assert!(!req.to_ascii_lowercase().contains("sec-fetch-site:"));
            assert!(!req.to_ascii_lowercase().contains("content-length:"));
            assert!(!req.to_ascii_lowercase().contains("transfer-encoding:"));

            // Reply 101 + immediate raw upstream bytes in the same write!
            server
                .write_all(
                    b"HTTP/1.1 101 Switching Protocols\r\n\
                      Connection: Upgrade\r\n\
                      Upgrade: hermes-p2p-tcp\r\n\
                      X-Hermes-P2P-Forward: 1\r\n\
                      \r\n\
                      EARLY-BANNER",
                )
                .await
                .unwrap();

            let mut echo = [0u8; 4];
            server.read_exact(&mut echo).await.unwrap();
            assert_eq!(&echo, b"PING");
            server.write_all(b"PONG").await.unwrap();
            server.shutdown().await.unwrap();
        });

        let mut upgraded = upgrade_forward_stream(client, 5173).await.unwrap();
        let mut banner = [0u8; 12];
        upgraded.read_exact(&mut banner).await.unwrap();
        assert_eq!(&banner, b"EARLY-BANNER");
        upgraded.write_all(b"PING").await.unwrap();
        upgraded.flush().await.unwrap();
        let mut pong = [0u8; 4];
        upgraded.read_exact(&mut pong).await.unwrap();
        assert_eq!(&pong, b"PONG");
        server_task.await.unwrap();
    }

    #[tokio::test]
    async fn unmarked_403_and_404_map_to_legacy_server_too_old_message() {
        for reply in [
            "HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain\r\nContent-Length: 10\r\nConnection: close\r\n\r\nForbidden\n",
            "HTTP/1.1 404 Not Found\r\nContent-Type: text/plain\r\nContent-Length: 10\r\nConnection: close\r\n\r\nNot Found\n",
        ] {
            let (client, mut server) = tokio::io::duplex(2048);
            tokio::spawn(async move {
                let mut sink = [0u8; 256];
                let _ = server.read(&mut sink).await;
                let _ = server.write_all(reply.as_bytes()).await;
                let _ = server.shutdown().await;
            });
            let err = upgrade_forward_stream(client, 5173).await.err().unwrap();
            assert_eq!(err.to_string(), LEGACY_SERVER_TOO_OLD_MESSAGE);
        }
    }

    #[tokio::test]
    async fn marked_json_error_codes_map_to_distinct_user_messages() {
        let cases = [
            (403, "disabled", "disabled"),
            (403, "port_not_allowed", "Port 5173 is not allowed"),
            (403, "port_not_allowed", "P2P gateways forward these ports by default: 1313, 3000–3299,"),
            (403, "port_not_allowed", "Ask the gateway owner to add the port to P2P_FORWARD_PORTS."),
            (403, "not_a_known_code", "P2P gateways forward these ports by default:"),
            (403, "forbidden", "not authorized"),
            (502, "connect_refused", "Nothing is listening on localhost:5173"),
            (504, "connect_timeout", "Timed out connecting to localhost:5173"),
            (429, "busy", "Too many forwarded connections"),
            (503, "unavailable", "temporarily unavailable"),
            (400, "bad_request", "rejected the preview forward request"),
            (405, "method_not_allowed", "rejected the preview forward method"),
            (426, "upgrade_required", "TCP upgrade"),
        ];
        for (status, code, needle) in cases {
            let body = format!("{{\"code\":\"{code}\"}}\n");
            let reply = format!(
                "HTTP/1.1 {status} Error\r\n\
                 X-Hermes-P2P-Forward: 1\r\n\
                 Content-Type: application/json; charset=utf-8\r\n\
                 Content-Length: {}\r\n\
                 Connection: close\r\n\
                 \r\n\
                 {body}",
                body.len()
            );
            let (client, mut server) = tokio::io::duplex(2048);
            tokio::spawn(async move {
                let mut sink = [0u8; 256];
                let _ = server.read(&mut sink).await;
                let _ = server.write_all(reply.as_bytes()).await;
                let _ = server.shutdown().await;
            });
            let err = upgrade_forward_stream(client, 5173).await.err().unwrap();
            assert!(
                err.to_string().contains(needle),
                "code={code} gave unexpected message: {err}"
            );
            assert_ne!(
                err.to_string(),
                LEGACY_SERVER_TOO_OLD_MESSAGE,
                "marked {status} {code} must never look like legacy server"
            );
        }
    }

    #[tokio::test]
    async fn port_zero_is_rejected_without_writing_to_stream() {
        let (client, _server) = tokio::io::duplex(256);
        let err = upgrade_forward_stream(client, 0).await.err().unwrap();
        assert!(matches!(err, HermesError::InvalidConfig { .. }));
    }
}
