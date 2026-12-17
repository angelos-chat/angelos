//! Which links a chat may offer to preview, and what the app can say about a P2P gateway's
//! dev-server forwarding before the gateway refuses a port.
//!
//! The hermes-p2p sidecar forwards a gateway-host loopback port when its allow list has it and
//! its hard denylist does not (`hermes-p2p/forward.mjs` `checkForwardPolicy`). The allow list is
//! `DEFAULT_FORWARD_PORTS` unless the gateway's owner set `P2P_FORWARD_PORTS`, which the app cannot
//! see; so the app only ever speaks of the *default* list. The denylist is never overridable, and
//! the sidecar also refuses ports below 1024, the gateway's API port and its own DHT ports.

use serde::{Deserialize, Serialize};
use url::Url;

use crate::models::GatewayConfig;
use crate::preview::{is_loopback_http_url, is_reserved_gateway_web_url};

/// `DEFAULT_FORWARD_PORTS` in `hermes-p2p/forward.mjs`, as inclusive ranges in its order.
/// Keep in sync with that file.
pub const P2P_DEFAULT_FORWARD_PORTS: &[(u16, u16)] = &[
    (1313, 1313),
    (3000, 3299),
    (4000, 4999),
    (5000, 5199),
    (5500, 5599),
    (6006, 6006),
    (7860, 7860),
    (8000, 8099),
    (8501, 8501),
    (8888, 8890),
];

/// `HARD_DENY_RANGES` in `hermes-p2p/forward.mjs`, verbatim and in its order. Always wins over
/// both the default list and `P2P_FORWARD_PORTS`. Keep in sync with that file.
pub const P2P_HARD_DENY_RANGES: &[(u16, u16)] = &[
    (1, 1023),
    (1080, 1080),
    (2375, 2376),
    (2379, 2380),
    (3306, 3306),
    (3389, 3389),
    (5432, 5432),
    (5900, 5909),
    (6000, 6005),
    (6007, 6009),
    (6379, 6379),
    (6443, 6443),
    (8642, 8646),
    (9119, 9120),
    (18434, 18434),
    (9200, 9200),
    (9222, 9229),
    (9300, 9300),
    (10250, 10250),
    (11211, 11211),
    (11434, 11434),
    (27017, 27017),
    (49737, 49737),
];

fn in_ranges(port: u16, ranges: &[(u16, u16)]) -> bool {
    ranges.iter().any(|&(lo, hi)| (lo..=hi).contains(&port))
}

/// Whether hermes-p2p refuses `port` whatever the gateway's `P2P_FORWARD_PORTS` says (the static
/// part of `isHardDeniedPort`; the API and DHT ports are the gateway's own and unknown here).
pub fn p2p_port_hard_denied(port: u16) -> bool {
    port < 1024 || in_ranges(port, P2P_HARD_DENY_RANGES)
}

/// Whether a P2P gateway on its default policy forwards `port`.
pub fn p2p_port_forwarded_by_default(port: u16) -> bool {
    !p2p_port_hard_denied(port) && in_ranges(port, P2P_DEFAULT_FORWARD_PORTS)
}

/// The default forwarded ports for people: `1313, 3000–3299, …, 8888–8890`.
#[uniffi::export]
pub fn p2p_default_forward_ports_label() -> String {
    P2P_DEFAULT_FORWARD_PORTS
        .iter()
        .map(|&(lo, hi)| if lo == hi { lo.to_string() } else { format!("{lo}–{hi}") })
        .collect::<Vec<_>>()
        .join(", ")
}

/// What a P2P gateway's refusal of `port` (`403 port_not_allowed`) tells the user.
pub fn p2p_port_refused_message(port: u16) -> String {
    let label = p2p_default_forward_ports_label();
    let advice = if p2p_port_hard_denied(port) {
        "hermes-p2p never forwards this port.".to_owned()
    } else {
        "Ask the gateway owner to add the port to P2P_FORWARD_PORTS.".to_owned()
    };
    format!(
        "Port {port} is not allowed by this gateway's P2P forwarding policy. \
         P2P gateways forward these ports by default: {label}. {advice}"
    )
}

/// Live forwarding policy fetched from a P2P gateway (`GET /_hermes-p2p/v1/forward/policy`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct P2pForwardPolicy {
    pub enabled: bool,
    pub allow_ranges: Vec<(u16, u16)>,
    pub ports_spec: Option<String>,
    pub hard_deny_ranges: Vec<(u16, u16)>,
}

impl P2pForwardPolicy {
    /// Whether this P2P gateway's live policy allows forwarding `port`.
    pub fn allows_port(&self, port: u16) -> bool {
        self.enabled
            && port >= 1024
            && !in_ranges(port, &self.hard_deny_ranges)
            && in_ranges(port, &self.allow_ranges)
    }

