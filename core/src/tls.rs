//! The TLS stack behind every gateway connection: the WebSocket dials (`connection.rs`,
//! `screen.rs`) and the REST client (`http.rs`).
//!
//! `tls-native` (the default; macOS and iOS) is the platform's native TLS, the Security framework
//! there (OpenSSL on Linux). Pinned CA PEM bundles are always decoded to DER in Rust and loaded via
//! `from_der` because `native_tls::Certificate::from_pem` panics on iOS.
//! `tls-rustls` (Android) is rustls with `rustls-platform-verifier`, so the operating system's
//! trust store and verifier decide, as they do for desktop. With both features on, rustls is used.
//! Nothing here is exported through UniFFI: the bindings are the same for either stack.

#[cfg(not(any(feature = "tls-native", feature = "tls-rustls")))]
compile_error!("hermes-core needs a TLS stack: enable the `tls-native` (default) or `tls-rustls` feature");

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use tokio_tungstenite::tungstenite;
use tokio_tungstenite::tungstenite::handshake::client::{Request, Response};
use futures_util::{Sink, Stream};
use tungstenite::Message;

use crate::error::{HermesError, Result};

pub(crate) trait ByteStream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin> ByteStream for T {}
pub(crate) type BoxedStream = Box<dyn ByteStream>;
pub(crate) trait WebSocketIo:
    Sink<Message, Error = tungstenite::Error> + Stream<Item = std::result::Result<Message, tungstenite::Error>> + Send + Unpin {}
impl<T> WebSocketIo for T where
    T: Sink<Message, Error = tungstenite::Error> + Stream<Item = std::result::Result<Message, tungstenite::Error>> + Send + Unpin {}
pub(crate) type WebSocket = Box<dyn WebSocketIo>;

/// A client builder with this build's TLS set-up and no redirects, for a client that needs its
/// own timeouts (a download); everything else shares `http_client`.
///
/// When `pinned_ca_pem` is non-empty, trusts that CA in addition to the platform verifier under
/// both `tls-rustls` and `tls-native`.
pub(crate) fn http_client_builder(pinned_ca_pem: Option<&str>) -> Result<reqwest::ClientBuilder> {
    let mut builder = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
    let pem = pinned_ca_pem.map(str::trim).filter(|s| !s.is_empty());
    #[cfg(feature = "tls-rustls")]
    {
        let config = match pem {
            Some(pem) => rustls_config_with_pinned_ca(pem)?,
            None => rustls_config()
                .map_err(|e| HermesError::Connection { message: format!("TLS set-up failed: {e}") })?,
        };
        builder = builder.use_preconfigured_tls(config.as_ref().clone());
    }
    #[cfg(not(feature = "tls-rustls"))]
    {
        if let Some(pem) = pem {
            for der in decode_pem_certificates_der(pem)? {
                let cert = reqwest::Certificate::from_der(&der).map_err(|e| {
                    HermesError::InvalidConfig {
                        message: format!("invalid pinned CA certificate: {e}"),
                    }
                })?;
                builder = builder.add_root_certificate(cert);
            }
        }
    }
    Ok(builder)
}

/// The REST client every request shares, so connections and the TLS set-up are reused. Requests
/// set their own time limit; redirects are never followed, so a request stays on the gateway's
/// own origin (`http::resolve`).
///
/// When `pinned_ca_pem` is `Some`, a dedicated client trusting that CA in addition to the
/// platform verifier is returned (and cached per PEM) under both `tls-rustls` and `tls-native`.
pub(crate) fn http_client(pinned_ca_pem: Option<&str>) -> Result<reqwest::Client> {
    if let Some(pem) = pinned_ca_pem.map(str::trim).filter(|s| !s.is_empty()) {
        static PINNED_CLIENTS: OnceLock<Mutex<HashMap<String, reqwest::Client>>> = OnceLock::new();
        let cache = PINNED_CLIENTS.get_or_init(|| Mutex::new(HashMap::new()));
        if let Some(client) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(pem).cloned() {
            return Ok(client);
        }
        let client = http_client_builder(Some(pem))?
            .build()
            .map_err(|e| HermesError::Connection { message: e.to_string() })?;
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        return Ok(guard.entry(pem.to_owned()).or_insert(client).clone());
    }

    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client.clone());
    }
    let client = http_client_builder(None)?.build().map_err(|e| HermesError::Connection { message: e.to_string() })?;
    // A racing first call may have built one too; they are equivalent and only one is kept.
    Ok(CLIENT.get_or_init(|| client).clone())
}

