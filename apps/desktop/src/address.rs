//! A Direct gateway's address, as the connection spec shared with iOS and Android has it: people
//! type the host, and the WebSocket scheme and API path wait under Advanced. What is saved is still
//! a full `ws://` or `wss://` URL, so nothing stored changes.
//!
//! Plain Rust (no GPUI): `rustc --test` or `portable/` runs the spec's vectors on any machine.

use std::net::{Ipv4Addr, Ipv6Addr};

/// The API path a gateway serves its socket on, unless told otherwise.
pub const DEFAULT_PATH: &str = "/api/ws";

/// An address as typed: its host and port, its path, and the scheme it named, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    /// `Some(true)` for `wss://` or `https://`, `Some(false)` for `ws://` or `http://`, `None`
    /// when no scheme was typed.
    pub secure: Option<bool>,
    pub host_port: String,
    /// Always starts with `/`; `?query` included.
    pub path: String,
    /// The input named a path or a query itself (otherwise `path` is the default).
    pub has_path: bool,
}

impl Address {
    /// A saved scheme counts as chosen only where it differs from the host default.
    pub fn saved_secure_override(&self) -> Option<bool> {
        self.secure
            .filter(|&secure| secure != default_secure(&self.host_port))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddressError {
    /// A scheme other than `ws`, `wss`, `http` or `https`.
    Scheme(String),
    /// A user name or password in the address.
    UserInfo,
}

/// Reads what was typed into the Address field: a host, `host:port`, either with a path, or a
/// full `ws`/`wss`/`http`/`https` URL.
pub fn parse(input: &str) -> Result<Address, AddressError> {
    let input = input.trim();
    let (secure, rest) = match input.split_once("://") {
        Some((scheme, rest)) => {
            let secure = match scheme.to_ascii_lowercase().as_str() {
                "ws" | "http" => false,
                "wss" | "https" => true,
                _ => return Err(AddressError::Scheme(scheme.to_owned())),
            };
            (Some(secure), rest)
        }
        None => (None, input),
    };
    // A fragment never reaches the gateway.
    let rest = rest.split('#').next().unwrap_or_default();
    let split = rest
        .find(|c: char| c == '/' || c == '?')
        .unwrap_or(rest.len());
    let (host_port, tail) = rest.split_at(split);
    if host_port.contains('@') {
        return Err(AddressError::UserInfo);
    }
    let (path, query) = match tail.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (tail, None),
    };
    let mut full = if path.is_empty() || path == "/" {
        DEFAULT_PATH.to_owned()
    } else {
        path.to_owned()
    };
    if let Some(query) = query {
        full.push('?');
        full.push_str(query);
    }
    Ok(Address {
        secure,
        host_port: host_port.to_owned(),
        path: full,
        has_path: !tail.is_empty() && tail != "/",
    })
}

/// Whether a host should use `wss` when nobody said: not for this Mac, the local network, a bare
/// machine name, or Tailscale's range; yes for everything else.
pub fn default_secure(host_port: &str) -> bool {
    let host = host(host_port).trim_end_matches('.').to_ascii_lowercase();
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        let [a, b, ..] = ip.octets();
        let local = a == 10
            || a == 127
            || (a == 172 && (16..=31).contains(&b))
            || (a == 192 && b == 168)
            || (a == 169 && b == 254)
            || (a == 100 && (64..=127).contains(&b));
        return !local;
    }
    if let Ok(ip) = host.parse::<Ipv6Addr>() {
        let first = ip.segments()[0];
        let local =
            ip == Ipv6Addr::LOCALHOST || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80;
        return !local;
    }
    if host.is_empty() {
        return true;
    }
    let local = host == "localhost"
        || [".local", ".lan", ".home.arpa"]
            .iter()
            .any(|suffix| host.ends_with(suffix))
        || !host.contains('.');
    !local
}

/// The host of `host[:port]`, also for `[v6]:port` and a bare IPv6 address.
fn host(host_port: &str) -> &str {
    let host_port = host_port.trim();
    if let Some(bracketed) = host_port.strip_prefix('[') {
        return bracketed.split(']').next().unwrap_or_default();
    }
    match host_port.rsplit_once(':') {
        // More than one colon: an IPv6 address without brackets.
        Some((host, _)) if !host.contains(':') => host,
        _ => host_port,
    }
}