    /// Human-readable label of the gateway's allowed port ranges.
    pub fn allowed_ports_label(&self) -> String {
        if self.allow_ranges.is_empty() {
            return "none".to_owned();
        }
        self.allow_ranges
            .iter()
            .map(|&(lo, hi)| if lo == hi { lo.to_string() } else { format!("{lo}–{hi}") })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// User-facing refusal reason for `port` under this live policy.
    pub fn refused_message(&self, port: u16) -> String {
        if !self.enabled {
            return "Dev-server preview forwarding is disabled on this gateway (P2P_FORWARD=off).".to_owned();
        }
        let label = self.allowed_ports_label();
        let advice = if port < 1024 || in_ranges(port, &self.hard_deny_ranges) {
            "hermes-p2p never forwards this port."
        } else {
            "Ask the gateway owner to add the port to P2P_FORWARD_PORTS."
        };
        format!(
            "Port {port} is not allowed by this gateway's P2P forwarding policy. \
             This gateway forwards these ports: {label}. {advice}"
        )
    }
}

/// If `url` targets a loopback HTTP(S) port on a P2P gateway that cannot be forwarded (either
/// under the fetched live `policy`, or under the static hard-denylist when `policy` is unknown),
/// returns the user-facing refusal message. Non-loopback URLs and unparseable ports return `None`.
pub fn p2p_preview_port_disallowed_reason(
    url: &str,
    policy: Option<&P2pForwardPolicy>,
) -> Option<String> {
    if !is_loopback_http_url(url) {
        return None;
    }
    let port = Url::parse(url).ok().and_then(|u| u.port_or_known_default())?;
    if let Some(policy) = policy {
        (!policy.allows_port(port)).then(|| policy.refused_message(port))
    } else {
        p2p_port_hard_denied(port).then(|| p2p_port_refused_message(port))
    }
}

/// How a link found in a chat may be offered for preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PreviewLinkAccess {
    /// Offer it.
    Openable,
    /// A configured or discovered gateway's own API/dashboard port or origin: never offer it.
    GatewayReserved,
    /// A P2P gateway's loopback page on a port its default policy does not forward. Still
    /// offered, flagged: the gateway's owner may allow it.
    P2pNotForwardedByDefault { port: u16 },
    /// Not an `http(s)` page on the gateway host's loopback; the app treats it as it always did.
    NotLoopbackWeb,
}

