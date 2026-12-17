//! Hermes Bots end to end against the fake owner (desktop `plugins/hermes-bots`): the profile
//! primitives, the `ui_meta` compare-and-swap, the Routines pane's `cron.manage`, REST profile
//! delete, the hidden-session filters, and every branch of the Bot Chat find-or-create port
//! (`canonical-chat.ts:323-721`). Every frame the core sends is checked against the contract, and
//! every answer the fake gives is checked against the contract's result schema.

mod support;

use hermes_core::{
    BotMetaPatch, BotMetaSaveOutcome, CreateSessionOptions, HermesError, ProfileConfigureRequest, ProfileCreateRequest, RoutineAction,
};
use serde_json::{json, Value};
use support::fake::{base64_encode, FakeProfile};
use support::{client_with, connected, gateway, FakeGateway, FakeOptions};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest-of-a-png";

fn bot(fake: &FakeGateway, name: &str, apply: impl FnOnce(&mut FakeProfile)) {
    fake.with(|s| {
        let mut p = FakeProfile::new(name);
        apply(&mut p);
        s.profiles_mut().push(p);
    });
}

fn bot_chat(fake: &FakeGateway, sid: &str, profile: &str, apply: impl FnOnce(&mut support::fake::FakeSession)) {
    fake.add_session(sid, profile);
    fake.with(|s| {
        let row = s.sessions.get_mut(sid).unwrap();
        row.title = Some("Bot Chat".into());
        row.hidden = true;
        row.push_message("user", "hello bot");
        apply(row);
    });
}

fn meta_of(fake: &FakeGateway, name: &str) -> (Value, i64) {
    fake.with(|s| {
        let p = s.profiles_mut().iter().find(|p| p.name == name).unwrap().clone();
        (p.ui_meta.get("hermes-bots").cloned().unwrap_or(Value::Null), p.revisions.get("hermes-bots").and_then(Value::as_i64).unwrap_or(0))
    })
}

fn refused_with(method: &str, code: i64, message: &str, data: Value) -> FakeOptions {
    let mut options = FakeOptions::default();
    options.refuse.insert(method.into(), (code, message.into(), data));
    options
}

// MARK: - Sessions: create / list extensions and hidden rows (R5)

/// `session.create` carries `title`, `hidden` and `follow_profile_config` (the keys the canonical
/// adapter already allowed, `canonical.rs` `prepare_create`); a titled `session.list` sends no
/// `scope` (`session_controls.py:585-586` refuses one) and finds hidden rows with `include_hidden`.
#[tokio::test]
async fn sessions_are_created_titled_and_hidden_and_listed_by_title() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let options = CreateSessionOptions {
        title: Some("Bot Chat".into()),
        hidden: Some(true),
        follow_profile_config: Some(true),
        ..CreateSessionOptions::default()
    };
    let made = client.create_session("g1".into(), Some("work".into()), options).await.unwrap();
    let create = &fake.requests("session.create")[0];
    assert_eq!((create["title"].clone(), create["hidden"].clone(), create["follow_profile_config"].clone()), (json!("Bot Chat"), json!(true), json!(true)));
    assert!(fake.with(|s| s.sessions[&made.session_id].hidden && s.sessions[&made.session_id].follow_profile_config));

    let found = client.list_sessions("g1".into(), Some("work".into()), None, Some(200), Some("Bot Chat".into()), true).await.unwrap();
    assert_eq!(found.iter().map(|r| r.session_id.as_str()).collect::<Vec<_>>(), [made.session_id.as_str()]);
    let list = fake.requests("session.list").pop().unwrap();
    assert!(list.get("scope").is_none() && list["include_hidden"] == true && list["title"] == "Bot Chat", "{list}");
    // Without a title the scope rides as before and hidden rows stay out.
    let live = client.list_sessions("g1".into(), Some("work".into()), Some("live".into()), Some(50), None, false).await.unwrap();
    assert!(live.is_empty(), "a hidden session is not in the live feed: {live:?}");
    assert!(fake.requests("session.list").pop().unwrap().get("include_hidden").is_none());
    fake.assert_contract();
}

/// R5: both feeds the sidebar reads leave hidden sessions out unless `include_hidden`
/// (`session_controls.py:619-621` live, `session_listing.py:66-67` stored), and the sidebar never
/// asks for them, so a Bot Chat (live or closed) never shows in the Sessions sidebar.
#[tokio::test]
async fn the_sidebar_never_lists_hidden_bot_chats() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    bot_chat(&fake, "closed-chat", "default", |_| {});
    let options = CreateSessionOptions { title: Some("Bot Chat".into()), hidden: Some(true), ..CreateSessionOptions::default() };
    client.create_session("g1".into(), Some("work".into()), options).await.unwrap();
    fake.add_session("visible", "default");
    let sidebar = client.sidebar("g1".into(), 50).await.unwrap();
    let all: Vec<&str> = sidebar.iter().flat_map(|p| p.sessions.iter().map(|r| r.session_id.as_str())).collect();
    assert_eq!(all, ["visible"], "hidden chats are not listed: {all:?}");
    assert!(fake.requests("session.list").iter().all(|r| r.get("include_hidden").is_none()));
    fake.assert_contract();
}

