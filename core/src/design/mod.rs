//! The shared design kit: presentation rules the three apps share so they agree (the Mono design
//! spec; the chat surface's rules R1–R12 in `duration`, `tool_runs` and `chat`), Settings' one
//! structure (`settings_nav`) and its Configuration page's field table (`settings_config`). Pure and exported through UniFFI; no I/O, no clock (time is an
//! argument). Apps call it when their state changes, never per frame. Words stay in the apps,
//! which localise them, and so does drawing code. The design tokens (`tokens`) and the bot mark's
//! geometry (`bot_mark`) are plain data, not exported: the desktop uses them directly and the
//! phones get them as generated constants.

pub mod bot_mark;
pub mod bot_mark_palette;
pub mod bot_row;
pub mod chat;
pub mod draft;
pub mod duration;
pub mod header_status;
pub mod held_picks;
pub mod notices;
pub mod settings_config;
pub mod settings_nav;
pub mod share;
pub mod table;
pub mod tokens;
pub mod tool_runs;

pub use bot_mark_palette::{bot_auto_color, bot_preset_color, bot_shape_pick, bot_mark_palette, normalized_bot_shape, BotMarkPalette};
pub use bot_row::{
    bot_row_is_hot, bot_row_ring_kind, is_stock_default_bot, should_show_bot_row, visible_bot_row_bots,
    chat_row_mark, ChatRowMark, BotRingKind, BotRowStatus,
};
pub use chat::{
    media_pair_ratio, media_preview_ratio, media_preview_uses_contain, turn_phase, TurnPhase,
    MEDIA_PREVIEW_MAX_RATIO, MEDIA_PREVIEW_MIN_RATIO,
    approval_buttons, approval_command_folded_lines, clarify_quick_pick, latest_reasoning_line,
    message_actions, notice_level, pending_prompt_bar, prompt_arrow_dot, prompt_notice_pill_words,
    prompt_notice_title, prompt_notice_tone, prompt_toast, prompt_toast_count_words,
    prompt_toast_minimised_after, prompt_toast_pill_words, prompt_toast_title, timeline_follow,
    PromptNoticeTone,
    todo_item_state, todo_progress, ApprovalButton, ApprovalButtonRole, ApprovalChoiceKind,
    ApprovalLayout, ChatMessageAction, ChatMessageRole, MessageActionsInput, NoticeLevel,
    PendingPromptBar, PendingPromptItem, PendingPromptKind, PromptToast, TimelineFollowEvent,
    TimelineFollowState, TodoItemState, TodoListProgress,
};
pub use draft::{
    draft_can_send, draft_composer_notice, draft_default_title, draft_failed_notice,
    draft_has_content, draft_header_subtitle, draft_identity_locked, draft_is_expired,
    draft_is_sending, draft_list_rows, draft_offline_notice, draft_prune_expired_ids,
    draft_restore_phase, draft_retry_plan, draft_section_title, draft_starting_status,
    draft_transition, draft_ttl_secs,
    DraftEvent, DraftListRow, DraftPhase, DraftRetryPlan, DraftSendStep, DraftSummaryInput,
    DRAFT_DEFAULT_TITLE, DRAFT_FAILED_NOTICE, DRAFT_LIST_TITLE, DRAFT_OFFLINE_NOTICE,
    DRAFT_SECTION_TITLE, DRAFT_STARTING_STATUS, DRAFT_TTL_SECS,
};
pub use duration::{format_duration, DurationForm, DurationParts, DurationStyle};
pub use header_status::{
    chat_header_status, format_elapsed, ElapsedParts, HeaderPlatform, HeaderState, HeaderStatus,
    HeaderStatusInput,
};
pub use held_picks::{
    composer_holds_picks, composer_send_loading, held_picks_carry, held_picks_hold, held_picks_is_empty,
    held_picks_next, held_picks_settle, held_picks_shown, HeldPick, HeldPicks,
};
pub use notices::{
    compact_tokens, context_cache_config_key, model_switch_notice, ModelNoticeItem,
    ModelSwitchNotice, CONTEXT_CACHE_CONFIG_KEY,
};
pub use settings_config::{
    config_fallback_model_is_complete, config_fallback_models, config_fallback_models_json, config_field,
    config_field_kind, config_field_options, config_field_visible, config_list_text, config_list_value_json,
    config_number_input, config_section_visible_keys, config_sections, ConfigFallbackModel, ConfigField,
    ConfigFieldKind, ConfigFieldVisibility, ConfigNumberInput, ConfigSection, ConfigSectionId,
};
pub use settings_nav::{
    settings_page_ids, settings_page_info, settings_page_is_on, settings_tree, SettingsGroup, SettingsGroupId,
    SettingsPageId, SettingsPageInfo, SettingsPlatform, SettingsScope,
};
pub use share::{
    prepare_share_payload, share_all_projects, share_destinations,
    share_destinations_with_projects, share_format_bytes, share_landed_notice,
    share_normalize_search_text, share_project_chat_count_label, share_project_chats,
    share_project_tag_text, RawShareItem, ShareAttachment, ShareBotDestination,
    ShareChatDestination, ShareDestinationList, ShareItemKind, SharePayload, SharePreviewItem,
    ShareProjectDestination, SHARE_LANDED_NOTICE, SHARE_MAX_PROJECTS, SHARE_MAX_RECENT,
    SHARE_TOO_LARGE_REASON,
};
pub use table::{
    markdown_table_column_widths, TableWidths, TABLE_MAX_WORD_FRACTION, TABLE_MIN_COL,
};
pub use tool_runs::{
    timeline_rows, tool_call_state, tool_run_header, TimelinePartKind, TimelineRow, TimelineRowKind,
    ToolCallState, ToolCallStatus, ToolRunHeader, ToolRunState, ToolRunStep,
};
