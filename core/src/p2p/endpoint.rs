//! Per-gateway P2P endpoint: device seed loading, stream opening, and HTTP/1.1 keep-alive
//! connection pooling over `P2pStream` (N3).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use url::Url;
use zeroize::Zeroizing;

use super::crypto::hex_encode;
use super::transport::{P2pDialError, P2pDialErrorKind, P2pHub, P2pStream, P2pStreamKind};
use crate::error::{HermesError, Result};
use crate::manager::{MultiGatewayManager, PauseToken};
use crate::tls::BoxedStream;

/// Virtual internal URL for P2P gateways — never touches DNS or direct networking.
pub const P2P_INTERNAL_WS_URL: &str = "ws://hermes-p2p.invalid/api/ws";
pub const P2P_INTERNAL_HTTP_BASE: &str = "http://hermes-p2p.invalid/";

const MAX_IDLE_HTTP_CONNS: usize = 4;
const IDLE_HTTP_TTL: Duration = Duration::from_secs(60);
const HTTP_OPEN_TIMEOUT: Duration = Duration::from_secs(45);

struct PooledHttpConn {
    generation: u64,
    sender: http1::SendRequest<Full<Bytes>>,
    driver: tokio::task::AbortHandle,
    last_used: Instant,
}

impl PooledHttpConn {
    fn abort(self) {
        self.driver.abort();
    }
}

/// Per-gateway P2P endpoint stored on `HttpTarget` and used by `connection.rs`, `http.rs`,
/// and `screen.rs`. Never falls back to direct networking.
pub(crate) struct P2pEndpoint {
    pub gateway_id: String,
    pub server_key: String,
    pub device_key_id: String,
    pub bootstrap: Option<Vec<String>>,
    pub hub: Arc<P2pHub>,
    pub manager: Arc<MultiGatewayManager>,
    pub pause_gen: PauseToken,
    pub gw_epoch: u64,
    idle: Mutex<VecDeque<PooledHttpConn>>,
    pub(crate) preview: Mutex<super::preview::P2pPreviewState>,
    pub(crate) forward_policy: Mutex<Option<(u64, super::preview::CachedForwardPolicy)>>,
}