// MARK: - Profiles

/// `profiles.list` rows keep `display_name`, `description`, `ui_meta` (typed `hermes-bots`),
/// `ui_meta_revisions`, `has_avatar`, `previous_names` and, with session fields, the canonical Bot
/// Chat row and the newest conversation (`methods_profiles.py:155-296`).
#[tokio::test]
async fn the_roster_keeps_ui_meta_revisions_and_the_canonical_session() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    bot(&fake, "research", |p| {
        p.display_name = "Research Buddy".into();
        p.description = "Reads papers".into();
        p.previous_names = vec!["reader".into()];
        p.ui_meta.insert("hermes-bots".into(), json!({"title": "Scout", "color": "#ff0000", "shape": "hexagon", "hidden": true, "pinned": true, "created": 1700000000000.0}));
        p.revisions.insert("hermes-bots".into(), json!(4));
        p.avatar = Some(("png".into(), PNG.to_vec()));
    });
    bot_chat(&fake, "chat-r", "research", |_| {});
    let roster = client.bot_roster("g1".into()).await.unwrap();
    assert!(roster.bot_mode_protocol);
    assert_eq!(roster.install_id.as_deref(), Some("inst-1"), "the backend's identity rides along (review P3-5)");
    assert_eq!(roster.profiles.first().map(|p| p.name.as_str()), Some("default"), "default first");
    let r = roster.profiles.iter().find(|p| p.name == "research").unwrap();
    let meta = r.bot_meta.clone().unwrap();
    assert_eq!((meta.title.as_deref(), meta.color.as_deref(), meta.shape.as_deref(), meta.hidden, meta.pinned), (Some("Scout"), Some("#ff0000"), Some("hexagon"), true, true));
    assert_eq!((r.bot_meta_revision, r.has_avatar, r.display_name.as_deref(), r.description.as_deref()), (Some(4), true, Some("Research Buddy"), Some("Reads papers")));
    assert_eq!(r.previous_names, ["reader"]);
    let canonical = r.canonical_session.clone().unwrap();
    assert_eq!((canonical.id.as_str(), canonical.resolved_id.as_deref(), canonical.root_title.as_deref()), ("chat-r", Some("chat-r"), Some("Bot Chat")));
    assert!(serde_json::from_str::<Value>(r.ui_meta_json.as_deref().unwrap()).unwrap()["hermes-bots"]["title"] == "Scout");
    let fresh = roster.profiles.iter().find(|p| p.name == "work").unwrap();
    assert_eq!((fresh.bot_meta_revision, fresh.bot_meta.is_none(), fresh.canonical_session.is_none()), (Some(0), true, true));
    // The sidebar's own read asks no session fields and still keeps the metadata.
    let listed = client.list_profiles("g1".into()).await.unwrap();
    assert!(listed.iter().find(|p| p.name == "research").unwrap().bot_meta.is_some());
    let asks = fake.requests("profiles.list");
    assert_eq!((asks[0].get("include_sessions"), asks[1]["include_sessions"].clone()), (None, json!(false)));
    fake.assert_contract();
}

/// `profiles.describe` / `configure` for the editor: SOUL, description and model; a guarded model
/// answers `confirm_required`, writes nothing, and lands on the confirmed resend
/// (`methods_profiles.py:553-572`). An unknown profile is the owner's 4064.
#[tokio::test]
async fn the_editor_reads_and_writes_soul_description_and_model() {
    let (fake, client, _) = connected(FakeOptions { guarded_models: vec!["opus-max".into()], ..FakeOptions::default() }).await;
    bot(&fake, "coder", |p| {
        p.soul = "# Coder".into();
        p.model = Some("base".into());
        p.provider = Some("acme".into());
    });
    let details = client.describe_profile("g1".into(), "coder".into()).await.unwrap();
    assert_eq!((details.soul.as_str(), details.model.as_str(), details.model_provider.as_str()), ("# Coder", "base", "acme"));
    let write = ProfileConfigureRequest { soul: Some("# New soul".into()), description: Some(" Writes code ".into()), ..Default::default() };
    let outcome = client.configure_profile("g1".into(), "coder".into(), write).await.unwrap();
    assert!(outcome.ok && outcome.applied["soul"] && outcome.applied["description"]);
    assert_eq!(fake.with(|s| s.profiles_mut().iter().find(|p| p.name == "coder").map(|p| (p.soul.clone(), p.description.clone()))).unwrap(), ("# New soul".into(), "Writes code".into()));

    let pick = |confirm| ProfileConfigureRequest { model: Some("opus-max".into()), provider: Some("acme".into()), confirm_expensive_model: confirm, ..Default::default() };
    let asked = client.configure_profile("g1".into(), "coder".into(), pick(false)).await.unwrap();
    assert!(asked.confirm_required && asked.confirm_message.unwrap().contains("expensive") && !asked.applied.contains_key("model"));
    assert_eq!(client.describe_profile("g1".into(), "coder".into()).await.unwrap().model, "base", "nothing written yet");
    let confirmed = client.configure_profile("g1".into(), "coder".into(), pick(true)).await.unwrap();
    assert!(!confirmed.confirm_required && confirmed.applied["model"]);
    assert_eq!(fake.requests("profiles.configure").last().unwrap()["confirm_expensive_model"], true);

    let missing = client.describe_profile("g1".into(), "ghost".into()).await.unwrap_err();
    assert!(matches!(&missing, HermesError::Rpc { code: 4064, message } if message.contains("not found")), "{missing:?}");
    fake.assert_contract();
}