/// Open a WebSocket on TCP as before, or on an already-open SSH channel. The URL still
/// determines whether TLS is required, and uses the same certificate/hostname verification.
pub(crate) async fn connect_websocket_on(
    request: Request,
    pinned_ca_pem: Option<&str>,
    stream: Option<BoxedStream>,
) -> std::result::Result<(WebSocket, Response), tungstenite::Error> {
    let pem = pinned_ca_pem.map(str::trim).filter(|s| !s.is_empty());
    #[cfg(feature = "tls-rustls")]
    let connector = {
        let config = match pem {
            Some(pem) => rustls_config_with_pinned_ca(pem)
                .map_err(|e| tungstenite::Error::Tls(rustls::Error::General(e.to_string()).into()))?,
            None => rustls_config().map_err(|e| tungstenite::Error::Tls(e.into()))?,
        };
        Some(tokio_tungstenite::Connector::Rustls(config))
    };
    #[cfg(not(feature = "tls-rustls"))]
    let connector = match pem {
        Some(pem) => {
            let tls = native_tls_connector_with_pinned_ca(pem).map_err(|e| {
                tungstenite::Error::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    e.to_string(),
                ))
            })?;
            Some(tokio_tungstenite::Connector::NativeTls(tls))
        }
        None => None,
    };
    use tracing::instrument::WithSubscriber;
    // Tungstenite's trace log contains the full upgrade, including its credential.
    let (socket, response): (WebSocket, _) = if let Some(stream) = stream {
        let (socket, response) = tokio_tungstenite::client_async_tls_with_config(request, stream, None, connector)
            .with_subscriber(tracing::Dispatch::none()).await?;
        (Box::new(socket), response)
    } else {
        let (socket, response) = tokio_tungstenite::connect_async_tls_with_config(request, None, false, connector)
            .with_subscriber(tracing::Dispatch::none()).await?;
        (Box::new(socket), response)
    };
    Ok((socket, response))
}

pub(crate) async fn secure_stream(url: &url::Url, stream: BoxedStream, pinned_ca: Option<&str>) -> Result<BoxedStream> {
    if url.scheme() == "http" {
        return Ok(stream);
    }
    let error = || HermesError::Connection { message: "TLS verification or handshake over SSH failed.".into() };
    let host = url.host_str().ok_or_else(error)?.trim_matches(['[', ']']);
    let pem = pinned_ca.map(str::trim).filter(|s| !s.is_empty());
    #[cfg(feature = "tls-rustls")]
    {
        let config = match pem {
            Some(pem) => rustls_config_with_pinned_ca(pem)?,
            None => rustls_config().map_err(|_| error())?,
        };
        let name = rustls::pki_types::ServerName::try_from(host.to_owned()).map_err(|_| error())?;
        let stream = tokio_rustls::TlsConnector::from(config).connect(name, stream).await.map_err(|_| error())?;
        Ok(Box::new(stream))
    }
    #[cfg(not(feature = "tls-rustls"))]
    {
        let connector = match pem {
            Some(pem) => native_tls_connector_with_pinned_ca(pem)?,
            None => native_tls::TlsConnector::new().map_err(|_| error())?,
        };
        let stream = tokio_native_tls::TlsConnector::from(connector).connect(host, stream).await.map_err(|_| error())?;
        Ok(Box::new(stream))
    }
}

