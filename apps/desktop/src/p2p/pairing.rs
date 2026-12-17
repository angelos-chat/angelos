//! What Settings says about P2P gateways, apart from GPUI so `portable/` tests it: what an invite
//! code holds, the pairing stages, what a probe found, the server command that unpairs this Mac,
//! and core errors in plain words.

use hermes_core::{
    GatewayConfig, HermesError, P2pPairingInput, P2pPairingInputError, P2pRedeemStage,
    p2p_key_fingerprint, parse_p2p_pairing_input, parse_p2p_pairing_input_at,
};

use super::pair_link_queue::PairingSource;

/// How long pairing may take before it gives up (as the Android and Swift apps).
pub const PAIRING_TIMEOUT_MS: u64 = 45_000;
/// How long a probe may take.
pub const PROBE_TIMEOUT_MS: u64 = 30_000;

/// D3 persistent owner-access confirmation sentence shown on every P2P pairing preview.
pub const PERSISTENT_OWNER_ACCESS_NOTICE: &str =
    "Pairing gives this device persistent owner access until revoked.";
/// D3 warning banner shown when an invite entered from an external OS link (`hermes-p2p://pair`).
pub const EXTERNAL_LINK_BANNER: &str =
    "This code came from a link opened outside Angelos. Pair only if you just ran \
     `hermes-p2p invite` on your own server.";
/// D3 clock-skew guidance shown beside invite expiry.
pub const CLOCK_SKEW_ADVICE: &str = "The server’s clock decides when this invite expires.";
/// D3 warning shown when the invite appears already expired according to the local clock.
pub const EXPIRED_INVITE_WARNING: &str =
    "This invite looks expired (the server’s clock decides). Check that your clocks match, or \
     run hermes-p2p [--instance NAME] invite again.";

/// Default value for "make active gateway" on the add-P2P confirmation form (D3):
/// OFF when opened from an external link and other gateways already exist; ON otherwise.
pub fn default_make_active(source: PairingSource, has_other_gateways: bool) -> bool {
    match source {
        PairingSource::ExternalLink => !has_other_gateways,
        PairingSource::Manual | PairingSource::Image | PairingSource::Camera => true,
    }
}

/// Computes whether the P2P server name field should be updated when an invite's `name_hint`
/// changes (including clearing an untouched previous invite's hint when replaced by an invite
/// with `name_hint == None`, Agy 9).
///
/// Once the user has edited or deliberately cleared the server name (`name_edited == true`),
/// no later invite hint overwrites their input (D8).
///
/// Returns `Some(new_hint)` when the field should be updated (to `new_hint.unwrap_or_default()`),
/// or `None` when the user edited the field or nothing changed.
pub fn next_hinted_name(
    typed: &str,
    current_hinted: Option<&str>,
    new_hint: Option<&str>,
    name_edited: bool,
) -> Option<Option<String>> {
    if name_edited {
        return None;
    }
    let typed = typed.trim();
    let untouched = typed.is_empty() || current_hinted == Some(typed);
    if untouched && new_hint != current_hinted {
        Some(new_hint.map(str::to_owned))
    } else {
        None
    }
}

/// D9 operator prefill for Desktop: reuse the focused (or most recently added) gateway's
/// operator name, else blank (no silent `"Operator"` default and no new preference).
pub fn default_operator_name(gateways: &[GatewayConfig]) -> String {
    if let Some(active) = gateways.iter().find(|g| g.is_active) {
        let trimmed = active.operator_name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    for gateway in gateways.iter().rev() {
        let trimmed = gateway.operator_name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    String::new()
}

/// D7 inline validation hint for required Server name and Operator name fields.
pub fn validate_gateway_identity(server_name: &str, operator_name: &str) -> Option<&'static str> {
    if server_name.trim().is_empty() {
        Some("Enter a server name.")
    } else if operator_name.trim().is_empty() {
        Some("Enter an operator name.")
    } else {
        None
    }
}

/// True when at least one unpaused P2P gateway exists (D2 / Plan step 5: paused P2P gateways
/// must not hold network-change monitoring or background worklet wakeups).
pub fn has_active_p2p_gateways(gateways: &[GatewayConfig]) -> bool {
    gateways.iter().any(|g| g.is_p2p() && !g.paused)
}

/// D5 next unpaused gateway relative to `paused_id` in registry order, wrapping once.
pub fn next_unpaused_gateway(gateways: &[GatewayConfig], paused_id: &str) -> Option<String> {
    let start = gateways
        .iter()
        .position(|g| g.id == paused_id)
        .map_or(0, |idx| idx + 1);
    (0..gateways.len())
        .map(|offset| &gateways[(start + offset) % gateways.len()])
        .find(|g| g.id != paused_id && !g.paused)
        .map(|g| g.id.clone())
}

fn is_ascii_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r')
}