/// A bot-meta save is the patch over the server's CURRENT namespace, never a local copy
/// (`data.ts:367-421`), with `ui_meta_expected_revisions`. Another writer landing first is a CAS
/// conflict: the save re-reads (keeping the other writer's field) and tries again, three times in
/// all, then reports `Failed`.
#[tokio::test]
async fn bot_meta_saves_are_compare_and_swap_with_three_tries() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    bot(&fake, "scout", |p| {
        p.ui_meta.insert("hermes-bots".into(), json!({"title": "Scout", "sectionId": "s1", "chat": "dead-pointer", "shape": "cloud"}));
        p.ui_meta.insert("other-plugin".into(), json!({"x": 1}));
        p.revisions.insert("hermes-bots".into(), json!(2));
    });
    let patch = BotMetaPatch { title: Some("Scout II".into()), pinned: Some(true), ..Default::default() };
    let saved = client.save_bot_meta("g1".into(), "scout".into(), patch.clone()).await.unwrap();
    assert_eq!(saved, BotMetaSaveOutcome::Persisted { revision: Some(3) });
    let (meta, revision) = meta_of(&fake, "scout");
    assert_eq!((meta, revision), (json!({"title": "Scout II", "sectionId": "s1", "pinned": true, "shape": "cloud"}), 3), "the dead pointer goes, other fields stay");
    let write = fake.requests("profiles.configure").pop().unwrap();
    assert_eq!(write["ui_meta"]["hermes-bots"]["shape"], "cloud", "a stored shape is no longer edited but is kept for other clients");
    assert_eq!(write["ui_meta_expected_revisions"], json!({"hermes-bots": 2}));
    assert!(write["ui_meta"].get("other-plugin").is_none(), "only this plugin's namespace is written");

    // One race: the retry reads the winner's write and keeps its field.
    fake.with(|s| s.options.meta_races = 1);
    let saved = client.save_bot_meta("g1".into(), "scout".into(), BotMetaPatch { hidden: Some(true), ..Default::default() }).await.unwrap();
    assert_eq!(saved, BotMetaSaveOutcome::Persisted { revision: Some(5) });
    let (meta, _) = meta_of(&fake, "scout");
    assert_eq!((meta["hidden"].clone(), meta["groups"].clone(), meta["title"].clone()), (json!(true), json!(["their-room"]), json!("Scout II")));
    let tries: Vec<Value> = fake.requests("profiles.configure").iter().rev().take(2).map(|r| r["ui_meta_expected_revisions"]["hermes-bots"].clone()).collect();
    assert_eq!(tries, [json!(4), json!(3)], "the second try presents the re-read revision");

    // Three races in a row: no fourth try, and the outcome says it did not apply.
    fake.with(|s| s.options.meta_races = 3);
    let before = fake.requests("profiles.configure").len();
    let saved = client.save_bot_meta("g1".into(), "scout".into(), BotMetaPatch { pinned: Some(false), ..Default::default() }).await.unwrap();
    assert_eq!(saved, BotMetaSaveOutcome::Failed);
    assert_eq!(fake.requests("profiles.configure").len() - before, 3);
    assert_eq!(meta_of(&fake, "scout").0["pinned"], true, "nothing of the lost save landed");
    fake.assert_contract();
}

/// The owner's 64 KB cap is `len(json.dumps(incoming))` (`methods_profiles.py:506`: `", "` / `": "`
/// separators, `ensure_ascii`): 15 000 accented letters are 30 KB of UTF-8 but 90 KB as Python
/// writes them, so the write does not apply and the save says so (review P3-2).
#[tokio::test]
async fn a_bot_meta_save_over_the_owners_size_cap_does_not_apply() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let patch = BotMetaPatch { description: Some("é".repeat(15_000)), ..Default::default() };
    assert_eq!(client.save_bot_meta("g1".into(), "default".into(), patch).await.unwrap(), BotMetaSaveOutcome::Failed);
    assert_eq!(meta_of(&fake, "default"), (Value::Null, 0), "nothing landed");
    let small = BotMetaPatch { description: Some("é".repeat(1_000)), ..Default::default() };
    assert!(matches!(client.save_bot_meta("g1".into(), "default".into(), small).await.unwrap(), BotMetaSaveOutcome::Persisted { .. }));
    fake.assert_contract();
}