/// How `url`, found in a chat on `gateway`, may be offered for preview. `all_gateways` and
/// `discovered_ports` are what web preview tabs already refuse (`is_reserved_gateway_web_url`).
#[uniffi::export]
pub fn preview_link_access(
    url: String,
    gateway: GatewayConfig,
    all_gateways: Vec<GatewayConfig>,
    discovered_ports: Vec<u16>,
) -> PreviewLinkAccess {
    let is_p2p = gateway.is_p2p();
    let mut gateways = all_gateways;
    if !gateways.iter().any(|g| g.id == gateway.id) {
        gateways.push(gateway);
    }
    if is_reserved_gateway_web_url(url.clone(), gateways, discovered_ports) {
        return PreviewLinkAccess::GatewayReserved;
    }
    if !is_loopback_http_url(&url) {
        return PreviewLinkAccess::NotLoopbackWeb;
    }
    let port = Url::parse(&url).ok().and_then(|u| u.port_or_known_default());
    match port {
        Some(port) if is_p2p && !p2p_port_forwarded_by_default(port) => {
            PreviewLinkAccess::P2pNotForwardedByDefault { port }
        }
        _ => PreviewLinkAccess::Openable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{MODE_P2P, MODE_REMOTE, MODE_SSH};

    fn gateway(id: &str, mode: &str, endpoint: &str) -> GatewayConfig {
        GatewayConfig {
            id: id.into(),
            name: id.into(),
            endpoint: endpoint.into(),
            auth_token: None,
            operator_name: "me".into(),
            is_active: true,
            mode: mode.into(),
            ssh_host: (mode == MODE_SSH).then(|| "box".into()),
            ssh_user: None,
            ssh_port: None,
            ssh_key_path: None,
            ssh_key_id: None,
            ssh_remote_port: None,
            credential_kind: "session_token".into(),
            runs_on_this_mac: false,
            has_auth_token: false,
            token_unreadable_reason: None,
            pinned_ca_pem: None,
            p2p_server_key: None,
            p2p_bootstrap: None,
            p2p_device_key_id: None,
            p2p_device_public_key: None,
            p2p_label: None,
            p2p_pending: false,
            p2p_invite_id: None,
            paused: false,
            auth_username: None,
        }
    }

    fn p2p() -> GatewayConfig {
        gateway("p2p", MODE_P2P, "ws://hermes-p2p.invalid/api/ws")
    }

    fn ssh() -> GatewayConfig {
        gateway("ssh", MODE_SSH, "ws://127.0.0.1/api/ws")
    }

    fn direct() -> GatewayConfig {
        gateway("direct", MODE_REMOTE, "wss://hermes.example.net/api/ws")
    }

    fn access(url: &str, gw: GatewayConfig, discovered: &[u16]) -> PreviewLinkAccess {
        preview_link_access(url.into(), gw.clone(), vec![gw], discovered.to_vec())
    }

    /// Parses `forward.mjs`'s port list syntax (`parsePortList`) for the pinning test.
    fn parse_spec(spec: &str) -> Vec<(u16, u16)> {
        spec.split(',')
            .map(|part| match part.split_once('-') {
                Some((lo, hi)) => (lo.parse().unwrap(), hi.parse().unwrap()),
                None => (part.parse().unwrap(), part.parse().unwrap()),
            })
            .collect()
    }

    #[test]
    fn tables_mirror_forward_mjs_verbatim() {
        // `export const DEFAULT_FORWARD_PORTS = '…'` in hermes-p2p/forward.mjs.
        let default_spec = "1313,3000-3299,4000-4999,5000-5199,5500-5599,6006,7860,8000-8099,8501,8888-8890";
        assert_eq!(P2P_DEFAULT_FORWARD_PORTS, parse_spec(default_spec).as_slice());
        // `export const HARD_DENY_RANGES = Object.freeze([…])` in hermes-p2p/forward.mjs.
        let hard_deny: &[[u16; 2]] = &[
            [1, 1023], [1080, 1080], [2375, 2376], [2379, 2380], [3306, 3306], [3389, 3389], [5432, 5432],
            [5900, 5909], [6000, 6005], [6007, 6009], [6379, 6379], [6443, 6443],
            [8642, 8646], [9119, 9120], [18434, 18434],
            [9200, 9200], [9222, 9229], [9300, 9300], [10250, 10250], [11211, 11211], [11434, 11434],
            [27017, 27017], [49737, 49737],
        ];
        let pinned: Vec<(u16, u16)> = hard_deny.iter().map(|&[lo, hi]| (lo, hi)).collect();
        assert_eq!(P2P_HARD_DENY_RANGES, pinned.as_slice());
    }

    #[test]
    fn default_ports_label_reads_as_ranges() {
        assert_eq!(
            p2p_default_forward_ports_label(),
            "1313, 3000–3299, 4000–4999, 5000–5199, 5500–5599, 6006, 7860, 8000–8099, 8501, 8888–8890"
        );
    }

    #[test]
    fn default_policy_edges() {
        // Vite's 5173 sits inside 5000–5199.
        for port in [1313, 3000, 3299, 5173, 5199, 6006, 8000, 8099, 8501, 8888, 8890] {
            assert!(p2p_port_forwarded_by_default(port), "{port} is a default");
        }
        for port in [80, 1023, 2999, 3300, 5432, 6005, 6007, 8100, 8642, 8891, 9000, 45319] {
            assert!(!p2p_port_forwarded_by_default(port), "{port} is not a default");
        }
        assert!(p2p_port_hard_denied(8642) && p2p_port_hard_denied(443) && !p2p_port_hard_denied(5173));
    }

    /// `$JOB/spec-vectors.md`.
    #[test]
    fn preview_link_access_vectors() {
        let cases: &[(&str, GatewayConfig, &[u16], PreviewLinkAccess)] = &[
            ("http://127.0.0.1:3000", p2p(), &[], PreviewLinkAccess::Openable),
            // forward.mjs's defaults include 5000–5199, so Vite's 5173 is forwarded.
            ("http://localhost:5173/", p2p(), &[], PreviewLinkAccess::Openable),
            ("http://localhost:9000/", p2p(), &[], PreviewLinkAccess::P2pNotForwardedByDefault { port: 9000 }),
            ("http://127.0.0.1:45319", p2p(), &[], PreviewLinkAccess::P2pNotForwardedByDefault { port: 45319 }),
            ("http://127.0.0.1:8642", p2p(), &[], PreviewLinkAccess::P2pNotForwardedByDefault { port: 8642 }),
            ("http://127.0.0.1:45319", p2p(), &[45319], PreviewLinkAccess::GatewayReserved),
            ("http://127.0.0.1:45319", ssh(), &[45319], PreviewLinkAccess::GatewayReserved),
            ("http://localhost:5173", ssh(), &[], PreviewLinkAccess::Openable),
            ("http://localhost:5173", direct(), &[], PreviewLinkAccess::Openable),
            ("https://example.com", p2p(), &[], PreviewLinkAccess::NotLoopbackWeb),
            ("https://example.com", direct(), &[], PreviewLinkAccess::NotLoopbackWeb),
        ];
        for (url, gw, discovered, want) in cases {
            assert_eq!(access(url, gw.clone(), discovered), *want, "{url} on {}", gw.mode);
        }
    }

    #[test]
    fn non_p2p_gateways_never_get_the_p2p_hint_and_reserved_wins() {
        // SSH's own remote API port (8642 by default) is reserved, not a P2P hint.
        assert_eq!(access("http://127.0.0.1:8642", ssh(), &[]), PreviewLinkAccess::GatewayReserved);
        assert_eq!(access("http://127.0.0.1:9999", direct(), &[]), PreviewLinkAccess::Openable);
        // Another configured gateway's reserved port is refused on this one too.
        let all = vec![p2p(), ssh()];
        assert_eq!(
            preview_link_access("http://127.0.0.1:8642".into(), p2p(), all, vec![]),
            PreviewLinkAccess::GatewayReserved
        );
        // The gateway itself counts even when the caller's list misses it.
        assert_eq!(
            preview_link_access("http://127.0.0.1:8642".into(), ssh(), vec![], vec![]),
            PreviewLinkAccess::GatewayReserved
        );
        assert_eq!(access("not a url", p2p(), &[]), PreviewLinkAccess::NotLoopbackWeb);
    }

    #[test]
    fn refusal_message_names_the_defaults_and_the_right_advice() {
        let label = p2p_default_forward_ports_label();
        let allowed_elsewhere = p2p_port_refused_message(5173);
        assert!(allowed_elsewhere.starts_with("Port 5173 is not allowed"));
        assert!(allowed_elsewhere.contains(&format!("P2P gateways forward these ports by default: {label}.")));
        assert!(allowed_elsewhere.ends_with("Ask the gateway owner to add the port to P2P_FORWARD_PORTS."));
        let never = p2p_port_refused_message(8642);
        assert!(never.contains(&label));
        assert!(never.ends_with("hermes-p2p never forwards this port."));
        assert!(!never.contains("add the port"));
    }

    #[test]
    fn live_policy_and_disallowed_reason_enforce_custom_and_hard_deny_ports() {
        let policy = P2pForwardPolicy {
            enabled: true,
            allow_ranges: vec![(3000, 3000), (5432, 5432), (7100, 7199)],
            ports_spec: Some("3000,5432,7100-7199".into()),
            hard_deny_ranges: P2P_HARD_DENY_RANGES.to_vec(),
        };
        assert!(policy.allows_port(3000));
        assert!(policy.allows_port(7150));
        assert!(!policy.allows_port(5173));
        assert!(!policy.allows_port(5432));
        assert!(!policy.allows_port(80));
        assert_eq!(policy.allowed_ports_label(), "3000, 5432, 7100–7199");

        // With live policy: allowed port -> None, unlisted port -> custom refusal, hard-denied -> never forwards.
        assert_eq!(p2p_preview_port_disallowed_reason("http://localhost:7150/app", Some(&policy)), None);
        let unlisted = p2p_preview_port_disallowed_reason("http://127.0.0.1:5173/", Some(&policy)).unwrap();
        assert!(unlisted.contains("Port 5173 is not allowed"));
        assert!(unlisted.contains("3000, 5432, 7100–7199"));
        assert!(unlisted.contains("P2P_FORWARD_PORTS"));
        let denied = p2p_preview_port_disallowed_reason("http://localhost:5432/", Some(&policy)).unwrap();
        assert!(denied.contains("hermes-p2p never forwards this port."));

        // Disabled policy rejects all loopback ports.
        let disabled = P2pForwardPolicy {
            enabled: false,
            allow_ranges: vec![],
            ports_spec: None,
            hard_deny_ranges: P2P_HARD_DENY_RANGES.to_vec(),
        };
        assert!(p2p_preview_port_disallowed_reason("http://localhost:3000/", Some(&disabled))
            .unwrap()
            .contains("disabled"));

        // Without live policy: only static hard-denied ports are rejected; default/custom ports are allowed.
        assert!(p2p_preview_port_disallowed_reason("http://localhost:5432/", None)
            .unwrap()
            .contains("hermes-p2p never forwards this port."));
        assert_eq!(p2p_preview_port_disallowed_reason("http://localhost:9000/", None), None);
        assert_eq!(p2p_preview_port_disallowed_reason("https://example.com/", Some(&disabled)), None);
    }
}