impl P2pEndpoint {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        gateway_id: String,
        server_key: String,
        device_key_id: String,
        bootstrap: Option<Vec<String>>,
        hub: Arc<P2pHub>,
        manager: Arc<MultiGatewayManager>,
        pause_gen: PauseToken,
        gw_epoch: u64,
    ) -> Arc<Self> {
        Arc::new(Self {
            gateway_id,
            server_key,
            device_key_id,
            bootstrap,
            hub,
            manager,
            pause_gen,
            gw_epoch,
            idle: Mutex::new(VecDeque::new()),
            preview: Mutex::new(super::preview::P2pPreviewState::default()),
            forward_policy: Mutex::new(None),
        })
    }

    async fn load_device_seed_hex(&self) -> std::result::Result<Zeroizing<String>, P2pDialError> {
        let manager = self.manager.clone();
        let key_id = self.device_key_id.clone();
        let seed = tokio::task::spawn_blocking(move || manager.read_p2p_device_seed(&key_id))
            .await
            .map_err(|e| P2pDialError::new(P2pDialErrorKind::DhtUnavailable, format!("P2P device key read task failed: {e}"), Some("KEY_READ_TASK_FAILED")))?
            .map_err(|e| P2pDialError::new(P2pDialErrorKind::Fatal, format!("Could not read P2P device key: {e}"), Some("UNREADABLE_DEVICE_KEY")))?
            .ok_or_else(|| P2pDialError::new(
                P2pDialErrorKind::Fatal,
                "P2P device key is missing from this device's key store. Remove this gateway and pair again with a new invite.",
                Some("MISSING_DEVICE_KEY"),
            ))?;
        Ok(Zeroizing::new(hex_encode(&seed[..])))
    }

    /// Open a raw HyperDHT stream to the server using this gateway's persisted device keypair.
    pub async fn open_p2p_stream(&self, timeout: Duration, kind: P2pStreamKind) -> std::result::Result<P2pStream, P2pDialError> {
        let paused_err = || {
            P2pDialError::new(
                P2pDialErrorKind::Fatal,
                "Gateway is paused.",
                Some("GATEWAY_PAUSED"),
            )
        };
        if self.manager.check_pause_generation(&self.gateway_id, &self.pause_gen).is_err() {
            return Err(paused_err());
        }
        let seed_hex = self.load_device_seed_hex().await?;
        if self.manager.check_pause_generation(&self.gateway_id, &self.pause_gen).is_err() {
            return Err(paused_err());
        }
        let focused = self.manager.active_gateway_id().as_deref() == Some(self.gateway_id.as_str());
        let stream = match self
            .hub
            .open_stream_with_kind_at_epoch(
                &self.gateway_id,
                &self.server_key,
                &seed_hex,
                self.bootstrap.as_deref(),
                timeout,
                false,
                focused,
                kind,
                Some(self.gw_epoch),
            )
            .await
        {
            Ok(s) => s,
            Err(e) => {
                if self.manager.check_pause_generation(&self.gateway_id, &self.pause_gen).is_err() {
                    return Err(paused_err());
                }
                return Err(e);
            }
        };
        if self.manager.check_pause_generation(&self.gateway_id, &self.pause_gen).is_err() {
            // Only reset this attempt's stream; never issue a gateway-wide `close_gateway` that
            // could tear down a newer resumed attempt (`gw_epoch` already fenced the worklet).
            drop(stream);
            return Err(paused_err());
        }
        Ok(stream)
    }

    /// Open a `BoxedStream` for WebSocket upgrades (`connection.rs`, `screen.rs`).
    pub async fn open_boxed_stream(&self, timeout: Duration) -> std::result::Result<BoxedStream, P2pDialError> {
        let stream = self.open_p2p_stream(timeout, P2pStreamKind::Ws).await?;
        Ok(Box::new(stream))
    }

    fn take_idle(&self) -> Option<PooledHttpConn> {
        let current_gen = self.hub.current_generation();
        let now = Instant::now();
        let mut pool = self.idle.lock().unwrap_or_else(|e| e.into_inner());
        while let Some(conn) = pool.pop_front() {
            if conn.generation != current_gen
                || now.duration_since(conn.last_used) > IDLE_HTTP_TTL
                || conn.sender.is_closed()
            {
                conn.abort();
                continue;
            }
            return Some(conn);
        }
        None
    }

    fn return_idle(&self, mut conn: PooledHttpConn) {
        let current_gen = self.hub.current_generation();
        if conn.generation != current_gen || conn.sender.is_closed() {
            conn.abort();
            return;
        }
        conn.last_used = Instant::now();
        let mut pool = self.idle.lock().unwrap_or_else(|e| e.into_inner());
        while pool.len() >= MAX_IDLE_HTTP_CONNS {
            if let Some(old) = pool.pop_front() {
                old.abort();
            }
        }
        pool.push_back(conn);
    }

    /// Drop all idle pooled HTTP streams without sending another `close_gateway` frame.
    pub fn clear_idle(&self) {
        let mut pool = self.idle.lock().unwrap_or_else(|e| e.into_inner());
        while let Some(conn) = pool.pop_front() {
            conn.abort();
        }
    }

    /// Close all active local preview forward listeners and abort in-flight TCP copy tasks.
    pub fn retire_previews(&self) {
        *self.forward_policy.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.preview
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retire_all();
    }

    /// Send one HTTP/1.1 request over P2P, reusing a keep-alive stream when `keep_alive` is true.
    pub async fn send_http(
        self: &Arc<Self>,
        method: &str,
        url: &Url,
        accept: &str,
        body: Option<Vec<u8>>,
        keep_alive: bool,
    ) -> Result<P2pHttpResponse> {
        let path = &url[url::Position::BeforePath..url::Position::AfterQuery];
        let build_req = |body_bytes: Bytes| -> Result<hyper::Request<Full<Bytes>>> {
            let mut builder = hyper::Request::builder()
                .method(method)
                .uri(path)
                .header("Host", "hermes-p2p.invalid")
                .header("Accept", accept)
                .header("Connection", if keep_alive { "keep-alive" } else { "close" });
            if body.is_some() {
                builder = builder.header("Content-Type", "application/json");
            }
            builder
                .body(Full::new(body_bytes))
                .map_err(|_| HermesError::Connection {
                    message: "Could not build the P2P HTTP request.".into(),
                })
        };

        let payload = Bytes::from(body.clone().unwrap_or_default());

        // Try reusing an idle keep-alive stream first.
        if keep_alive {
            while let Some(mut pooled) = self.take_idle() {
                if pooled.sender.ready().await.is_err() {
                    pooled.abort();
                    continue;
                }
                let req = build_req(payload.clone())?;
                match pooled.sender.try_send_request(req).await {
                    Ok(response) => {
                        let wants_close = response_wants_close(&response);
                        return Ok(P2pHttpResponse::new(
                            response,
                            pooled,
                            self.clone(),
                            keep_alive && !wants_close,
                        ));
                    }
                    Err(try_err) if try_err.message().is_some() => {
                        // Hyper recovered the unsent request before writing it to the wire; safe
                        // to retry on a fresh stream even for non-idempotent methods like POST.
                        pooled.abort();
                        continue;
                    }
                    Err(try_err) => {
                        let e = try_err.into_error();
                        pooled.abort();
                        if is_safe_retry_method(method)
                            && (e.is_closed() || e.is_incomplete_message())
                        {
                            // Safe method on a stale idle connection: retry on a fresh P2P stream.
                            continue;
                        }
                        return Err(HermesError::Connection {
                            message: format!("P2P HTTP request failed: {e}"),
                        });
                    }
                }
            }
        }

        // Open a fresh P2P stream and perform HTTP/1.1 handshake.
        let stream = self
            .open_p2p_stream(HTTP_OPEN_TIMEOUT, P2pStreamKind::Http)
            .await
            .map_err(|e| e.into_hermes_error())?;
        let generation = stream.generation();
        let (mut sender, conn) = http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|e| HermesError::Connection {
                message: format!("Could not initialize HTTP over P2P: {e}"),
            })?;
        let driver = tokio::spawn(conn).abort_handle();
        let req = build_req(payload)?;
        let response = match sender.send_request(req).await {
            Ok(resp) => resp,
            Err(e) => {
                driver.abort();
                return Err(HermesError::Connection {
                    message: format!("The gateway did not answer the P2P HTTP request: {e}"),
                });
            }
        };
        let wants_close = response_wants_close(&response);
        let pooled = PooledHttpConn {
            generation,
            sender,
            driver,
            last_used: Instant::now(),
        };
        Ok(P2pHttpResponse::new(
            response,
            pooled,
            self.clone(),
            keep_alive && !wants_close,
        ))
    }
}