/// A gateway that does not serve `profiles.configure` (-32601) is the documented legacy case,
/// not a failure; one that does not answer the read is unreachable.
#[tokio::test]
async fn bot_meta_saves_tell_an_old_gateway_from_an_unreachable_one() {
    let fake = FakeGateway::start(refused_with("profiles.configure", -32601, "unknown method: profiles.configure", json!({"reason": "unknown_method"}))).await;
    let (client, _) = client_with(&[gateway("g1", &fake.endpoint(), Some("tkt"))]);
    client.connect("g1".into()).await.unwrap();
    let saved = client.save_bot_meta("g1".into(), "default".into(), BotMetaPatch { title: Some("Hermes".into()), ..Default::default() }).await.unwrap();
    assert_eq!(saved, BotMetaSaveOutcome::Unsupported);
    let down = FakeGateway::start(refused_with("profiles.list", 5061, "state.db is locked", Value::Null)).await;
    let (client, _) = client_with(&[gateway("g2", &down.endpoint(), Some("tkt"))]);
    client.connect("g2".into()).await.unwrap();
    let saved = client.save_bot_meta("g2".into(), "default".into(), BotMetaPatch::default()).await.unwrap();
    assert!(matches!(&saved, BotMetaSaveOutcome::Unreachable { message } if message.contains("locked")), "{saved:?}");
    assert!(down.requests("profiles.configure").is_empty());
}

/// `profiles.create` as desktop's create and duplicate send it (`create-dialog.tsx:520-547`,
/// `profile-ops.ts:377-381`): shared auth, the composed SOUL, `clone_from` for a duplicate, and
/// `report` for the receipt. A taken name is the owner's 4062 with its message.
#[tokio::test]
async fn bots_are_created_duplicated_and_their_receipt_read() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let request = ProfileCreateRequest {
        name: "scout".into(),
        description: Some("Finds things".into()),
        soul: Some("# Scout".into()),
        report: true,
        ..Default::default()
    };
    let made = client.create_profile("g1".into(), request).await.unwrap();
    assert!(made.soul_written && !made.receipt_unreadable);
    let receipt = made.receipt.unwrap();
    assert_eq!((receipt.source_label.as_str(), receipt.mirrored["auth"].as_str(), receipt.served_now), ("fresh", "shared", Some(true)));
    let sent = fake.requests("profiles.create").pop().unwrap();
    assert_eq!((sent["share_auth"].clone(), sent["report"].clone(), sent.get("clone_from")), (json!(true), json!(true), None));

    let copy = ProfileCreateRequest { name: "scout-2".into(), clone_from: Some("scout".into()), description: Some("Finds things".into()), ..Default::default() };
    let duplicate = client.create_profile("g1".into(), copy).await.unwrap();
    assert!(duplicate.receipt.is_none() && !duplicate.receipt_unreadable);
    assert_eq!(fake.with(|s| s.profiles_mut().iter().find(|p| p.name == "scout-2").map(|p| p.soul.clone())).as_deref(), Some("# Scout"));

    let taken = client.create_profile("g1".into(), ProfileCreateRequest { name: "scout".into(), ..Default::default() }).await.unwrap_err();
    assert!(matches!(&taken, HermesError::Rpc { code: 4062, message } if message.contains("already exists")), "{taken:?}");
    // The intro turn's readiness probe (`create-dialog.tsx:657-665`): only an explicit `ok: false` counts.
    assert_eq!(client.bot_runtime_problem("g1".into(), "scout".into()).await, None);
    fake.with(|s| s.profiles_mut().iter_mut().find(|p| p.name == "scout-2").unwrap().provider = Some("none".into()));
    assert!(client.bot_runtime_problem("g1".into(), "scout-2".into()).await.unwrap().contains("provider"));
    assert_eq!(fake.requests("setup.runtime_check")[0], json!({"profile": "scout"}));
    let blank = client.create_profile("g1".into(), ProfileCreateRequest { name: "  ".into(), ..Default::default() }).await.unwrap_err();
    assert!(matches!(blank, HermesError::InvalidConfig { .. }), "refused before the wire");
    assert_eq!(fake.requests("profiles.create").len(), 3);
    fake.assert_contract();
}

