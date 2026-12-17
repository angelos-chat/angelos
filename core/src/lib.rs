//! Hermes Native shared core: the gateway registry, the canonical gateway wire (sessions,
//! replay, fences), one concurrent connection per gateway and the REST client, exported to
//! Swift / Kotlin through UniFFI.

uniffi::setup_scaffolding!();

pub mod artifacts;
mod authors;
pub mod backoff;
pub mod bots;
pub mod capabilities;
pub mod canonical;
pub mod client;
// Code view (roadmap item 12): tree-sitter highlighting, find and the diff gutter.
pub mod code_view;
pub mod composer;
pub mod connection;
pub mod cron_jobs;
pub mod design;
pub mod diff;
mod edits;
pub mod error;
pub mod events;
pub mod gateway_control;
pub mod gateway_turns;
pub mod groups;
pub mod http;
pub mod i18n;
pub mod turn_failure;
pub use turn_failure::*;
// Kanban K1–K3: the `kanban` dashboard plugin's board, actions, and needs-you detection.
pub mod kanban;
pub mod live_sync;
pub mod manager;
pub mod message_files;
pub mod messaging_sections;
pub mod models;
pub mod native_auth;
pub mod notifications;
pub mod ops;
pub mod p2p;
pub mod pet;
pub mod preview;
pub mod preview_ports;
mod profile_sockets;
pub mod project_list;
pub mod prompt_notices;
pub use prompt_notices::{OpenChatPrompt, PromptNotice, PromptNoticeBoard};
pub mod protocol;
pub mod relay;
pub mod replay;
// Bot Screen (view only): the RFB decoder and the `display.*` / `/api/display/ws` client.
pub mod rfb;
pub mod screen;
pub mod secrets;
pub mod settings;
pub mod slash_commands;
pub mod sources;
pub mod ssh;
mod ssh_client;
mod ssh_preview;
pub use ssh_preview::SshPreview;
pub use ssh_client::{SshAnswers, SshConnectOutcome, SshHostKey, SshKey};
pub mod starmap;
pub mod streamed_reply;
mod tls;
pub mod tool_presentation;
pub mod topic_names;
pub mod trusted_links;
pub mod voice;
pub mod workspace;
pub mod workspace_rail;
#[cfg(target_os = "android")]
mod logcat;

pub use artifacts::{
    artifacts_in_messages, artifacts_in_messages_with_file_provenance, Artifact, ArtifactKind,
    ArtifactScan,
};
pub use slash_commands::{resolve_slash_command, slash_command_offered, slash_help, SlashAction, SlashHelpRow, SlashPicker, SlashRoute, SlashSurface};
pub use sources::{is_messaging_source, session_source_label};
pub use code_view::{
    code_language_label, detect_code_language, diff_gutter_marks, find_in_code, highlight_code,
    CodeHighlight, CodeHighlightEngine, CodeLanguage, CodeLine, CodeMatch, CodeSpan, CodeTokenKind,
    DiffGutterKind, DiffGutterMark,
};
pub use diff::{parse_unified_diff, DiffLine, DiffLineKind};
pub use preview::{
    choose_file_root, choose_preview_file_root, classify_file_preview, is_forbidden_project_root,
    is_loopback_http_url, is_preview_synthetic_url, is_reserved_gateway_web_url,
    is_synthetic_preview_host, is_valid_preview_token, percent_decode_strict,
    preview_content_type, preview_file_csp, preview_file_entry_url, preview_file_extension,
    preview_file_origin, preview_file_relative_path, preview_file_request_path,
    preview_file_request_relative_path, preview_file_url, preview_forwarded_url,
    preview_navigation_allowed, preview_navigation_decision, preview_request_allowed,
    preview_scheme_origin, preview_scheme_relative_path, preview_scheme_url, preview_stat_decision,
    preview_subframe_allowed, reserved_gateway_ports, resolve_markdown_file_link, resolve_preview_file_target,
    resolve_preview_file_url_path, resolve_preview_scheme_path, resolve_preview_target,
    select_preview_project_folders, FilePreviewKind, PreviewContentType,
    PreviewNavigationDecision, PreviewOriginMode, PreviewRoot, PreviewStatDecision, PreviewTarget,
    PREVIEW_FILE_CSP, PREVIEW_SCHEME, PREVIEW_SYNTHETIC_HOST_APEX, PREVIEW_SYNTHETIC_HOST_SUFFIX,
};
pub use preview_ports::{
    p2p_default_forward_ports_label, p2p_port_forwarded_by_default, p2p_port_hard_denied,
    p2p_port_refused_message, p2p_preview_port_disallowed_reason, preview_link_access,
    P2pForwardPolicy, PreviewLinkAccess, P2P_DEFAULT_FORWARD_PORTS, P2P_HARD_DENY_RANGES,
};
pub use workspace::*;
pub use project_list::*;
pub use workspace_rail::*;
pub use bots::*;
pub use capabilities::*;
pub use groups::*;
pub use screen::*;
pub use settings::*;
pub use relay::{BotRelayPass, BotRelayStatus};