fn decode_pem_base64(input: &[u8]) -> Result<Vec<u8>> {
    if input.is_empty() || !input.len().is_multiple_of(4) {
        return Err(HermesError::InvalidConfig {
            message: "pinned CA PEM contains malformed base64 data".into(),
        });
    }
    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let bad_b64 = || HermesError::InvalidConfig {
        message: "pinned CA PEM contains malformed base64 data".into(),
    };
    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    for (idx, chunk) in input.chunks_exact(4).enumerate() {
        let last = (idx + 1) * 4 == input.len();
        let a = val(chunk[0]).ok_or_else(bad_b64)?;
        let b = val(chunk[1]).ok_or_else(bad_b64)?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] == b'=' {
            if !last || chunk[3] != b'=' {
                return Err(bad_b64());
            }
            break;
        }
        let c = val(chunk[2]).ok_or_else(bad_b64)?;
        out.push((b << 4) | (c >> 2));
        if chunk[3] == b'=' {
            if !last {
                return Err(bad_b64());
            }
            break;
        }
        let d = val(chunk[3]).ok_or_else(bad_b64)?;
        out.push((c << 6) | d);
    }
    if out.first() != Some(&0x30) {
        return Err(HermesError::InvalidConfig {
            message: "pinned CA PEM does not contain an ASN.1 DER certificate".into(),
        });
    }
    Ok(out)
}

fn parse_pem_marker<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    line.strip_prefix(prefix)?
        .strip_suffix("-----")
        .filter(|label| !label.is_empty() && label.trim() == *label && !label.contains("-----"))
}

/// Decode one or more PEM-encoded X.509 certificate blocks into raw DER bytes.
///
/// Handles multi-certificate bundles, CRLF or LF line endings, surrounding/internal ASCII
/// whitespace, free-text comments (even if they mention `"PRIVATE KEY"`), a missing trailing
/// newline, and non-certificate, non-private-key PEM blocks (such as `X509 CRL` or
/// `TRUSTED CERTIFICATE`, which are skipped just like the previous `tls-rustls`/`tls-native`
/// parsers). Rejects private-key PEM blocks, malformed/unterminated PEM framing, and invalid
/// base64 with `HermesError::InvalidConfig` (never panics).
pub(crate) fn decode_pem_certificates_der(pem: &str) -> Result<Vec<Vec<u8>>> {
    enum State {
        Outside,
        Certificate,
        Skipping { end_marker: String },
    }

    let pem = pem.strip_prefix('\u{feff}').unwrap_or(pem);
    let mut state = State::Outside;
    let mut body = Vec::new();
    let mut ders = Vec::new();

    for line in pem.lines() {
        let trimmed = line.trim();
        match &state {
            State::Outside => {
                if let Some(label) = parse_pem_marker(trimmed, "-----BEGIN ") {
                    if label.to_ascii_uppercase().contains("PRIVATE KEY") {
                        return Err(HermesError::InvalidConfig {
                            message: "pinned CA must be a certificate, not a private key".into(),
                        });
                    }
                    if label == "CERTIFICATE" {
                        state = State::Certificate;
                        body.clear();
                    } else {
                        state = State::Skipping {
                            end_marker: format!("-----END {label}-----"),
                        };
                    }
                } else if parse_pem_marker(trimmed, "-----END ").is_some() {
                    return Err(HermesError::InvalidConfig {
                        message: "pinned CA PEM contains an unexpected end marker".into(),
                    });
                } else if trimmed.contains("-----BEGIN ") || trimmed.contains("-----END ") {
                    return Err(HermesError::InvalidConfig {
                        message: "pinned CA PEM has malformed certificate boundaries".into(),
                    });
                }
            }
            State::Certificate => {
                if trimmed == "-----END CERTIFICATE-----" {
                    ders.push(decode_pem_base64(&body)?);
                    state = State::Outside;
                    body.clear();
                } else if trimmed.contains("-----BEGIN ") || trimmed.contains("-----END ") {
                    return Err(HermesError::InvalidConfig {
                        message: "pinned CA PEM has malformed certificate boundaries".into(),
                    });
                } else {
                    body.extend(trimmed.bytes().filter(|b| !b.is_ascii_whitespace()));
                }
            }
            State::Skipping { end_marker } => {
                if trimmed == end_marker {
                    state = State::Outside;
                } else if trimmed.contains("-----BEGIN ") || trimmed.contains("-----END ") {
                    return Err(HermesError::InvalidConfig {
                        message: "pinned CA PEM has malformed certificate boundaries".into(),
                    });
                }
            }
        }
    }

    match state {
        State::Outside => {}
        State::Certificate => {
            return Err(HermesError::InvalidConfig {
                message: "pinned CA PEM contains an unterminated certificate block".into(),
            });
        }
        State::Skipping { .. } => {
            return Err(HermesError::InvalidConfig {
                message: "pinned CA PEM contains an unterminated PEM block".into(),
            });
        }
    }
    if ders.is_empty() {
        return Err(HermesError::InvalidConfig {
            message: "pinned CA PEM contains no certificates".into(),
        });
    }
    Ok(ders)
}