/// The avatar asset (`methods_profiles.py:416-468`): a PNG data URL round-trips; the owner's
/// limits come back as its errors (over 2 MB 4069, not an image 4070, bad base64 4068); `clear`
/// removes it.
#[tokio::test]
async fn avatars_are_stored_read_and_cleared_within_the_owners_limits() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let data = format!("data:image/png;base64,{}", base64_encode(PNG));
    assert_eq!(client.set_profile_avatar("g1".into(), "work".into(), Some(data.clone())).await.unwrap(), PNG.len() as u64);
    let read = client.get_profile_avatar("g1".into(), "work".into()).await.unwrap();
    assert_eq!((read.found, read.mime.as_deref(), read.data.as_deref()), (true, Some("image/png"), Some(data.as_str())));

    for (payload, code) in [
        (format!("data:image/png;base64,{}", base64_encode(&[PNG, &vec![0u8; 2_000_001]].concat())), 4069),
        (format!("data:image/png;base64,{}", base64_encode(b"GIF89a....")), 4070),
        ("data:image/png;base64,***".to_owned(), 4068),
    ] {
        let err = client.set_profile_avatar("g1".into(), "work".into(), Some(payload)).await.unwrap_err();
        assert!(matches!(&err, HermesError::Rpc { code: c, .. } if *c == code), "{code}: {err:?}");
    }
    assert!(client.get_profile_avatar("g1".into(), "work".into()).await.unwrap().found, "a refused upload leaves the old one");
    client.set_profile_avatar("g1".into(), "work".into(), None).await.unwrap();
    assert!(!client.get_profile_avatar("g1".into(), "work".into()).await.unwrap().found);
    assert_eq!(fake.requests("profiles.set_asset").last().unwrap()["clear"], true);
    fake.assert_contract();
}

/// Delete is `DELETE /api/profiles/{name}` only (no `cli.exec`). An absent profile
/// is already gone; `default` is refused before the wire; a pending identity settlement is a
/// partial success with its retry command; a ticket gateway (no REST) is refused with a message.
#[tokio::test]
async fn bots_are_deleted_over_rest_only() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let mut ticketed = gateway("t1", &fake.endpoint(), Some("tkt"));
    ticketed.credential_kind = "ticket".into();
    let (client, _) = client_with(&[gateway("g1", &fake.endpoint(), Some("tkt")), ticketed]);
    client.connect("g1".into()).await.unwrap();
    client.connect("t1".into()).await.unwrap();
    bot(&fake, "old", |_| {});
    bot(&fake, "pending", |_| {});
    bot_chat(&fake, "old-chat", "old", |_| {});

    let refused = client.delete_profile("t1".into(), "old".into()).await.unwrap_err();
    assert!(matches!(&refused, HermesError::Unavailable { message } if message.contains("REST")), "{refused:?}");
    let gone = client.delete_profile("g1".into(), "old".into()).await.unwrap();
    assert!(!gone.already_absent && !gone.settlement_pending);
    assert!(fake.with(|s| !s.profiles_mut().iter().any(|p| p.name == "old") && !s.sessions.contains_key("old-chat")));
    assert!(client.delete_profile("g1".into(), "old".into()).await.unwrap().already_absent, "a second delete finds it gone");
    let default = client.delete_profile("g1".into(), "Default".into()).await.unwrap_err();
    assert!(matches!(default, HermesError::Unavailable { .. }));
    fake.with(|s| s.options.profile_delete_pending = true);
    let partial = client.delete_profile("g1".into(), "pending".into()).await.unwrap();
    assert!(partial.settlement_pending && partial.retry_command.unwrap().contains("profile delete pending"));
    let deletes = fake.with(|s| s.http.iter().map(|(l, _)| l.clone()).filter(|l| l.starts_with("DELETE /api/profiles/")).collect::<Vec<_>>());
    assert_eq!(deletes.len(), 3, "{deletes:?}");
    assert!(fake.methods().iter().all(|m| m != "cli.exec"));
    fake.assert_contract();
}

// MARK: - Routines