/// Whether `host_port` refers to a loopback address (`localhost`, `127.0.0.0/8`, or `::1`).
pub fn is_loopback(host_port: &str) -> bool {
    let h = host(host_port).trim_end_matches('.').to_ascii_lowercase();
    h == "localhost"
        || h.parse::<Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
        || h.parse::<Ipv6Addr>().is_ok_and(|ip| ip.is_loopback())
}

/// True when `address_input` resolves to an unencrypted (`ws://`/`http://`) non-loopback host (D13).
pub fn is_insecure_non_loopback(address_input: &str, secure_override: Option<bool>) -> bool {
    let Ok(parsed) = parse(address_input) else { return false };
    if parsed.host_port.is_empty() { return false; }
    let secure = secure_override.or(parsed.secure).unwrap_or_else(|| default_secure(&parsed.host_port));
    !secure && !is_loopback(&parsed.host_port)
}

/// Suggested server name derived from a Direct address input (`host`, `host:port`, or full URL),
/// returning `None` for empty or unparseable input (D8).
pub fn suggested_server_name(input: &str) -> Option<String> {
    let parsed = parse(input).ok()?;
    let h = host(&parsed.host_port).trim();
    (!h.is_empty()).then(|| h.to_owned())
}

/// The endpoint saved for a Direct gateway.
pub fn compose(secure: bool, host_port: &str, path: &str) -> String {
    let scheme = if secure { "wss" } else { "ws" };
    if path.starts_with('/') {
        format!("{scheme}://{host_port}{path}")
    } else {
        format!("{scheme}://{host_port}/{path}")
    }
}

/// An API path as typed under Advanced: blank means the default, and it always starts with `/`.
pub fn api_path(input: &str) -> String {
    let input = input.trim();
    if input.is_empty() {
        DEFAULT_PATH.to_owned()
    } else if input.starts_with('/') {
        input.to_owned()
    } else {
        format!("/{input}")
    }
}

/// Redacts query parameters that look like credentials (`token`, `key`, `secret`, `auth`,
/// `password`, `ticket`) when displaying a Direct endpoint in gateway rows so secrets pasted in a
/// URL query are not shown in plain text.
pub fn redact_for_display(endpoint: &str) -> String {
    let Some((base, query)) = endpoint.split_once('?') else {
        return endpoint.to_owned();
    };
    let (query, fragment) = match query.split_once('#') {
        Some((q, f)) => (q, Some(f)),
        None => (query, None),
    };
    let mut out = String::with_capacity(endpoint.len());
    out.push_str(base);
    out.push('?');
    for (idx, part) in query.split('&').enumerate() {
        if idx > 0 {
            out.push('&');
        }
        if let Some((name, _value)) = part.split_once('=') {
            let lower = name.to_ascii_lowercase();
            let sensitive = matches!(
                lower.as_str(),
                "token" | "auth" | "auth_token" | "key" | "api_key" | "secret" | "password" | "ticket"
            );
            if sensitive {
                out.push_str(name);
                out.push_str("=••••");
                continue;
            }
        }
        out.push_str(part);
    }
    if let Some(fragment) = fragment {
        out.push('#');
        out.push_str(fragment);
    }
    out
}

/// Pure Direct-gateway form path synchronization (fixes Codex 9 / Agy 12.2): tracks the path
/// extracted from the Address input so editing Advanced → API path is never overwritten by a
/// previously pasted URL's path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectFormPath {
    pub api_path: String,
    last_address_path: Option<String>,
}

impl Default for DirectFormPath {
    fn default() -> Self {
        Self::new(DEFAULT_PATH.to_owned())
    }
}

impl DirectFormPath {
    pub fn new(initial_path: String) -> Self {
        Self {
            api_path: initial_path,
            last_address_path: None,
        }
    }

    /// Updates `api_path` when the Address field changes. Returns `Some(&str)` if `api_path`
    /// changed so the UI input can be synced.
    pub fn on_address_changed(&mut self, address_input: &str) -> Option<&str> {
        let Ok(parsed) = parse(address_input) else {
            return None;
        };
        let next = parsed.has_path.then_some(parsed.path);
        if next == self.last_address_path {
            return None;
        }
        let previous = std::mem::replace(&mut self.last_address_path, next.clone());
        match next {
            Some(path) => {
                self.api_path = path;
                Some(self.api_path.as_str())
            }
            None => {
                // Only revert to default if the user hadn't customized `api_path` away from the
                // path that came from the Address field.
                if previous.as_deref() == Some(self.api_path.as_str()) {
                    self.api_path = DEFAULT_PATH.to_owned();
                    Some(self.api_path.as_str())
                } else {
                    None
                }
            }
        }
    }