#[cfg(not(feature = "tls-rustls"))]
pub(crate) fn parse_native_pinned_ca_certs(pem: &str) -> Result<Vec<native_tls::Certificate>> {
    let ders = decode_pem_certificates_der(pem)?;
    let mut certs = Vec::with_capacity(ders.len());
    for der in ders {
        let cert = native_tls::Certificate::from_der(&der).map_err(|e| {
            HermesError::InvalidConfig {
                message: format!("invalid pinned CA certificate: {e}"),
            }
        })?;
        certs.push(cert);
    }
    Ok(certs)
}

#[cfg(not(feature = "tls-rustls"))]
fn native_tls_connector_with_pinned_ca(pem: &str) -> Result<native_tls::TlsConnector> {
    let certs = parse_native_pinned_ca_certs(pem)?;
    let mut builder = native_tls::TlsConnector::builder();
    for cert in certs {
        builder.add_root_certificate(cert);
    }
    builder.build().map_err(|e| HermesError::Connection {
        message: format!("pinned CA TLS set-up failed: {e}"),
    })
}

/// Parse one or more PEM-encoded X.509 certificates and verify every certificate is parsable DER.
#[cfg(feature = "tls-rustls")]
pub(crate) fn parse_pinned_ca_certs(pem: &str) -> Result<Vec<rustls::pki_types::CertificateDer<'static>>> {
    use rustls::pki_types::CertificateDer;

    let ders = decode_pem_certificates_der(pem)?;
    let certs: Vec<CertificateDer<'static>> = ders.into_iter().map(CertificateDer::from).collect();
    let mut roots = rustls::RootCertStore::empty();
    for cert in &certs {
        roots.add(cert.clone()).map_err(|e| HermesError::InvalidConfig {
            message: format!("invalid pinned CA certificate: {e}"),
        })?;
    }
    Ok(certs)
}

#[cfg(feature = "tls-rustls")]
#[derive(Debug)]
struct PinnedPlusPlatformVerifier {
    pinned: std::sync::Arc<rustls::client::WebPkiServerVerifier>,
    platform: std::sync::Arc<rustls_platform_verifier::Verifier>,
}

#[cfg(feature = "tls-rustls")]
impl rustls::client::danger::ServerCertVerifier for PinnedPlusPlatformVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        intermediates: &[rustls::pki_types::CertificateDer<'_>],
        server_name: &rustls::pki_types::ServerName<'_>,
        ocsp_response: &[u8],
        now: rustls::pki_types::UnixTime,
    ) -> std::result::Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        match self.pinned.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now) {
            Ok(verified) => Ok(verified),
            Err(_) => self.platform.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.platform.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.platform.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.platform.supported_verify_schemes()
    }
}