pub use client::{probe_gateway, probe_gateway_in_manager, probe_password_gateway, sign_in_gateway, sign_out_gateway, HermesClient};
pub use connection::GatewayListener;
pub use cron_jobs::{
    conversation_sessions, cron_job_groups, cron_run_belongs, cron_run_deliveries, cron_run_job,
    cron_session_rows, is_cron_session, listed_sessions, split_cron_job_title, CronDelivery,
    CronJob, CronJobAction, CronJobGroup, CronJobSplit, CronRun, CronSessionRow,
};
pub use design::*;
pub use error::HermesError;
pub use gateway_control::{gateway_identify, GatewayIdentity, ServedProfile};
pub use gateway_turns::{cron_report, gateway_notice, CronReport, GatewayNotice};
pub use streamed_reply::{reconcile_streamed_reply, reconcile_unstreamed_interim};
pub use trusted_links::{link_is_trusted, link_site};
pub use live_sync::*;
pub use manager::MultiGatewayManager;
pub use secrets::{SecretStore, SecretStoreError};
pub use message_files::{
    assistant_message_files, classify_message_file_path, user_message_files, MessageFile,
    MessageFileKind, MessageFileReference, MessageFiles,
};
pub use messaging_sections::*;
pub use models::*;
pub use p2p::{
    p2p_key_fingerprint, parse_p2p_invite, parse_p2p_invite_at, parse_p2p_pair_link,
    parse_p2p_pair_link_at, parse_p2p_pairing_input, parse_p2p_pairing_input_at, P2pInboundSink,
    P2pInviteError, P2pInviteErrorKind, P2pInvitePreview, P2pInviteSecret, P2pPairingInput,
    P2pPairingInputError, P2pRedeemListener, P2pRedeemOutcome, P2pRedeemStage, P2pTransport,
    P2pTransportError,
};
pub use ssh::{
    default_ssh_endpoint, list_ssh_config_hosts, parse_remote_discovery, remote_discovery_script, ssh_control_arguments,
    ssh_discovery_arguments, ssh_error_message, ssh_forward_arguments, ssh_master_arguments, ssh_tunnel_endpoint,
    RemoteHermes,
};

/// The filter when `RUST_LOG` is unset: `info`, except `warn` in an Android release build.
const DEFAULT_LOG_FILTER: &str = if cfg!(all(target_os = "android", not(debug_assertions))) { "warn" } else { "info" };

// The doc comment below is part of the generated bindings; keep it in step with them.
/// Install a `tracing` subscriber honouring `RUST_LOG` (default `info`; `warn` in an Android
/// release build). It writes to stdout; on Android, to logcat. Safe to call repeatedly.
#[uniffi::export]
pub fn init_logging() {
    // Android discards stdout, so there the events go to logcat (`logcat.rs`).
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(DEFAULT_LOG_FILTER));
    #[cfg(target_os = "android")]
    if tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(logcat::Logcat)
        .with_ansi(false)
        .with_level(false)
        .without_time()
        .try_init()
        .is_ok()
    {
        tracing::info!("hermes-core {} logging to logcat", env!("CARGO_PKG_VERSION"));
    }
    #[cfg(not(target_os = "android"))]
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}

/// Delay before reconnect attempt `attempt` (full jitter below `min(cap, base·2^attempt)`).
#[uniffi::export]
pub fn reconnect_backoff_delay_ms(attempt: u32, base_ms: u64, cap_ms: u64) -> u64 {
    backoff::reconnect_delay_ms(attempt, base_ms, cap_ms)
}