    /// Records a manual edit in the Advanced → API path input.
    pub fn on_api_path_edited(&mut self, value: &str) {
        self.api_path = value.to_owned();
    }

    /// Resolves `(secure, endpoint_url)` for the current Address, Advanced `secure` override, and
    /// Advanced `api_path` input. Explicit `api_path` always wins over a pasted URL path.
    pub fn resolve(
        &self,
        address_input: &str,
        secure_override: Option<bool>,
    ) -> Result<Option<(bool, String)>, AddressError> {
        let parsed = parse(address_input)?;
        if parsed.host_port.is_empty() {
            return Ok(None);
        }
        let secure = secure_override
            .or(parsed.secure)
            .unwrap_or_else(|| default_secure(&parsed.host_port));
        let path = api_path(&self.api_path);
        Ok(Some((secure, compose(secure, &parsed.host_port, &path))))
    }
}

/// Validates a Markdown link URL: must be `http://` or `https://`, at most 4096 bytes, with no
/// whitespace, control characters, backslashes, or userinfo, and with a non-empty host. Matches
/// Android `ChatMarkdown.webUrl` and iOS `MarkdownLinks.isAllowed`.
pub fn is_safe_markdown_web_url(raw: &str) -> bool {
    if raw.is_empty()
        || raw.len() > 4096
        || raw
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return false;
    }
    let Some((scheme, rest)) = raw.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    if rest.starts_with(['/', '\\']) {
        return false;
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    if host(authority).is_empty() {
        return false;
    }
    hermes_core::settings::safe_external_browser_url(raw.to_owned()).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(input: &str) -> (Option<bool>, String, String) {
        let address = parse(input).unwrap_or_else(|error| panic!("{input}: {error:?}"));
        (address.secure, address.host_port, address.path)
    }

    #[test]
    fn the_spec_vectors_parse() {
        let vectors = [
            ("home.example.com", None, "home.example.com", "/api/ws"),
            (
                "home.example.com:8642",
                None,
                "home.example.com:8642",
                "/api/ws",
            ),
            ("wss://host/api/ws", Some(true), "host", "/api/ws"),
            ("https://host", Some(true), "host", "/api/ws"),
            (
                "ws://192.168.1.5:8642/",
                Some(false),
                "192.168.1.5:8642",
                "/api/ws",
            ),
            (
                "http://nas.local/api/ws?token=abc",
                Some(false),
                "nas.local",
                "/api/ws?token=abc",
            ),
            ("host/custom/ws", None, "host", "/custom/ws"),
            ("host?token=abc", None, "host", "/api/ws?token=abc"),
            (
                "  WSS://[::1]:8642/?token=abc  ",
                Some(true),
                "[::1]:8642",
                "/api/ws?token=abc",
            ),
        ];
        for (input, secure, host_port, path) in vectors {
            assert_eq!(
                read(input),
                (secure, host_port.to_owned(), path.to_owned()),
                "{input}"
            );
        }
    }

    #[test]
    fn the_spec_rejects_other_schemes_and_user_info() {
        assert_eq!(parse("ftp://host"), Err(AddressError::Scheme("ftp".into())));
        assert_eq!(parse("wss://user:pw@host"), Err(AddressError::UserInfo));
        assert_eq!(parse("user@host"), Err(AddressError::UserInfo));
    }

    #[test]
    fn suggested_server_name_extracts_host_only() {
        assert_eq!(suggested_server_name("  "), None);
        assert_eq!(
            suggested_server_name("home.example.com"),
            Some("home.example.com".into())
        );
        assert_eq!(
            suggested_server_name("https://lab.example.com:8443/api/ws"),
            Some("lab.example.com".into())
        );
        assert_eq!(
            suggested_server_name("ws://192.168.1.5:8642/"),
            Some("192.168.1.5".into())
        );
        assert_eq!(suggested_server_name("[::1]:8642"), Some("::1".into()));
        assert_eq!(suggested_server_name("ftp://host"), None);
        assert_eq!(suggested_server_name("wss://user:pw@host"), None);
    }

    #[test]
    fn empty_input_has_empty_fields() {
        assert_eq!(
            parse("   "),
            Ok(Address {
                secure: None,
                host_port: String::new(),
                path: DEFAULT_PATH.into(),
                has_path: false,
            })
        );
    }

    #[test]
    fn it_trims_ignores_the_fragment_and_says_when_a_path_was_typed() {
        let address = parse("  WSS://Host.example:9000?x=1#top ").expect("valid");
        assert_eq!(address.secure, Some(true));
        assert_eq!(address.host_port, "Host.example:9000");
        assert_eq!(address.path, "/api/ws?x=1");
        assert!(address.has_path);
        assert!(!parse("host/").expect("valid").has_path);
        assert!(parse("host/api/ws").expect("valid").has_path);
        assert_eq!(
            read("[::1]:8642"),
            (None, "[::1]:8642".into(), "/api/ws".into())
        );
    }

    #[test]
    fn the_spec_default_secure_vectors() {
        let vectors = [
            ("home.example.com", true),
            ("nas.local", false),
            ("nas", false),
            ("localhost", false),
            ("192.168.1.5:8642", false),
            ("10.0.0.2", false),
            ("172.20.1.1", false),
            ("172.32.0.1", true),
            ("100.101.102.103", false),
            ("8.8.8.8", true),
            ("[::1]:8642", false),
            ("[2001:db8::1]", true),
            ("nas.LAN:8642", false),
            ("[fc00::1]", false),
            ("[fdff::1]", false),
            ("[febf::1]", false),
            ("[fec0::1]", true),
        ];
        for (host_port, secure) in vectors {
            assert_eq!(default_secure(host_port), secure, "{host_port}");
        }
    }

    #[test]
    fn more_local_hosts() {
        for host in [
            "router.lan",
            "pi.home.arpa",
            "NAS.LOCAL.",
            "127.0.0.1:8642",
            "169.254.3.4",
            "100.64.0.1",
            "[fd12:3456::1]",
            "fe80::1",
            "[fe80::1%en0]:8642",
        ] {
            assert!(!default_secure(host), "{host}");
        }
        for host in [
            "100.128.0.1",
            "172.15.0.1",
            "example.com:443",
            "[2606:4700::1111]:443",
        ] {
            assert!(default_secure(host), "{host}");
        }
    }

    #[test]
    fn the_spec_compose_vectors() {
        assert_eq!(
            compose(true, "home.example.com", "/api/ws"),
            "wss://home.example.com/api/ws"
        );
        assert_eq!(
            compose(false, "192.168.1.5:8642", "/api/ws"),
            "ws://192.168.1.5:8642/api/ws"
        );
    }

    #[test]
    fn api_paths_get_a_slash_and_a_default() {
        assert_eq!(api_path(""), "/api/ws");
        assert_eq!(api_path(" custom/ws "), "/custom/ws");
        assert_eq!(api_path(" custom/ws?token=abc "), "/custom/ws?token=abc");
        assert_eq!(api_path("/x?y=1"), "/x?y=1");
    }

    #[test]
    fn prefers_explicit_choice_then_scheme_then_host_default() {
        let form = DirectFormPath::default();
        for (input, choice, expected) in [
            ("http://home.example.com", None, false),
            ("http://home.example.com", Some(true), true),
            ("https://nas.local", None, true),
            ("https://nas.local", Some(false), false),
            ("home.example.com", None, true),
            ("nas.local", None, false),
        ] {
            let (secure, url) = form.resolve(input, choice).unwrap().unwrap();
            assert_eq!(secure, expected, "{input}");
            assert_eq!(url.starts_with("wss://"), expected, "{input}");
        }
    }

    #[test]
    fn restores_only_nondefault_saved_schemes_as_explicit_choices() {
        for (endpoint, explicit) in [
            ("wss://home.example.com/api/ws", None),
            ("ws://nas.local/api/ws", None),
            ("ws://home.example.com/api/ws", Some(false)),
            ("wss://nas.local/api/ws", Some(true)),
        ] {
            assert_eq!(
                parse(endpoint).unwrap().saved_secure_override(),
                explicit,
                "{endpoint}"
            );
        }
    }

    #[test]
    fn a_saved_endpoint_round_trips() {
        for endpoint in [
            "wss://home.example.com/api/ws",
            "ws://192.168.1.5:8642/api/ws",
            "ws://nas.local/hermes/ws?token=abc",
        ] {
            let address = parse(endpoint).expect("valid");
            let secure = address.secure.expect("a scheme");
            assert_eq!(compose(secure, &address.host_port, &address.path), endpoint);
        }
    }

    #[test]
    fn display_redacts_secret_query_params_only() {
        assert_eq!(
            redact_for_display("ws://nas.local/api/ws?token=secret123&mode=1"),
            "ws://nas.local/api/ws?token=••••&mode=1"
        );
        assert_eq!(
            redact_for_display("wss://home.example.com/api/ws?v=2"),
            "wss://home.example.com/api/ws?v=2"
        );
        assert_eq!(
            redact_for_display("wss://home.example.com/api/ws"),
            "wss://home.example.com/api/ws"
        );
    }

    #[test]
    fn direct_form_path_respects_manual_api_path_edits_after_url_paste() {
        let mut form = DirectFormPath::default();
        assert_eq!(form.on_address_changed("https://host/old"), Some("/old"));
        assert_eq!(
            form.resolve("https://host/old", None),
            Ok(Some((true, "wss://host/old".into())))
        );
        // Editing Advanced → API path overrides the pasted URL's path.
        form.on_api_path_edited("/new");
        assert_eq!(
            form.resolve("https://host/old", None),
            Ok(Some((true, "wss://host/new".into())))
        );
        // Removing the path from the Address field preserves the user's custom `/new` path.
        assert_eq!(form.on_address_changed("https://host"), None);
        assert_eq!(
            form.resolve("https://host", None),
            Ok(Some((true, "wss://host/new".into())))
        );
        // Pasting a brand new URL with a new path updates it again.
        assert_eq!(form.on_address_changed("https://host/v2"), Some("/v2"));
        assert_eq!(
            form.resolve("https://host/v2", None),
            Ok(Some((true, "wss://host/v2".into())))
        );
        // Removing that unedited pasted path restores default.
        assert_eq!(form.on_address_changed("https://host"), Some("/api/ws"));
    }

    #[test]
    fn markdown_web_url_requires_http_or_https_with_host_and_no_userinfo_or_controls() {
        for good in [
            "https://example.com",
            "https://example.com/path?a=1&b=2#frag",
            "http://127.0.0.1:8080/health",
            "HTTPS://DOCS.EXAMPLE.ORG:8443/guide",
            "http://[::1]:3000/test",
        ] {
            assert!(is_safe_markdown_web_url(good), "expected allowed: {good:?}");
        }
        for bad in [
            "",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "tel:+15551234567",
            "sms:+15551234567",
            "shortcuts://run-shortcut?name=x",
            "itms-services://?action=download-manifest",
            "ftp://example.com/file",
            "http://",
            "https://",
            "http:///etc/passwd",
            "https:///local/path",
            "https://:443/path",
            "https://user:pass@example.com/secret",
            "https://alice@example.com/",
            "https://@example.com/",
            "https://example.com/a\nb",
            "https://example.com/a\tb",
            "https://example.com/a b",
            "https://example.com/a\\b",
            "https://example.com/bad\0byte",
            &format!("https://example.com/{}", "a".repeat(4100)),
        ] {
            assert!(!is_safe_markdown_web_url(bad), "expected rejected: {bad:?}");
        }
    }

    #[test]
    fn insecure_non_loopback_flags_plain_lan_and_public_hosts_only() {
        for safe in [
            ("", None),
            ("127.0.0.1:8642", None),
            ("localhost:8642", None),
            ("[::1]:8642", None),
            ("http://127.0.0.1:8642", None),
            ("home.example.com", None),
            ("https://192.168.1.5:8642", None),
            ("192.168.1.5:8642", Some(true)),
            ("ftp://example.com", None),
        ] {
            assert!(!is_insecure_non_loopback(safe.0, safe.1), "expected no warning: {safe:?}");
        }
        for insecure in [
            ("192.168.1.5:8642", None),
            ("100.64.0.1:8642", None),
            ("nas.local", None),
            ("http://home.example.com", None),
            ("ws://home.example.com/hermes", None),
            ("home.example.com", Some(false)),
        ] {
            assert!(is_insecure_non_loopback(insecure.0, insecure.1), "expected warning: {insecure:?}");
        }
    }
}