/// The Routines pane's calls (`cron.tsx:107-166,507-531`): `cron.manage list` with
/// `include_disabled` and the bot's profile (the owner says `scoped`), a legacy delegated routine
/// paused on the way, pause / resume / remove by `name: job_id`, and the owner's tool-level
/// failure (`success: false`) raised as an error.
#[tokio::test]
async fn routines_are_listed_paused_resumed_and_removed_with_cron_manage() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.with(|s| {
        s.routines.insert("scout".into(), vec![
            json!({"job_id": "j1", "name": "Morning digest", "schedule": "every day at 08:00", "enabled": true, "state": "scheduled",
                "prompt_preview": "Summarise the news", "next_run_at": "2026-11-13T08:00:00+00:00"}),
            json!({"job_id": "j2", "name": "[bot:scout] Old", "schedule": "every 1440m", "enabled": true, "state": "scheduled",
                "prompt_preview": "You are running the scheduled routine \"Old\" for scout"}),
            json!({"job_id": "j3", "name": "Paused one", "schedule": "every 60m", "enabled": false, "state": "paused", "prompt_preview": "x"}),
        ]);
    });
    let list = client.bot_routines("g1".into(), "scout".into()).await.unwrap();
    assert_eq!(list.scoped.as_deref(), Some("scout"));
    assert_eq!(list.jobs.iter().map(|j| (j.job_id.as_str(), j.enabled)).collect::<Vec<_>>(), [("j1", true), ("j2", false), ("j3", false)]);
    assert_eq!(list.paused_legacy, ["j2"]);
    let asks = fake.requests("cron.manage");
    assert_eq!((asks[0]["action"].clone(), asks[0]["include_disabled"].clone(), asks[0]["profile"].clone()), (json!("list"), json!(true), json!("scout")));
    assert_eq!((asks[1]["action"].clone(), asks[1]["name"].clone()), (json!("pause"), json!("j2")));

    let paused = client.bot_routine_action("g1".into(), "scout".into(), "j1".into(), RoutineAction::Pause).await.unwrap().unwrap();
    assert_eq!((paused.enabled, paused.state.as_deref()), (false, Some("paused")));
    let resumed = client.bot_routine_action("g1".into(), "scout".into(), "j1".into(), RoutineAction::Resume).await.unwrap().unwrap();
    assert!(resumed.enabled);
    assert!(client.bot_routine_action("g1".into(), "scout".into(), "j3".into(), RoutineAction::Remove).await.unwrap().is_none());
    let unknown = client.bot_routine_action("g1".into(), "scout".into(), "j3".into(), RoutineAction::Remove).await.unwrap_err();
    assert!(matches!(&unknown, HermesError::Unavailable { message } if message.contains("not found")), "{unknown:?}");
    assert_eq!(client.bot_routines("g1".into(), "scout".into()).await.unwrap().jobs.len(), 2);
    fake.assert_contract();
}

// MARK: - Bot Chat find-or-create (`canonical-chat.ts:323-721`)

/// An existing chat is found by exact title on the bot's profile, hidden included; its lineage tip
/// is what opens, and nothing is created.
#[tokio::test]
async fn an_existing_bot_chat_is_found_by_title_and_never_recreated() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    bot(&fake, "scout", |_| {});
    bot_chat(&fake, "chat-1", "scout", |_| {});
    let open = client.open_bot_chat("g1".into(), "scout".into(), None, true).await.unwrap().unwrap();
    assert_eq!((open.session_id.as_str(), open.registry_id.as_str(), open.created, open.snapshot.is_none()), ("chat-1", "chat-1", false, true));
    let list = &fake.requests("session.list")[0];
    assert_eq!((list["title"].clone(), list["limit"].clone(), list["include_hidden"].clone(), list["profile"].clone()), (json!("Bot Chat"), json!(200), json!(true), json!("scout")));
    assert!(list.get("scope").is_none());
    assert!(fake.requests("session.create").is_empty() && fake.requests("session.info").is_empty());
    fake.assert_contract();
}

/// No chat and no roster pointer: `session.create {title, hidden, follow_profile_config}` on the
/// bot's profile, then the early `session.title` (a rename at the new session's revision), so the
/// registry names it before any turn. The caller owns the kickoff.
#[tokio::test]
async fn a_bot_without_a_chat_gets_one_titled_hidden_and_following_its_profile() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    bot(&fake, "scout", |_| {});
    let open = client.open_bot_chat("g1".into(), "scout".into(), None, true).await.unwrap().unwrap();
    assert!(open.created && open.titled && !open.adopted);
    let snapshot = open.snapshot.unwrap();
    assert_eq!(snapshot.session_id, open.session_id);
    let create = &fake.requests("session.create")[0];
    assert_eq!((create["title"].clone(), create["hidden"].clone(), create["follow_profile_config"].clone(), create["profile"].clone()),
               (json!("Bot Chat"), json!(true), json!(true), json!("scout")));
    let rename = fake.requests("session.mutate").pop().unwrap();
    assert_eq!((rename["operation"].clone(), rename["payload"].clone()), (json!("rename"), json!({"title": "Bot Chat"})));
    assert!(fake.is_subscribed(&open.session_id), "the new chat is attached");
    // The next open finds it: one chat, never two.
    let again = client.open_bot_chat("g1".into(), "scout".into(), None, true).await.unwrap().unwrap();
    assert_eq!((again.session_id, again.created), (open.session_id, false));
    assert_eq!(fake.requests("session.create").len(), 1);
    fake.assert_contract();
}

/// Fail closed: a thrown `session.list` is never "no chat" (minting then forks the forever chat).
#[tokio::test]
async fn a_failed_registry_lookup_never_creates_a_chat() {
    let fake = FakeGateway::start(refused_with("session.list", 4001, "session_busy", json!({"reason": "session_busy"}))).await;
    let (client, _) = client_with(&[gateway("g1", &fake.endpoint(), Some("tkt"))]);
    client.connect("g1".into()).await.unwrap();
    let err = client.open_bot_chat("g1".into(), "default".into(), Some("chat-x".into()), true).await.unwrap_err();
    assert!(matches!(&err, HermesError::Unavailable { message } if message.contains("not starting a new chat")), "{err:?}");
    assert!(fake.requests("session.create").is_empty() && fake.requests("session.info").is_empty());
}