/// Parse a pasted/typed invite code OR `hermes-p2p://pair?code=...` link through the single core
/// parser (`parse_p2p_pairing_input`). Returns `None` while the field is empty.
pub fn read_pairing_input(input: &str) -> Option<Result<P2pPairingInput, P2pPairingInputError>> {
    if input.bytes().all(is_ascii_ws) {
        return None;
    }
    Some(parse_p2p_pairing_input(input.to_owned()))
}

/// Deterministic-clock variant of [`read_pairing_input`] for offline tests.
pub fn read_pairing_input_at(
    input: &str,
    now_unix_secs: u64,
) -> Option<Result<P2pPairingInput, P2pPairingInputError>> {
    if input.bytes().all(is_ascii_ws) {
        return None;
    }
    Some(parse_p2p_pairing_input_at(input.to_owned(), now_unix_secs))
}

/// What pairing is doing.
pub fn stage(stage: Option<P2pRedeemStage>) -> &'static str {
    match stage {
        Some(P2pRedeemStage::CreatingIdentity) => "Creating this Mac’s device key…",
        Some(P2pRedeemStage::Connecting) => "Connecting over HyperDHT…",
        Some(P2pRedeemStage::Redeeming) => "Redeeming the invite with the server…",
        Some(P2pRedeemStage::Saving) => "Saving the gateway…",
        None => "Pairing…",
    }
}

/// When the invite stops working. The server's clock decides; this is a hint.
pub fn expiry(expires_at: u64, now: u64) -> String {
    if expires_at <= now {
        return "Expired".into();
    }
    let minutes = (expires_at - now).div_ceil(60);
    match minutes {
        1 => "Expires in 1 minute".into(),
        2..=119 => format!("Expires in {minutes} minutes"),
        _ => format!("Expires in {} hours", (minutes + 30) / 60),
    }
}

/// Which DHT the server is found on.
pub fn network(bootstrap: Option<&[String]>) -> String {
    match bootstrap {
        None => "Public HyperDHT".into(),
        Some(nodes) => format!("Custom bootstrap ({})", nodes.len()),
    }
}

/// What a probe of a P2P gateway found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Probe {
    Testing,
    Reachable(u64),
    Failed(String),
}

impl Probe {
    pub fn text(&self) -> String {
        match self {
            Self::Testing => "Testing…".into(),
            Self::Reachable(ms) => format!("Reachable · {ms} ms"),
            Self::Failed(error) => format!("Not reachable: {error}"),
        }
    }
}

/// A P2P gateway's row: the server's key and the name it paired this Mac as.
pub fn summary(gateway: &GatewayConfig) -> String {
    let server = gateway
        .p2p_server_key
        .as_deref()
        .filter(|key| !key.is_empty())
        .map(|key| p2p_key_fingerprint(key.to_owned()));
    let label = gateway
        .p2p_label
        .as_deref()
        .map(str::trim)
        .filter(|label| !label.is_empty());
    match (server, label) {
        (Some(server), Some(label)) => format!("Server {server} · Paired as {label}"),
        (Some(server), None) => format!("Server {server}"),
        (None, _) => gateway.endpoint.clone(),
    }
}

/// The command that also revokes this Mac on the server, for after removing the gateway here
/// (N7). Targets the default instance so it runs as pasted; visible dialog copy mentions
/// `--instance NAME` for non-default instances.
pub fn unpair_command(gateway: &GatewayConfig) -> Option<String> {
    if !gateway.is_p2p() {
        return None;
    }
    let target = [&gateway.p2p_label, &gateway.p2p_device_public_key]
        .into_iter()
        .flatten()
        .map(|value| value.trim())
        .find(|value| !value.is_empty())?;
    Some(format!("hermes-p2p unpair {}", shell_quote(target)))
}

/// Confirmation copy shown when removing a P2P gateway with a runnable `unpair_command`.
pub fn unpair_removal_detail(command: &str) -> String {
    format!(
        "This deletes this Mac’s P2P device key for it. The server still lets this Mac in until \
         you unpair it there (for a non-default instance, add --instance NAME):\n\n{command}"
    )
}