#[cfg(feature = "tls-rustls")]
fn rustls_config_with_pinned_ca(pem: &str) -> Result<std::sync::Arc<rustls::ClientConfig>> {
    use std::sync::Arc;

    static CONFIGS: OnceLock<Mutex<HashMap<String, Arc<rustls::ClientConfig>>>> = OnceLock::new();
    let cache = CONFIGS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(config) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(pem).cloned() {
        return Ok(config);
    }

    let certs = parse_pinned_ca_certs(pem)?;
    let mut roots = rustls::RootCertStore::empty();
    let (added, _) = roots.add_parsable_certificates(certs);
    if added == 0 {
        return Err(HermesError::InvalidConfig {
            message: "pinned CA PEM contains no valid X.509 certificates".into(),
        });
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let pinned = rustls::client::WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .build()
        .map_err(|e| HermesError::Connection { message: format!("pinned CA verifier failed: {e}") })?;
    let platform = Arc::new(
        rustls_platform_verifier::Verifier::new(provider.clone())
            .map_err(|e| HermesError::Connection { message: format!("TLS set-up failed: {e}") })?,
    );
    let verifier = Arc::new(PinnedPlusPlatformVerifier { pinned, platform });
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| HermesError::Connection { message: format!("TLS set-up failed: {e}") })?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    let config = Arc::new(config);
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    Ok(guard.entry(pem.to_owned()).or_insert(config).clone())
}

/// One rustls configuration for the process: `ring` as the crypto provider, the platform
/// verifier, no ALPN (the sockets and REST both speak HTTP/1.1). Built on first use, which on
/// Android comes after `CoreTls.initialize` (below); a failure (on Linux: no system root
/// certificates) is not kept, so the next connection tries again.
#[cfg(feature = "tls-rustls")]
fn rustls_config() -> std::result::Result<std::sync::Arc<rustls::ClientConfig>, rustls::Error> {
    use std::sync::Arc;

    use rustls_platform_verifier::BuilderVerifierExt;

    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    if let Some(config) = CONFIG.get() {
        return Ok(config.clone());
    }
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()?
        .with_platform_verifier()?
        .with_no_client_auth();
    Ok(CONFIG.get_or_init(|| Arc::new(config)).clone())
}

/// The platform verifier asks Android's own certificate verifier through JNI, so it needs the JVM
/// and the application `Context` once, before the first connection. Not a UniFFI export, so the
/// bindings stay the same on every target and for both TLS stacks.
#[cfg(all(target_os = "android", feature = "tls-rustls"))]
mod android {
    use jni::objects::{JClass, JObject};
    use jni::JNIEnv;