/// Batch 5 residual 6: the re-lookup after a create fails. The new chat may already hold the title
/// (the next open adopts it), so the message says to try again instead of "not starting a new chat".
#[tokio::test]
async fn a_failed_lookup_after_the_create_says_to_try_again() {
    let mut options = FakeOptions::default();
    options.refuse_from.insert("session.list".into(), (1, (4001, "session_busy".into(), json!({"reason": "session_busy"}))));
    let (fake, client, _) = connected(options).await;
    let err = client.open_bot_chat("g1".into(), "default".into(), None, true).await.unwrap_err();
    let HermesError::Unavailable { message } = &err else { panic!("{err:?}") };
    // The app wraps it as "Could not open <name>’s chat. Try again. (…)" (review P3-3: one "Try again", the display name).
    assert_eq!(message, "The new Bot Chat could not be confirmed.");
    assert_eq!(fake.requests("session.create").len(), 1);
    assert_eq!(fake.requests("session.detach").len(), 1, "the unconfirmed chat is released");
    assert!(fake.requests("prompt.submit").is_empty());
    fake.assert_contract();
}

/// An empty lookup with the roster's pointer: the pointer is probed (`session.info`). Still a live
/// "Bot Chat" → the lookup lied, fail closed; missing (`not_found`), archived or retitled →
/// confirmed absence, mint; any other probe failure → fail closed (#98383, #139779).
#[tokio::test]
async fn an_empty_lookup_probes_the_roster_pointer_before_minting() {
    // Live: the title lookup answered nothing although the chat is there.
    let (fake, client, _) = connected(FakeOptions::default()).await;
    bot_chat(&fake, "live-chat", "default", |s| s.title = Some("Bot Chat ".into()));
    // The registry lookup is exact ("Bot Chat " is not it); the probe trims, so the pointer is live.
    let err = client.open_bot_chat("g1".into(), "default".into(), Some("live-chat".into()), true).await.unwrap_err();
    assert!(matches!(&err, HermesError::Unavailable { message } if message.contains("Could not confirm")), "{err:?}");
    assert_eq!(fake.requests("session.info")[0], json!({"session_id": "live-chat", "profile": "default"}));
    assert!(fake.requests("session.create").is_empty());

    // Missing, archived, retitled: absence is confirmed and a chat is made.
    for (pointer, setup) in [
        ("gone", Box::new(|_: &FakeGateway| {}) as Box<dyn Fn(&FakeGateway)>),
        ("archived", Box::new(|f: &FakeGateway| bot_chat(f, "archived", "work", |s| s.archived = true))),
        ("retitled", Box::new(|f: &FakeGateway| bot_chat(f, "retitled", "work", |s| s.title = None))),
    ] {
        let (fake, client, _) = connected(FakeOptions::default()).await;
        setup(&fake);
        let open = client.open_bot_chat("g1".into(), "work".into(), Some(pointer.into()), true).await.unwrap().unwrap();
        assert!(open.created, "{pointer}");
        assert_eq!(fake.requests("session.info").len(), 1, "{pointer}");
        fake.assert_contract();
    }

    // A probe that fails for another reason (a backend mid-restart) stays closed.
    let fake = FakeGateway::start(refused_with("session.info", 4001, "profile_mismatch", json!({"reason": "profile_mismatch"}))).await;
    let (client, _) = client_with(&[gateway("g1", &fake.endpoint(), Some("tkt"))]);
    client.connect("g1".into()).await.unwrap();
    let err = client.open_bot_chat("g1".into(), "default".into(), Some("p".into()), true).await.unwrap_err();
    assert!(matches!(err, HermesError::Unavailable { .. }));
    assert!(fake.requests("session.create").is_empty());
}