impl Drop for P2pEndpoint {
    fn drop(&mut self) {
        self.retire_previews();
        let mut pool = self.idle.lock().unwrap_or_else(|e| e.into_inner());
        while let Some(conn) = pool.pop_front() {
            conn.abort();
        }
    }
}

fn is_safe_retry_method(method: &str) -> bool {
    method.eq_ignore_ascii_case("GET")
        || method.eq_ignore_ascii_case("HEAD")
        || method.eq_ignore_ascii_case("OPTIONS")
}

fn response_wants_close(resp: &hyper::Response<hyper::body::Incoming>) -> bool {
    if resp.version() == hyper::Version::HTTP_10 {
        return true;
    }
    resp.headers()
        .get_all(hyper::header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|s| s.split(',').any(|tok| tok.trim().eq_ignore_ascii_case("close")))
}

/// An in-flight HTTP/1.1 response over a `P2pStream`. When the body is drained cleanly and
/// `reusable` is true, the underlying `SendRequest` is returned to `P2pEndpoint`'s idle pool;
/// if dropped early or errored, the driver is aborted cleanly.
pub(crate) struct P2pHttpResponse {
    response: hyper::Response<hyper::body::Incoming>,
    conn: Option<PooledHttpConn>,
    endpoint: Arc<P2pEndpoint>,
    reusable: bool,
}

impl P2pHttpResponse {
    fn new(
        response: hyper::Response<hyper::body::Incoming>,
        conn: PooledHttpConn,
        endpoint: Arc<P2pEndpoint>,
        reusable: bool,
    ) -> Self {
        Self {
            response,
            conn: Some(conn),
            endpoint,
            reusable,
        }
    }

    pub fn status(&self) -> reqwest::StatusCode {
        self.response.status()
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.response.headers().get(name).and_then(|v| v.to_str().ok())
    }

    pub fn content_length(&self) -> Option<u64> {
        use hyper::body::Body;
        self.response.body().size_hint().exact()
    }

    pub async fn chunk(&mut self) -> Result<Option<Bytes>> {
        while let Some(frame) = self.response.body_mut().frame().await {
            let frame = frame.map_err(|_| {
                self.reusable = false;
                if let Some(c) = self.conn.take() {
                    c.abort();
                }
                HermesError::Connection {
                    message: "The P2P HTTP response ended early.".into(),
                }
            })?;
            if let Ok(data) = frame.into_data() {
                return Ok(Some(data));
            }
        }
        // Body fully drained: return keep-alive connection to the pool if reusable.
        if self.reusable {
            if let Some(conn) = self.conn.take() {
                self.endpoint.return_idle(conn);
            }
        } else if let Some(conn) = self.conn.take() {
            conn.abort();
        }
        Ok(None)
    }
}

impl Drop for P2pHttpResponse {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            conn.abort();
        }
    }
}