    /// `tech.route.angelos.android.platform.CoreTls.initialize(context)`, called from
    /// `Application.onCreate`. A repeated call keeps the first set-up; a failure is thrown into the
    /// caller as an `IllegalStateException`.
    #[no_mangle]
    pub extern "system" fn Java_tech_route_angelos_android_platform_CoreTls_initialize(
        mut env: JNIEnv,
        _class: JClass,
        context: JObject,
    ) {
        if let Err(e) = rustls_platform_verifier::android::init_with_env(&mut env, context) {
            if !env.exception_check().unwrap_or(false) {
                let _ = env.throw_new("java/lang/IllegalStateException", format!("TLS set-up failed: {e}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_ca_pem_and_der(cn: &str) -> (String, Vec<u8>) {
        let mut params = rcgen::CertificateParams::default();
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        params.distinguished_name.push(rcgen::DnType::CommonName, cn);
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = params.self_signed(&key).unwrap();
        (cert.pem(), cert.der().to_vec())
    }

    fn validate_with_active_stack(pem: &str) -> Result<usize> {
        #[cfg(feature = "tls-rustls")]
        {
            let certs = parse_pinned_ca_certs(pem)?;
            let _ = http_client_builder(Some(pem))?;
            Ok(certs.len())
        }
        #[cfg(not(feature = "tls-rustls"))]
        {
            let certs = parse_native_pinned_ca_certs(pem)?;
            let _ = native_tls_connector_with_pinned_ca(pem)?;
            let _ = http_client_builder(Some(pem))?;
            Ok(certs.len())
        }
    }

    #[test]
    fn decode_multi_cert_bundle_with_whitespace_crlf_and_comments() {
        let (pem1, der1) = test_ca_pem_and_der("Hermes Test Root 1");
        let (pem2, der2) = test_ca_pem_and_der("Hermes Test Root 2");

        // Add BOM, comments, CRLF, leading/trailing spaces on boundaries, and spaces inside base64.
        let spaced_pem1 = pem1
            .lines()
            .map(|l| {
                if l.starts_with("-----") {
                    format!("  {l}  ")
                } else {
                    format!("  {l}\t ")
                }
            })
            .collect::<Vec<_>>()
            .join("\r\n");
        let bundle = format!("\u{feff}# First CA\r\n{spaced_pem1}\r\n\r\n# Second CA\r\n{pem2}");

        let ders = decode_pem_certificates_der(&bundle).unwrap();
        assert_eq!(ders, vec![der1, der2]);
        assert_eq!(validate_with_active_stack(&bundle).unwrap(), 2);
    }

    #[test]
    fn decode_accepts_missing_trailing_newline() {
        let (pem1, der1) = test_ca_pem_and_der("No Newline CA 1");
        let (pem2, der2) = test_ca_pem_and_der("No Newline CA 2");

        let single_no_nl = pem1.trim_end_matches(['\r', '\n']);
        assert!(!single_no_nl.ends_with('\n'));
        assert_eq!(decode_pem_certificates_der(single_no_nl).unwrap(), vec![der1.clone()]);
        assert_eq!(validate_with_active_stack(single_no_nl).unwrap(), 1);

        let bundle_no_nl = format!("{pem1}{}", pem2.trim_end_matches(['\r', '\n']));
        assert!(!bundle_no_nl.ends_with('\n'));
        assert_eq!(decode_pem_certificates_der(&bundle_no_nl).unwrap(), vec![der1, der2]);
        assert_eq!(validate_with_active_stack(&bundle_no_nl).unwrap(), 2);
    }

    #[test]
    fn decode_rejects_malformed_pem_without_panicking() {
        let (valid_pem, _) = test_ca_pem_and_der("Valid CA");
        let cases = [
            "",
            "   \r\n\t  ",
            "not a pem certificate at all",
            "-----BEGIN CERTIFICATE-----\nMIIBIjAN\n",
            "-----END CERTIFICATE-----\n",
            "-----BEGIN CERTIFICATE-----\n-----BEGIN CERTIFICATE-----\nMII=\n-----END CERTIFICATE-----\n",
            "-----BEGIN PUBLIC KEY-----\nMIIBIjAN\n-----END PUBLIC KEY-----\n",
            "-----BEGIN PRIVATE KEY-----\nMIIBIjAN\n-----END PRIVATE KEY-----\n",
            "junk -----BEGIN CERTIFICATE-----\nMII=\n-----END CERTIFICATE-----",
            "-----BEGIN CERTIFICATE-----MII=-----END CERTIFICATE-----",
            "-----BEGIN CERTIFICATE-----\n\n-----END CERTIFICATE-----",
        ];
        for bad in cases {
            let err = decode_pem_certificates_der(bad).unwrap_err();
            assert!(matches!(err, HermesError::InvalidConfig { .. }), "case {bad:?} -> {err:?}");
            assert!(matches!(validate_with_active_stack(bad), Err(HermesError::InvalidConfig { .. })));
        }

        // Valid cert followed by a private key must be rejected.
        let cert_plus_key = format!("{valid_pem}\n-----BEGIN PRIVATE KEY-----\nMII=\n-----END PRIVATE KEY-----\n");
        assert!(matches!(
            decode_pem_certificates_der(&cert_plus_key),
            Err(HermesError::InvalidConfig { .. })
        ));
    }

    #[test]
    fn decode_rejects_malformed_base64_and_invalid_der() {
        let (valid_pem, _) = test_ca_pem_and_der("Valid CA");
        let cases = [
            // Invalid characters.
            "-----BEGIN CERTIFICATE-----\nMII$!@#%\n-----END CERTIFICATE-----",
            // Length not divisible by 4.
            "-----BEGIN CERTIFICATE-----\nMII\n-----END CERTIFICATE-----",
            // Padding before final quartet.
            "-----BEGIN CERTIFICATE-----\nMII=AAAA\n-----END CERTIFICATE-----",
            // Single `=` in 3rd position with non-`=` in 4th position.
            "-----BEGIN CERTIFICATE-----\nMI=A\n-----END CERTIFICATE-----",
            // Valid base64, does not start with ASN.1 SEQUENCE tag 0x30.
            "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----",
            // Starts with 0x30 (SEQUENCE) but truncated/invalid X.509 DER.
            "-----BEGIN CERTIFICATE-----\nMIIBAQ==\n-----END CERTIFICATE-----",
        ];
        for bad in cases {
            assert!(
                matches!(validate_with_active_stack(bad), Err(HermesError::InvalidConfig { .. })),
                "expected InvalidConfig for {bad:?}"
            );
        }

        // Multi-cert bundle with a corrupt second certificate must fail instead of silently ignoring.
        let mixed = format!(
            "{valid_pem}\n-----BEGIN CERTIFICATE-----\nMIIBAQ==\n-----END CERTIFICATE-----"
        );
        assert!(matches!(
            validate_with_active_stack(&mixed),
            Err(HermesError::InvalidConfig { .. })
        ));
    }

    #[test]
    fn decode_skips_non_key_auxiliary_blocks_and_tolerates_private_key_comments() {
        let (pem1, der1) = test_ca_pem_and_der("Aux Bundle CA 1");
        let (pem2, der2) = test_ca_pem_and_der("Aux Bundle CA 2");

        // Bundle containing comments mentioning "PRIVATE KEY" plus X509 CRL and TRUSTED CERTIFICATE
        // auxiliary blocks alongside real CERTIFICATE blocks must be accepted cleanly.
        let bundle = format!(
            "# Public CA bundle — do not paste a PRIVATE KEY here\n\
             -----BEGIN TRUSTED CERTIFICATE-----\n\
             MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8A\n\
             -----END TRUSTED CERTIFICATE-----\n\
             {pem1}\n\
             # Revocation list (not a PRIVATE KEY)\n\
             -----BEGIN X509 CRL-----\n\
             MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8A\n\
             -----END X509 CRL-----\n\
             {pem2}"
        );

        let ders = decode_pem_certificates_der(&bundle).unwrap();
        assert_eq!(ders, vec![der1, der2]);
        assert_eq!(validate_with_active_stack(&bundle).unwrap(), 2);

        // Private-key PEM blocks alongside valid certs must still be rejected.
        for key_label in [
            "PRIVATE KEY",
            "RSA PRIVATE KEY",
            "EC PRIVATE KEY",
            "ENCRYPTED PRIVATE KEY",
            "OPENSSH PRIVATE KEY",
        ] {
            let with_key = format!(
                "{pem1}\n-----BEGIN {key_label}-----\nMII=\n-----END {key_label}-----\n"
            );
            assert!(
                matches!(
                    decode_pem_certificates_der(&with_key),
                    Err(HermesError::InvalidConfig { .. })
                ),
                "expected InvalidConfig for {key_label}"
            );
        }

        // Auxiliary blocks with no CERTIFICATE, unterminated auxiliary blocks, or mismatched END
        // markers must still be rejected without panicking.
        for bad in [
            "-----BEGIN X509 CRL-----\nMII=\n-----END X509 CRL-----\n".to_owned(),
            "-----BEGIN TRUSTED CERTIFICATE-----\nMII=\n-----END TRUSTED CERTIFICATE-----\n".to_owned(),
            format!("{pem1}\n-----BEGIN X509 CRL-----\nMII=\n"),
            format!("{pem1}\n-----BEGIN X509 CRL-----\nMII=\n-----END CERTIFICATE-----\n"),
            format!("{pem1}\n-----BEGIN X509 CRL-----\n-----BEGIN CERTIFICATE-----\nMII=\n-----END X509 CRL-----\n"),
            format!("{pem1}\n-----BEGIN CERTIFICATE -----\nMII=\n-----END CERTIFICATE-----\n"),
        ] {
            assert!(
                matches!(
                    decode_pem_certificates_der(&bad),
                    Err(HermesError::InvalidConfig { .. })
                ),
                "expected InvalidConfig for {bad:?}"
            );
        }
    }
}