/// ADOPT-BEFORE-MINT (`canonical-chat.ts:583-605`): another writer took the title between this
/// lookup and the early title write. The registry is consulted again and the winner opened; the
/// stray empty session is detached and never prompted into. Review P2-2: through the canonical
/// owner's `session.mutate rename` a taken title is a plain `ValueError` that comes back as
/// `-32603 internal error` (`hermes_state_titles.py:179`, `ws.py:494-497`), with no "already in
/// use" text to match; a legacy sidecar's 4022 carries the text in `message`
/// (`methods_session.py:1236-1237`). Both adopt.
#[tokio::test]
async fn a_taken_title_adopts_the_winner_and_drops_the_stray_whatever_the_error_says() {
    for legacy in [false, true] {
        let options = FakeOptions { title_race: Some("their-chat".into()), legacy_title_errors: legacy, ..FakeOptions::default() };
        let (fake, client, _) = connected(options).await;
        let open = client.open_bot_chat("g1".into(), "default".into(), None, true).await.unwrap().unwrap();
        assert_eq!((open.session_id.as_str(), open.created, open.adopted), ("their-chat", false, true), "legacy={legacy}");
        let refusals = fake.with(|s| s.errors_sent.clone());
        let (method, error) = refusals.first().cloned().expect("the title write was refused");
        assert_eq!(method, "session.mutate");
        if legacy {
            assert_eq!(error["code"], json!(4022));
            assert!(error["message"].as_str().unwrap().contains("already in use"));
        } else {
            assert_eq!((error["code"].clone(), error["message"].clone()), (json!(-32603), json!("internal error")));
        }
        assert_eq!(fake.requests("session.create").len(), 1);
        assert_eq!(fake.requests("session.detach").len(), 1, "the stray subscription is released");
        assert!(fake.requests("prompt.submit").is_empty(), "nothing is sent into the stray");
        assert_eq!(fake.requests("session.list").len(), 2, "looked up again before adopting");
        fake.assert_contract();
    }
}

/// Review P2-2: a canonical owner resolves a titled create under its lock and answers with the
/// chat the profile already holds (`session_controls.py:507,515,547`) — here another writer's,
/// landed after this client's lookup. That chat has history: it is not new (no intro may go
/// into it), and no title write or stray detach follows.
#[tokio::test]
async fn a_titled_create_answered_with_an_existing_chat_is_not_new() {
    let (fake, client, _) = connected(FakeOptions { chat_appears_before_create: Some("their-chat".into()), ..FakeOptions::default() }).await;
    let open = client.open_bot_chat("g1".into(), "default".into(), None, true).await.unwrap().unwrap();
    assert_eq!((open.session_id.as_str(), open.created, open.message_count), ("their-chat", false, Some(2)));
    assert!(open.snapshot.is_some(), "attached by the create: the app adopts it and reads its history");
    assert!(fake.requests("session.mutate").is_empty() && fake.requests("session.detach").is_empty());
    fake.assert_contract();
}

/// A background re-resume (`session.reclaimed`, `plugin.tsx:656-705`) never mints: a miss is
/// `None`, and an existing chat is found as usual.
#[tokio::test]
async fn a_background_reopen_finds_but_never_mints() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    assert!(client.open_bot_chat("g1".into(), "default".into(), None, false).await.unwrap().is_none());
    assert!(fake.requests("session.create").is_empty());
    bot_chat(&fake, "chat-d", "default", |_| {});
    assert_eq!(client.open_bot_chat("g1".into(), "default".into(), None, false).await.unwrap().unwrap().session_id, "chat-d");
}

// MARK: - The batched sidebar route (Batch 4 P3-7)

/// `GET /api/profiles/sessions/sidebar` caches a good answer for 5 s (`profiles.py:241,317-376`)
/// but never one carrying `errors`, so Retry after a failed scan reads the recovered store at once;
/// a store the route latched as corrupt is named in `storage` and reported as damaged
/// (`rest_sidebar` → `profile_list_failure`'s corrupt branch).
#[tokio::test]
async fn the_batched_sidebar_is_cached_except_failures_and_names_a_corrupt_store() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    fake.with(|s| {
        s.sessions.get_mut("s1").unwrap().push_message("user", "hi");
    });
    let pinned = |client: &std::sync::Arc<hermes_core::HermesClient>| {
        let client = client.clone();
        async move {
            let sidebar = client.sidebar("g1".into(), 10).await.unwrap();
            let default = sidebar.into_iter().find(|p| p.profile.name == "default").unwrap();
            (default.sessions.iter().find(|r| r.session_id == "s1").map(|r| r.pinned), default.messaging_error)
        }
    };
    assert_eq!(pinned(&client).await, (Some(false), None));
    fake.with(|s| s.sessions.get_mut("s1").unwrap().pinned = true);
    assert_eq!(pinned(&client).await, (Some(false), None), "within 5 s the route answers its cached scan");
    fake.expire_sidebar_cache();
    assert_eq!(pinned(&client).await, (Some(true), None));

    // A failed scan is not cached: the next read after recovery is fresh.
    fake.expire_sidebar_cache();
    fake.with(|s| s.profile_errors.insert("default".into(), "database is locked".into()));
    assert!(pinned(&client).await.1.unwrap().contains("could not be read"));
    fake.with(|s| s.profile_errors.clear());
    assert_eq!(pinned(&client).await, (Some(true), None), "Retry reads the recovered store at once");

    fake.expire_sidebar_cache();
    fake.with(|s| s.corrupt_profiles.insert("default".into()));
    let (flag, why) = pinned(&client).await;
    assert!(why.unwrap().contains("damaged"));
    assert_eq!(flag, Some(false), "the socket rows stay, unflagged");
    fake.assert_contract();
}