/// `value` as one POSIX shell word.
pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// A core error in plain words, without the name of its kind (as Android's `formatUserError`).
pub fn error_text(error: &HermesError) -> String {
    match error {
        HermesError::Timeout { method } => {
            let method = method.trim();
            if method.is_empty() {
                "The request timed out.".into()
            } else if method.contains(' ') {
                method.to_owned()
            } else {
                format!("Timed out waiting for {method}.")
            }
        }
        HermesError::Storage { message } => ["secret store failed: ", "secret could not be read: "]
            .iter()
            .find_map(|prefix| message.strip_prefix(prefix))
            .unwrap_or(message)
            .to_owned(),
        HermesError::Connection { message }
        | HermesError::P2p { message, .. }
        | HermesError::InvalidConfig { message }
        | HermesError::Unavailable { message }
        | HermesError::Protocol { message }
        | HermesError::Refused { message, .. } => message.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hermes_core::p2p::invite::encode_invite_code;

    fn gateway(mode: &str) -> GatewayConfig {
        GatewayConfig {
            id: "g".into(),
            name: "Home".into(),
            endpoint: "p2p://abcd".into(),
            auth_token: None,
            operator_name: "Ana".into(),
            is_active: false,
            mode: mode.into(),
            ssh_host: None,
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
            p2p_server_key: Some("ab".repeat(32)),
            p2p_bootstrap: None,
            p2p_device_key_id: Some("k".into()),
            p2p_device_public_key: Some("cd".repeat(32)),
            p2p_label: Some("ana's mac".into()),
            p2p_pending: false,
            p2p_invite_id: None,
            paused: false,
            auth_username: None,
        }
    }

    #[test]
    fn an_invite_or_link_is_read_offline_and_a_damaged_one_says_why() {
        assert!(read_pairing_input("  \n").is_none());
        let (_, code) =
            encode_invite_code(&"ab".repeat(32), &[7; 32], 4_000_000_000, Some("Lab"), None)
                .expect("an invite");
        // Line wraps from a terminal do not matter for raw invite codes.
        let wrapped = format!("  {}\n{}  ", &code[..30], &code[30..]);
        let parsed = read_pairing_input_at(&wrapped, 1_000)
            .expect("text")
            .expect("valid");
        assert!(!parsed.from_link);
        assert_eq!(parsed.preview.name_hint.as_deref(), Some("Lab"));
        assert_eq!(parsed.preview.server_key, "ab".repeat(32));
        // Debug representation of parsed input must never expose the bearer secret.
        let dbg = format!("{parsed:?}");
        assert!(!dbg.contains(&code), "Debug leaked bearer secret: {dbg}");

        // Pairing link is accepted through the exact same parser.
        let link = format!("hermes-p2p://pair?code={code}");
        let from_link = read_pairing_input_at(&link, 1_000)
            .expect("link")
            .expect("valid link");
        assert!(from_link.from_link);
        assert_eq!(from_link.preview, parsed.preview);

        // Unknown link host instructs updating Angelos without echoing input.
        let unknown = format!("hermes-p2p://future?code={code}");
        let err = read_pairing_input_at(&unknown, 1_000)
            .expect("unknown")
            .expect_err("unsupported");
        assert_eq!(err.code(), "unsupported_link");
        assert!(err.message().contains("Update Angelos"));
        assert!(!err.message().contains(&code));

        let mut damaged = code.clone();
        damaged.pop();
        damaged.push(if code.ends_with('A') { 'B' } else { 'A' });
        let error = read_pairing_input_at(&damaged, 1_000)
            .expect("text")
            .expect_err("damaged");
        assert!(error.message().contains("checksum"), "{}", error.message());
        assert!(!error.message().contains(&damaged));
    }

    #[test]
    fn make_active_default_is_off_only_for_external_links_when_other_gateways_exist() {
        assert!(default_make_active(PairingSource::Manual, false));
        assert!(default_make_active(PairingSource::Manual, true));
        assert!(default_make_active(PairingSource::Image, false));
        assert!(default_make_active(PairingSource::Image, true));
        assert!(default_make_active(PairingSource::Camera, false));
        assert!(default_make_active(PairingSource::Camera, true));
        assert!(default_make_active(PairingSource::ExternalLink, false));
        assert!(!default_make_active(PairingSource::ExternalLink, true));
    }

    #[test]
    fn hinted_name_clears_untouched_previous_hint_when_replaced_by_none() {
        // Initial empty field adopts hint.
        assert_eq!(
            next_hinted_name("", None, Some("Lab"), false),
            Some(Some("Lab".into()))
        );
        // Untouched hinted name updates to a new hint.
        assert_eq!(
            next_hinted_name("Lab", Some("Lab"), Some("Prod"), false),
            Some(Some("Prod".into()))
        );
        // Untouched hinted name clears when replaced by an invite with no name_hint (Agy 9).
        assert_eq!(next_hinted_name("Prod", Some("Prod"), None, false), Some(None));
        // User-customized name is preserved across hint changes and None.
        assert_eq!(
            next_hinted_name("My Custom Name", Some("Lab"), None, true),
            None
        );
        assert_eq!(
            next_hinted_name("My Custom Name", Some("Lab"), Some("Other"), true),
            None
        );
        // Deliberate clear before or after an invite must NEVER be overwritten by a later hint.
        assert_eq!(next_hinted_name("", None, Some("Lab"), true), None);
        assert_eq!(next_hinted_name("", Some("Lab"), Some("Prod"), true), None);
        // Same hint is a no-op.
        assert_eq!(next_hinted_name("Lab", Some("Lab"), Some("Lab"), false), None);
        assert_eq!(next_hinted_name("", None, None, false), None);
    }

    #[test]
    fn gateway_identity_prefill_validation_and_pause_helpers() {
        // D9: empty registry -> blank operator; focused or most recent gateway's operator reused.
        assert_eq!(default_operator_name(&[]), "");
        let mut g1 = gateway("p2p");
        g1.id = "g1".into();
        g1.operator_name = "Alice".into();
        g1.is_active = false;
        let mut g2 = gateway("remote");
        g2.id = "g2".into();
        g2.operator_name = "Bob".into();
        g2.is_active = false;
        assert_eq!(default_operator_name(&[g1.clone(), g2.clone()]), "Bob");
        g1.is_active = true;
        assert_eq!(default_operator_name(&[g1.clone(), g2.clone()]), "Alice");

        // D7: both Server name and Operator name required (trimmed non-empty).
        assert_eq!(validate_gateway_identity("", "Alice"), Some("Enter a server name."));
        assert_eq!(validate_gateway_identity("   ", "Alice"), Some("Enter a server name."));
        assert_eq!(validate_gateway_identity("Lab", ""), Some("Enter an operator name."));
        assert_eq!(validate_gateway_identity("Lab", "  "), Some("Enter an operator name."));
        assert_eq!(validate_gateway_identity("Lab", "Alice"), None);

        // D2: paused P2P gateways do not keep network monitoring active.
        assert!(has_active_p2p_gateways(&[g1.clone(), g2.clone()]));
        g1.paused = true;
        assert!(!has_active_p2p_gateways(&[g1.clone(), g2.clone()]));

        // D5: handoff follows the gateway on screen (wrapping in registry order), not `is_active`.
        let mut g3 = gateway("remote");
        g3.id = "g3".into();
        g3.is_active = false;
        g1.paused = false;
        g1.is_active = true;
        g2.paused = true; // pausing g2 while g2 is on screen -> next in order is g3, not default g1
        assert_eq!(
            next_unpaused_gateway(&[g1.clone(), g2.clone(), g3.clone()], "g2").as_deref(),
            Some("g3")
        );
        // Pausing g3 wraps around to g1 (skipping paused g2).
        g3.paused = true;
        assert_eq!(
            next_unpaused_gateway(&[g1.clone(), g2.clone(), g3.clone()], "g3").as_deref(),
            Some("g1")
        );
        // All paused -> None (stays read-only on paused gateway).
        g1.paused = true;
        assert_eq!(next_unpaused_gateway(&[g1, g2, g3], "g1"), None);
    }

    #[test]
    fn expiry_reads_as_a_countdown() {
        assert_eq!(expiry(1_000, 1_000), "Expired");
        assert_eq!(expiry(1_030, 1_000), "Expires in 1 minute");
        assert_eq!(expiry(1_000 + 600, 1_000), "Expires in 10 minutes");
        assert_eq!(expiry(1_000 + 91 * 60, 1_000), "Expires in 91 minutes");
        assert_eq!(expiry(1_000 + 119 * 60, 1_000), "Expires in 119 minutes");
        assert_eq!(expiry(1_000 + 120 * 60, 1_000), "Expires in 2 hours");
        assert_eq!(expiry(1_000 + 121 * 60, 1_000), "Expires in 2 hours");
        assert_eq!(expiry(1_000 + 150 * 60, 1_000), "Expires in 3 hours");
        assert_eq!(expiry(1_000 + 24 * 3600, 1_000), "Expires in 24 hours");
    }

    #[test]
    fn the_unpair_command_names_the_label_quoted_or_else_the_key() {
        let mut paired = gateway("p2p");
        let cmd = unpair_command(&paired).expect("paired P2P gateway has unpair command");
        assert_eq!(cmd, "hermes-p2p unpair 'ana'\\''s mac'");
        assert!(!cmd.contains("[--instance"), "copied command must run as pasted: {cmd}");
        let detail = unpair_removal_detail(&cmd);
        assert!(detail.contains(&cmd), "detail must include runnable command: {detail}");
        assert!(
            detail.contains("--instance NAME") && detail.contains("non-default instance"),
            "detail must explain --instance NAME for non-default instances: {detail}"
        );

        paired.p2p_label = Some("  ".into());
        assert_eq!(
            unpair_command(&paired),
            Some(format!("hermes-p2p unpair '{}'", "cd".repeat(32)))
        );
        paired.p2p_device_public_key = None;
        assert_eq!(unpair_command(&paired), None);
        assert_eq!(unpair_command(&gateway("remote")), None);
    }

    #[test]
    fn a_row_names_the_server_and_the_label() {
        let mut paired = gateway("p2p");
        let fingerprint = p2p_key_fingerprint("ab".repeat(32));
        assert_eq!(
            summary(&paired),
            format!("Server {fingerprint} · Paired as ana's mac")
        );
        paired.p2p_label = None;
        assert_eq!(summary(&paired), format!("Server {fingerprint}"));
    }

    #[test]
    fn errors_lose_their_kind() {
        let timeout = HermesError::Timeout {
            method: "Timed out reaching the invite — it may have expired.".into(),
        };
        assert_eq!(
            error_text(&timeout),
            "Timed out reaching the invite — it may have expired."
        );
        assert_eq!(
            error_text(&HermesError::Timeout {
                method: "connect".into()
            }),
            "Timed out waiting for connect."
        );
        assert_eq!(
            error_text(&HermesError::Connection {
                message: "Invite not reachable.".into()
            }),
            "Invite not reachable."
        );
        assert_eq!(
            error_text(&HermesError::Storage {
                message: "secret store failed: The Keychain is locked.".into()
            }),
            "The Keychain is locked."
        );
        assert_eq!(error_text(&HermesError::NotConnected), "not connected");
    }

    #[test]
    fn mobile_resilience_p2p_errors_preserve_distinct_wording() {
        use hermes_core::p2p::P2pDialError;

        let aborted = P2pDialError::from_worklet_code("HOLEPUNCH_ABORTED", "", false).into_hermes_error();
        assert_eq!(
            error_text(&aborted),
            "Mobile network NAT traversal is temporarily busy — wait a moment and try again."
        );

        let probe_timeout =
            P2pDialError::from_worklet_code("HOLEPUNCH_PROBE_TIMEOUT", "", false).into_hermes_error();
        assert_eq!(
            error_text(&probe_timeout),
            "Timed out traversing the network over P2P — check your network and try again."
        );

        let busy = P2pDialError::from_worklet_code("PEER_BUSY", "", false).into_hermes_error();
        assert_eq!(
            error_text(&busy),
            "Server is temporarily busy handling another P2P connection — wait a moment and try again."
        );

        let double_nat =
            P2pDialError::from_worklet_code("HOLEPUNCH_DOUBLE_RANDOMIZED_NATS", "", false)
                .into_hermes_error();
        assert!(error_text(&double_nat).contains("strict NAT"));
    }

    #[test]
    fn probes_and_stages_read_plainly() {
        assert_eq!(Probe::Testing.text(), "Testing…");
        assert_eq!(Probe::Reachable(42).text(), "Reachable · 42 ms");
        assert_eq!(
            Probe::Failed("offline".into()).text(),
            "Not reachable: offline"
        );
        assert_eq!(network(None), "Public HyperDHT");
        assert_eq!(
            network(Some(&["a:1".into(), "b:2".into()])),
            "Custom bootstrap (2)"
        );
        assert_eq!(
            stage(Some(P2pRedeemStage::CreatingIdentity)),
            "Creating this Mac’s device key…"
        );
        assert_eq!(
            stage(Some(P2pRedeemStage::Connecting)),
            "Connecting over HyperDHT…"
        );
        assert_eq!(
            stage(Some(P2pRedeemStage::Redeeming)),
            "Redeeming the invite with the server…"
        );
        assert_eq!(
            stage(Some(P2pRedeemStage::Saving)),
            "Saving the gateway…"
        );
        assert_eq!(stage(None), "Pairing…");
    }
}
