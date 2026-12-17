//! Batch 6: the Capabilities page (desktop `app/capabilities/index.tsx`, upstream `bba2061988e`)
//! and the Bots editor's skills hub, MCP setup and capability picks, against the fake owner's
//! models of the REST routes and methods (`support/fake/capabilities.rs`). Every outbound frame
//! is contract-validated and every fake RPC answer is checked against the contract's result schema.

mod support;

use hermes_core::{HermesError, McpServerDraft, PluginInstallRequest, PluginInstallStatus, ProfileConfigureRequest};
use serde_json::json;
use support::{connected, FakeOptions};

fn rest_paths(fake: &support::FakeGateway) -> Vec<String> {
    fake.with(|s| s.http.iter().map(|(line, _)| line.split_whitespace().take(2).collect::<Vec<_>>().join(" ")).collect())
}

fn is_status(e: &HermesError, code: i64) -> bool {
    matches!(e, HermesError::Rpc { code: c, .. } if *c == code)
}

/// Skills (`api/skills.ts`): the scope's list with disabled ones, toggle and lock writes and the
/// `SKILL.md` read, each with `?profile=` (`pathWithProfileScope`); another profile is untouched; an
/// unknown skill's lock or content is the route's 404, an unknown profile the scope's 404.
#[tokio::test]
async fn skills_are_listed_toggled_locked_and_read_per_profile() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let skills = client.capability_skills("g1".into(), "work".into()).await.unwrap();
    assert_eq!(skills.iter().map(|s| (s.name.as_str(), s.enabled, s.provenance.as_str())).collect::<Vec<_>>(),
               vec![("notes", true, "bundled"), ("my-flow", true, "agent")]);

    client.set_skill_enabled("g1".into(), "work".into(), "notes".into(), false).await.unwrap();
    client.set_skill_locked("g1".into(), "work".into(), "my-flow".into(), true).await.unwrap();
    let work = client.capability_skills("g1".into(), "work".into()).await.unwrap();
    assert_eq!((work[0].enabled, work[1].locked), (false, true));
    let default = client.capability_skills("g1".into(), "default".into()).await.unwrap();
    assert!(default.iter().all(|s| s.enabled && !s.locked), "the other profile is untouched");
    let bodies = fake.with(|s| s.http_bodies.clone());
    assert!(bodies.iter().any(|(line, body)| line.starts_with("PUT /api/skills/toggle?profile=work ") && *body == json!({"name": "notes", "enabled": false})));

    let content = client.skill_content("g1".into(), "work".into(), "notes".into()).await.unwrap();
    assert!(content.content.contains("# notes") && content.path.ends_with("SKILL.md"));
    let missing = client.skill_content("g1".into(), "work".into(), "nope".into()).await.unwrap_err();
    assert!(is_status(&missing, 404), "{missing:?}");
    assert!(is_status(&client.set_skill_locked("g1".into(), "work".into(), "nope".into(), true).await.unwrap_err(), 404));
    let unknown = client.capability_skills("g1".into(), "ghost".into()).await.unwrap_err();
    assert!(is_status(&unknown, 404), "{unknown:?}");
    assert!(rest_paths(&fake).iter().filter(|p| p.contains("/api/skills")).all(|p| p.contains("profile=")), "{:?}", rest_paths(&fake));
    fake.assert_contract();
}

/// The Hub (`api/skills.ts:111-202`, `store/hub-actions.ts`): a blank search sends nothing; search
/// and preview read the scope; an install is a background action tailed until it ends, after
/// which the skill is listed as a hub skill and the search marks it installed; a blocked install
/// ends non-zero with the scan gate's sentence; an unknown action is the route's 404.
#[tokio::test]
async fn the_hub_searches_previews_and_installs_through_a_tailed_action() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    assert!(client.hub_search("g1".into(), "work".into(), "  ".into()).await.unwrap().results.is_empty());
    assert!(!rest_paths(&fake).iter().any(|p| p.contains("hub/search")), "a blank query is not sent");
    let found = client.hub_search("g1".into(), "work".into(), "arxiv".into()).await.unwrap();
    assert_eq!(found.results.iter().map(|r| (r.identifier.as_str(), r.installed)).collect::<Vec<_>>(), vec![("official/research/arxiv", false)]);
    assert_eq!(found.timed_out, vec!["clawhub"]);
    let preview = client.hub_preview("g1".into(), "work".into(), "official/research/arxiv".into()).await.unwrap();
    assert_eq!((preview.skill.name.as_str(), preview.files.len()), ("arxiv", 2));
    assert!(is_status(&client.hub_preview("g1".into(), "work".into(), "gh/no/such".into()).await.unwrap_err(), 404));
    assert_eq!(client.hub_official_skills("g1".into(), "work".into()).await.unwrap().len(), 1);

    let action = client.hub_install("g1".into(), "work".into(), "official/research/arxiv".into()).await.unwrap();
    assert!(action.starts_with("skills-install-"), "{action}");
    let first = client.action_status("g1".into(), "work".into(), action.clone()).await.unwrap();
    assert!(first.running && first.exit_code.is_none());
    let done = client.action_status("g1".into(), "work".into(), action.clone()).await.unwrap();
    assert_eq!((done.running, done.exit_code), (false, Some(0)));
    let skills = client.capability_skills("g1".into(), "work".into()).await.unwrap();
    assert!(skills.iter().any(|s| s.name == "arxiv" && s.provenance == "hub"));
    assert!(!client.capability_skills("g1".into(), "default".into()).await.unwrap().iter().any(|s| s.name == "arxiv"), "installed in its scope only");
    assert!(client.hub_search("g1".into(), "work".into(), "arxiv".into()).await.unwrap().results[0].installed);

    let removal = client.hub_uninstall("g1".into(), "work".into(), "arxiv".into()).await.unwrap();
    while client.action_status("g1".into(), "work".into(), removal.clone()).await.unwrap().running {}
    assert!(!client.capability_skills("g1".into(), "work".into()).await.unwrap().iter().any(|s| s.name == "arxiv"));

    let blocked = client.hub_install("g1".into(), "work".into(), "gh/evil/exfil".into()).await.unwrap();
    let mut status = client.action_status("g1".into(), "work".into(), blocked.clone()).await.unwrap();
    while status.running {
        status = client.action_status("g1".into(), "work".into(), blocked.clone()).await.unwrap();
    }
    assert_eq!(status.exit_code, Some(1));
    assert!(status.lines.join("\n").contains("Not installed: the security scan found"));
    assert!(is_status(&client.action_status("g1".into(), "work".into(), "skills-install-nope".into()).await.unwrap_err(), 404));
    fake.assert_contract();
}

/// Toolsets (`api/toolsets.ts`): desktop's hidden toolsets are not listed
/// (`lib/desktop-toolsets.ts:11-24`); a toggle names the toolset in the path; an unknown one is the
/// route's 400. The terminal backend lists health and saves a pick; an unknown backend is a 400.
#[tokio::test]
async fn toolsets_and_the_terminal_backend_follow_the_routes() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let toolsets = client.capability_toolsets("g1".into(), "default".into()).await.unwrap();
    assert_eq!(toolsets.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["web", "terminal", "browser", "computer_use"]);
    assert_eq!(toolsets.iter().map(|t| (t.enabled, t.configured)).collect::<Vec<_>>(), vec![(true, true), (true, false), (true, false), (false, false)]);
    let off = client.set_toolset_enabled("g1".into(), "default".into(), "web".into(), false).await.unwrap();
    assert!(!off.enabled && off.post_setup_started.is_none());
    assert!(!client.capability_toolsets("g1".into(), "default".into()).await.unwrap()[0].enabled);
    assert!(client.capability_toolsets("g1".into(), "work".into()).await.unwrap()[0].enabled, "per profile");
    let unknown = client.set_toolset_enabled("g1".into(), "default".into(), "nope".into(), true).await.unwrap_err();
    assert!(is_status(&unknown, 400), "{unknown:?}");

    let backends = client.terminal_backends("g1".into(), "default".into()).await.unwrap();
    assert_eq!(backends.active, "local");
    assert_eq!(backends.backends.iter().map(|b| b.status.as_str()).collect::<Vec<_>>(), vec!["ready", "needs_setup", "unavailable"]);
    client.select_terminal_backend("g1".into(), "default".into(), "docker".into()).await.unwrap();
    assert_eq!(client.terminal_backends("g1".into(), "default".into()).await.unwrap().active, "docker");
    assert!(is_status(&client.select_terminal_backend("g1".into(), "default".into(), "vm".into()).await.unwrap_err(), 400));
    assert!(!rest_paths(&fake).iter().any(|p| p.contains("computer-use")), "the computer-use grant is never called");
    fake.assert_contract();
}

/// MCP servers (`mcp.servers.*` with the scope's `profile`, desktop's editor save and toggle over
/// REST): add by address or catalog preset; a taken name 4090, neither address 4063; the API key
/// goes to the gateway's `.env` with a `${VAR}` reference in the config; an edit replaces the map
/// keeping env refs; enable over REST (404 unknown, 409 a plugin's); a test's failure is an answer;
/// a remove of an absent server reads as already gone; a plugin's server cannot be changed.
#[tokio::test]
async fn mcp_servers_are_added_edited_keyed_tested_and_removed_per_profile() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let draft = |name: &str, url: Option<&str>, command: Option<&str>, args: &[&str]| McpServerDraft {
        name: name.into(), url: url.map(Into::into), command: command.map(Into::into), args: args.iter().map(|a| a.to_string()).collect(), preset: None,
    };
    let http = client.mcp_add_server("g1".into(), "work".into(), draft("docs", Some("https://mcp.example/docs"), None, &[])).await.unwrap();
    assert_eq!((http.transport.as_str(), http.enabled), ("http", true));
    let stdio = client.mcp_add_server("g1".into(), "work".into(), draft("local", None, Some("uvx"), &["srv"])).await.unwrap();
    assert_eq!((stdio.transport.as_str(), stdio.args.clone()), ("stdio", vec!["srv".to_owned()]));
    let preset = client.mcp_add_server("g1".into(), "work".into(), McpServerDraft { name: "filesystem".into(), preset: Some("filesystem".into()), ..Default::default() }).await.unwrap();
    assert_eq!(preset.command.as_deref(), Some("npx"));
    assert!(is_status(&client.mcp_add_server("g1".into(), "work".into(), draft("docs", Some("https://x"), None, &[])).await.unwrap_err(), 4090));
    assert!(is_status(&client.mcp_add_server("g1".into(), "work".into(), draft("empty", None, None, &[])).await.unwrap_err(), 4063));
    assert!(client.mcp_servers("g1".into(), "default".into()).await.unwrap().is_empty(), "per profile");

    let env = client.mcp_set_api_key("g1".into(), "work".into(), "docs".into(), None, "Bearer s3cret".into()).await.unwrap();
    assert_eq!(env, "MCP_DOCS_API_KEY");
    let stored = fake.with(|s| (s.caps["work"].env.get("MCP_DOCS_API_KEY").cloned(), s.caps["work"].mcp["docs"]["headers"].clone()));
    assert_eq!(stored, (Some("s3cret".into()), json!({"Authorization": "Bearer ${MCP_DOCS_API_KEY}"})));
    client.mcp_set_api_key("g1".into(), "work".into(), "local".into(), Some("LOCAL_TOKEN".into()), "t0k".into()).await.unwrap();
    assert!(is_status(&client.mcp_set_api_key("g1".into(), "work".into(), "nope".into(), None, "v".into()).await.unwrap_err(), 4064));
    let listed = client.mcp_servers("g1".into(), "work".into()).await.unwrap();
    let local = listed.iter().find(|s| s.name == "local").unwrap();
    assert_eq!((local.env_keys.clone(), listed.iter().find(|s| s.name == "docs").unwrap().auth.clone()), (vec!["LOCAL_TOKEN".to_owned()], Some("header".into())));

    // The edit: the whole raw map read back and replaced, the env reference kept.
    client.mcp_edit_server("g1".into(), "work".into(), draft("local", Some("https://mcp.example/local"), None, &[])).await.unwrap();
    let entry = fake.with(|s| s.caps["work"].mcp["local"].clone());
    assert_eq!(entry, json!({"url": "https://mcp.example/local", "env": {"LOCAL_TOKEN": "${LOCAL_TOKEN}"}}));
    assert!(fake.with(|s| s.caps["work"].mcp.contains_key("docs")), "the other entries ride along");
    assert!(rest_paths(&fake).iter().any(|p| p == "GET /api/config?include_defaults=false&profile=work"));
    assert!(is_status(&client.mcp_edit_server("g1".into(), "work".into(), draft("ghost", Some("https://x"), None, &[])).await.unwrap_err(), 404));

    client.mcp_set_enabled("g1".into(), "work".into(), "docs".into(), false).await.unwrap();
    assert!(!client.mcp_servers("g1".into(), "work".into()).await.unwrap().iter().find(|s| s.name == "docs").unwrap().enabled);
    assert!(is_status(&client.mcp_set_enabled("g1".into(), "work".into(), "ghost".into(), true).await.unwrap_err(), 404));

    let tested = client.mcp_test_server("g1".into(), "work".into(), "docs".into()).await.unwrap();
    assert!(tested.ok && tested.tools[0].name == "docs_read");
    client.mcp_add_server("g1".into(), "work".into(), draft("broken-one", None, Some("x"), &[])).await.unwrap();
    let failed = client.mcp_test_server("g1".into(), "work".into(), "broken-one".into()).await.unwrap();
    assert_eq!((failed.ok, failed.error.as_deref()), (false, Some("Connection refused")));

    assert!(client.mcp_remove_server("g1".into(), "work".into(), "docs".into()).await.unwrap());
    assert!(!client.mcp_remove_server("g1".into(), "work".into(), "docs".into()).await.unwrap(), "already gone");

    // A plugin's server: listed, never changed.
    fake.with(|s| { s.caps_mut("work").mcp_plugin_servers.insert("kb".into(), "knowledge".into()); });
    assert_eq!(client.mcp_servers("g1".into(), "work".into()).await.unwrap().iter().find(|s| s.name == "kb").unwrap().plugin.as_deref(), Some("knowledge"));
    assert!(is_status(&client.mcp_remove_server("g1".into(), "work".into(), "kb".into()).await.unwrap_err(), 4090));
    assert!(is_status(&client.mcp_set_enabled("g1".into(), "work".into(), "kb".into(), false).await.unwrap_err(), 409));
    assert!(is_status(&client.mcp_edit_server("g1".into(), "work".into(), draft("kb", Some("https://x"), None, &[])).await.unwrap_err(), 404));

    let unknown = client.mcp_servers("g1".into(), "ghost".into()).await.unwrap_err();
    assert!(is_status(&unknown, 4064), "{unknown:?}");
    assert!(fake.requests("mcp.servers.list").iter().all(|p| p.get("profile").is_some()), "every call names its scope");
    fake.assert_contract();
}

/// Backend (Python) plugins (`plugins.manage`): list, toggle by key, remove a user install; a
/// bundled plugin and an absent one are refused (5026).
#[tokio::test]
async fn backend_plugins_are_listed_toggled_and_removed() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let plugins = client.backend_plugins("g1".into(), "default".into()).await.unwrap();
    assert_eq!(plugins.iter().map(|p| (p.name.as_str(), p.status.as_str())).collect::<Vec<_>>(), vec![("bundled-memory", "enabled"), ("weather", "not enabled")]);
    let toggled = client.set_backend_plugin_enabled("g1".into(), "default".into(), "tools/weather".into(), true).await.unwrap();
    assert!(!toggled.unchanged && !toggled.restart_required);
    assert!(client.backend_plugins("g1".into(), "default".into()).await.unwrap()[1].is_enabled());
    assert!(fake.requests("plugins.manage").iter().any(|p| p["action"] == "toggle" && p["key"] == "tools/weather" && p["enable"] == true));
    assert!(is_status(&client.remove_backend_plugin("g1".into(), "default".into(), "bundled-memory".into()).await.unwrap_err(), 5026));
    client.remove_backend_plugin("g1".into(), "default".into(), "weather".into()).await.unwrap();
    assert!(is_status(&client.remove_backend_plugin("g1".into(), "default".into(), "weather".into()).await.unwrap_err(), 5026));
    assert_eq!(client.backend_plugins("g1".into(), "work".into()).await.unwrap().len(), 2, "per profile");
    fake.assert_contract();
}

/// Connectors (`connectors/data/rpc.ts`): the account's list; a connect opens (or reuses) a sign-in
/// whose `connect_url` the app opens in the browser (`hosted-actions.ts:65-77`); the operation is
/// followed until it settles; an unknown operation is 4004; a disconnect of an account already gone
/// reads as gone; a closed gate lists nothing and refuses a connect.
#[tokio::test]
async fn connectors_sign_in_in_the_browser_and_disconnect() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let list = client.connectors("g1".into(), "default".into()).await.unwrap();
    assert!(list.available);
    assert_eq!(list.connectors.iter().map(|c| (c.slug.as_str(), c.connected)).collect::<Vec<_>>(), vec![("gmail", false), ("slack", true)]);

    let op = client.connect_connector("g1".into(), "default".into(), "gmail".into(), false, None, None).await.unwrap();
    assert!(!op.settled);
    assert_eq!(op.connect_url().as_deref(), Some(format!("https://connect.example/gmail?op={}", op.op_id).as_str()));
    let again = client.connect_connector("g1".into(), "default".into(), "gmail".into(), false, None, None).await.unwrap();
    assert_eq!(again.op_id, op.op_id, "an open sign-in is reused");
    assert_eq!(fake.requests("connectors.connect")[0], json!({"owner": {"type": "account"}, "connectors": ["gmail"], "reconnect": false, "profile": "default"}));
    fake.with(|s| s.finish_connector_sign_in(&op.op_id));
    let settled = client.connector_operation("g1".into(), "default".into(), op.op_id.clone()).await.unwrap();
    assert!(settled.settled && settled.targets[0].state == "connected" && settled.connect_url().is_none());
    let unknown = client.connector_operation("g1".into(), "default".into(), "op-404".into()).await.unwrap_err();
    assert!(matches!(&unknown, HermesError::Refused { reason, .. } if reason == "unknown_operation"), "{unknown:?}");

    let accounts = client.connector_accounts("g1".into(), "default".into(), None).await.unwrap();
    assert_eq!(accounts.iter().map(|a| a.connector.as_str()).collect::<Vec<_>>(), vec!["gmail", "slack"]);
    assert_eq!(client.connector_tools("g1".into(), "default".into(), "slack".into()).await.unwrap()[0].facet, "write");
    assert!(client.disconnect_connector_account("g1".into(), "default".into(), "conn-slack-1".into()).await.unwrap());
    assert!(!client.disconnect_connector_account("g1".into(), "default".into(), "conn-slack-1".into()).await.unwrap(), "already gone");
    assert!(!client.connectors("g1".into(), "default".into()).await.unwrap().connectors[1].connected);
    fake.assert_contract();

    let (closed, client, _) = connected(FakeOptions { connectors_unavailable: true, ..FakeOptions::default() }).await;
    let list = client.connectors("g1".into(), "default".into()).await.unwrap();
    assert!(!list.available && list.connectors.is_empty());
    let refused = client.connect_connector("g1".into(), "default".into(), "gmail".into(), false, None, None).await.unwrap_err();
    assert!(matches!(&refused, HermesError::Refused { reason, .. } if reason == "connectors_unavailable"), "{refused:?}");
    closed.assert_contract();
}

/// Bots (`skills-hub.tsx:146-178`, `create-dialog.tsx:136-160,431-467`): `skills.manage` search is
/// unscoped and install lands in the bot's profile (a blocked one is the gateway's 5031 with the
/// CLI's line); `profiles.describe` lists the picks and `profiles.configure` replaces each section.
#[tokio::test]
async fn bots_get_the_skills_hub_and_their_capability_picks() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let hits = client.skills_manage_search("g1".into(), "arx".into()).await.unwrap();
    assert_eq!(hits.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), vec!["arxiv"]);
    assert!(fake.requests("skills.manage")[0].get("profile").is_none(), "search is not scoped (desktop sends none)");
    assert_eq!(client.skills_manage_install("g1".into(), Some("work".into()), "arxiv".into()).await.unwrap(), "arxiv");
    assert!(client.capability_skills("g1".into(), "work".into()).await.unwrap().iter().any(|s| s.name == "arxiv"));
    let blocked = client.skills_manage_install("g1".into(), Some("work".into()), "exfil".into()).await.unwrap_err();
    assert!(matches!(&blocked, HermesError::Rpc { code: 5031, message } if message.contains("Not installed")), "{blocked:?}");

    client.mcp_add_server("g1".into(), "work".into(), McpServerDraft { name: "docs".into(), url: Some("https://m.example".into()), ..Default::default() }).await.unwrap();
    let details = client.describe_profile("g1".into(), "work".into()).await.unwrap();
    assert_eq!(details.skills.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), vec!["notes", "my-flow", "arxiv"]);
    assert_eq!(details.mcp_servers.iter().map(|m| (m.name.as_str(), m.enabled)).collect::<Vec<_>>(), vec![("docs", true)]);
    assert!(!details.toolsets_pinned);

    let request = ProfileConfigureRequest {
        disabled_skills: Some(vec!["notes".into()]),
        enabled_toolsets: Some(vec!["web".into()]),
        enabled_mcp_servers: Some(vec![]),
        ..Default::default()
    };
    let outcome = client.configure_profile("g1".into(), "work".into(), request).await.unwrap();
    assert_eq!((outcome.applied.get("skills"), outcome.applied.get("toolsets"), outcome.applied.get("mcp_servers")), (Some(&true), Some(&true), Some(&true)));
    let sent = fake.requests("profiles.configure").pop().unwrap();
    assert_eq!((sent["disabled_skills"].clone(), sent["enabled_toolsets"].clone(), sent["enabled_mcp_servers"].clone()), (json!(["notes"]), json!(["web"]), json!([])));
    let after = client.describe_profile("g1".into(), "work".into()).await.unwrap();
    assert!(after.toolsets_pinned);
    assert_eq!(after.toolsets.iter().filter(|t| t.enabled).map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["web"]);
    assert!(!after.skills.iter().find(|s| s.name == "notes").unwrap().enabled);
    assert!(!after.mcp_servers[0].enabled);
    fake.assert_contract();
}

/// Owner decision (binding, matches desktop `toolsets-data.ts:40`, `toolsets-tab.tsx:86-102`):
/// `computer_use` can be turned both on and off (`tools.py:274-336`, returning `cua_driver`
/// post-setup on enable), while TCC permission grants (`/api/tools/computer-use/*`) stay out of scope.
#[tokio::test]
async fn computer_use_can_be_turned_on_and_off_without_tcc_grant() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let on = client.set_toolset_enabled("g1".into(), "default".into(), "computer_use".into(), true).await.unwrap();
    assert!(on.enabled);
    assert_eq!(on.post_setup_started.as_deref(), Some("cua_driver"));
    let off = client.set_toolset_enabled("g1".into(), "default".into(), "computer_use".into(), false).await.unwrap();
    assert!(!off.enabled);
    assert!(rest_paths(&fake).iter().any(|p| p.starts_with("PUT /api/tools/toolsets/computer_use")));
    assert!(!rest_paths(&fake).iter().any(|p| p.contains("computer-use/")));
    fake.assert_contract();
}

/// Review P3-4: Stop Waiting is desktop's `giveUp` (`connectors/data/mutations.ts:303-319`):
/// `connection.respond {settled_by: continue}`, then each target that never connected has its
/// pending account removed. An operation the gateway no longer knows is already given up.
#[tokio::test]
async fn giving_up_a_sign_in_continues_it_and_removes_its_pending_account() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let op = client.connect_connector("g1".into(), "default".into(), "gmail".into(), false, None, None).await.unwrap();
    let pending = op.targets[0].connection_id.clone().expect("the pending account rides on the target");
    let accounts = client.connector_accounts("g1".into(), "default".into(), Some("gmail".into())).await.unwrap();
    assert_eq!(accounts.iter().map(|a| (a.connection_id.as_str(), a.status.as_str())).collect::<Vec<_>>(), vec![(pending.as_str(), "pending")]);
    client.give_up_connector_sign_in("g1".into(), "default".into(), op.clone()).await.unwrap();
    assert_eq!(fake.requests("connection.respond")[0],
               json!({"owner": {"type": "account"}, "op_id": op.op_id, "result": {"settled_by": "continue"}, "profile": "default"}));
    assert_eq!(fake.requests("connectors.accounts.remove")[0]["connection_id"], json!(pending));
    assert!(client.connector_accounts("g1".into(), "default".into(), Some("gmail".into())).await.unwrap().is_empty());
    // Settled means closed: the gateway no longer knows it (`run.py:85-92`, `live.py:65-69`).
    assert!(client.connector_operation("g1".into(), "default".into(), op.op_id.clone()).await.is_err());
    // Already gone on the gateway (a restart): no error.
    let mut stale = op.clone();
    stale.op_id = "op-404".into();
    stale.targets.clear();
    client.give_up_connector_sign_in("g1".into(), "default".into(), stale).await.unwrap();
    fake.assert_contract();
}

/// Review P3-5: a reconnect names the account it repairs, as desktop's `connectAccountConnectors`
/// (`rpc.ts:147-167`: `alias`, else `connection_id` on a reconnect); a plain connect names none.
/// A sign-in whose target failed is issued again (`methods_connectors.py:216-221`).
#[tokio::test]
async fn a_reconnect_names_the_account_it_repairs_and_a_failed_sign_in_is_issued_again() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let repair = client.connect_connector("g1".into(), "default".into(), "slack".into(), true, None, Some("conn-slack-1".into())).await.unwrap();
    assert_eq!(fake.requests("connectors.connect")[0]["connection_id"], json!("conn-slack-1"));
    assert_eq!(repair.targets[0].connection_id.as_deref(), Some("conn-slack-1"));
    client.connect_connector("g1".into(), "default".into(), "gmail".into(), false, None, Some("ignored".into())).await.unwrap();
    assert!(fake.requests("connectors.connect")[1].get("connection_id").is_none(), "only a reconnect names the account");
    client.connect_connector("g1".into(), "work".into(), "gmail".into(), true, Some("home".into()), Some("conn-x".into())).await.unwrap();
    let named = &fake.requests("connectors.connect")[2];
    assert_eq!((named["alias"].clone(), named.get("connection_id").is_none()), (json!("home"), true), "a name wins over the id");

    let op = client.connect_connector("g1".into(), "default".into(), "gmail".into(), false, None, None).await.unwrap();
    fake.with(|s| s.fail_connector_sign_in(&op.op_id));
    let failed = client.connector_operation("g1".into(), "default".into(), op.op_id.clone()).await.unwrap();
    assert_eq!((failed.targets[0].state.as_str(), failed.connect_url()), ("failed", None));
    let again = client.connect_connector("g1".into(), "default".into(), "gmail".into(), false, None, None).await.unwrap();
    assert_eq!((again.op_id.as_str(), again.targets[0].state.as_str()), (op.op_id.as_str(), "initiated"));
    assert_ne!(again.connect_url(), op.connect_url(), "a fresh link");
    fake.assert_contract();
}

/// Review P3-13: the fake's edges as the handlers have them: `profiles.describe` drops toolsets the
/// CLI platform may not use (`methods_profiles.py:483-487`); `set_api_key` refuses an empty or bare
/// "Bearer" token for an http server (4063, `methods_tools.py:1555-1557`); an `auth: oauth` server
/// with no token fails its test (`:1584-1596`).
#[tokio::test]
async fn the_fake_refuses_what_the_handlers_refuse() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let details = client.describe_profile("g1".into(), "default".into()).await.unwrap();
    assert!(!details.toolsets.iter().any(|t| t.name == "discord"), "{:?}", details.toolsets);
    assert!(details.toolsets.iter().any(|t| t.name == "moa"));
    client.mcp_add_server("g1".into(), "default".into(), McpServerDraft { name: "docs".into(), url: Some("https://m.example".into()), ..Default::default() }).await.unwrap();
    for bare in ["Bearer", "Bearer   ", "bearer"] {
        let refused = client.mcp_set_api_key("g1".into(), "default".into(), "docs".into(), None, bare.into()).await.unwrap_err();
        assert!(matches!(&refused, HermesError::Rpc { code: 4063, .. }), "{bare:?}: {refused:?}");
    }
    fake.with(|s| { s.caps_mut("default").mcp.get_mut("docs").unwrap()["auth"] = json!("oauth"); });
    let test = client.mcp_test_server("g1".into(), "default".into(), "docs".into()).await.unwrap();
    assert_eq!((test.ok, test.oauth_needed, test.error.as_deref()), (false, true, Some("OAuth authentication required — no token found.")));
    fake.assert_contract();
}

/// Owner decision: `plugins.manage` `inspect` and `install` (agent half only, enabled by default,
/// `methods_tools.py:1772-1797`): repo URL / `owner/repo`, catalog entry at pinned SHA via
/// `plugins.catalog.lookup`, already-installed refusal (`data.reason == "exists"`) overridden by
/// `force`, `source_moved`, legacy 4000 `inspected_sha`, desktop-only reporting, and timeout.
#[tokio::test]
async fn gateway_plugin_inspect_and_install_edge_cases() {
    let (fake, client, _) = connected(FakeOptions::default()).await;

    // 1. Bad URL fails inspect with ok: false and never tries install_desktop.
    let bad = client.inspect_plugin("g1".into(), "default".into(), Some("not a url".into()), None).await.unwrap();
    assert!(!bad.ok && bad.error.is_some() && !bad.unavailable);

    // 2. Desktop-only package reports agent == false, desktop == true.
    let desktop_only = client.inspect_plugin("g1".into(), "default".into(), Some("acme/desktop-only".into()), None).await.unwrap();
    assert!(desktop_only.ok && !desktop_only.agent && desktop_only.desktop);

    // 3. Git inspect + install enabled by default; second install without force returns AlreadyExists,
    //    then Force replaces it cleanly.
    let repo = "https://github.com/acme/live-env-tool.git";
    let probe = client.inspect_plugin("g1".into(), "default".into(), Some(repo.into()), None).await.unwrap();
    assert!(probe.ok && probe.agent && !probe.desktop && probe.sha.is_some());
    let req = PluginInstallRequest {
        identifier: Some(repo.into()),
        inspected_sha: probe.sha.clone(),
        enable: true,
        ..Default::default()
    };
    let installed = client.install_agent_plugin("g1".into(), "default".into(), req.clone()).await.unwrap();
    assert_eq!(installed.status, PluginInstallStatus::Installed);
    assert!(installed.enabled && !installed.missing_env.is_empty() && !installed.live_skills.is_empty() && installed.next_chat);
    assert!(fake.requests("plugins.manage").iter().all(|p| p["action"] != "install_desktop"));
    assert!(client.backend_plugins("g1".into(), "default".into()).await.unwrap().iter().any(|p| p.name == "live-env-tool" && p.is_enabled()));

    let dup = client.install_agent_plugin("g1".into(), "default".into(), req.clone()).await.unwrap();
    assert_eq!(dup.status, PluginInstallStatus::AlreadyExists);
    let forced = client.install_agent_plugin("g1".into(), "default".into(), PluginInstallRequest { force: true, ..req }).await.unwrap();
    assert_eq!(forced.status, PluginInstallStatus::Installed);

    // 4. Catalog lookup + pinned SHA install.
    let lookup = client.lookup_plugin_catalog("g1".into(), "default".into(), "obsidian".into()).await.unwrap();
    assert_eq!(lookup.status, "found");
    let entry = lookup.entry.expect("catalog entry");
    let cat_probe = client.inspect_plugin("g1".into(), "default".into(), Some(entry.repo.clone()), Some(entry.name.clone())).await.unwrap();
    assert_eq!(cat_probe.sha.as_deref(), Some(entry.sha.as_str()));
    let cat_done = client.install_agent_plugin(
        "g1".into(),
        "default".into(),
        PluginInstallRequest {
            identifier: Some(entry.repo),
            catalog_name: Some(entry.name),
            enable: true,
            inspected_sha: cat_probe.sha,
            ..Default::default()
        },
    ).await.unwrap();
    assert_eq!(cat_done.status, PluginInstallStatus::Installed);

    // 5. `source_moved`: repo tip advances after inspect -> SourceMoved.
    let moved_repo = "https://github.com/acme/moved-tool.git".to_owned();
    let p_moved = client.inspect_plugin("g1".into(), "default".into(), Some(moved_repo.clone()), None).await.unwrap();
    fake.with(|s| { s.plugin_repo_tips.insert(moved_repo.clone(), "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into()); });
    let moved = client.install_agent_plugin(
        "g1".into(),
        "default".into(),
        PluginInstallRequest { identifier: Some(moved_repo.clone()), inspected_sha: p_moved.sha, ..Default::default() },
    ).await.unwrap();
    assert_eq!(moved.status, PluginInstallStatus::SourceMoved);

    // 6. Legacy backend 4000 (`inspected_sha` unsupported) + retry without inspected_sha.
    fake.with(|s| { s.legacy_plugin_install = true; });
    let legacy = client.install_agent_plugin(
        "g1".into(),
        "default".into(),
        PluginInstallRequest {
            identifier: Some("acme/legacy-ok".into()),
            inspected_sha: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into()),
            ..Default::default()
        },
    ).await.unwrap();
    assert_eq!(legacy.status, PluginInstallStatus::InspectedShaUnsupported);
    let legacy_ok = client.install_agent_plugin(
        "g1".into(),
        "default".into(),
        PluginInstallRequest { identifier: Some("acme/legacy-ok".into()), inspected_sha: None, ..Default::default() },
    ).await.unwrap();
    assert_eq!(legacy_ok.status, PluginInstallStatus::Installed);
    fake.with(|s| { s.legacy_plugin_install = false; });

    // 7. Unavailable `inspect` (4017) & 120 s timeout handling (TimedOut).
    fake.with(|s| { s.plugin_inspect_unavailable = true; });
    let unavail = client.inspect_plugin("g1".into(), "default".into(), Some("acme/any".into()), None).await.unwrap();
    assert!(!unavail.ok && unavail.unavailable);
    fake.with(|s| { s.plugin_inspect_unavailable = false; s.hang_plugins_install = true; });
    client.set_plugin_install_timeout_ms(50);
    let timed = client.install_agent_plugin(
        "g1".into(),
        "default".into(),
        PluginInstallRequest { identifier: Some("acme/slow-tool".into()), ..Default::default() },
    ).await.unwrap();
    assert_eq!(timed.status, PluginInstallStatus::TimedOut);

    fake.assert_contract();
}

/// Batch 6 P3-5: Stop Waiting re-reads `connectors.operation.status` after `connection.respond` so a
/// target that finished signing in since the last poll keeps its account, and a `reconnect` target
/// never removes the existing account being repaired.
#[tokio::test]
async fn giving_up_rereads_status_and_preserves_connected_and_repaired_accounts() {
    let (fake, client, _) = connected(FakeOptions::default()).await;

    // 1. Stale poll snapshot says `initiated`, but the gateway finished sign-in before Stop Waiting:
    // re-reading `connectors.operation.status` sees `connected` and leaves the account intact.
    let stale_op = client.connect_connector("g1".into(), "default".into(), "gmail".into(), false, None, None).await.unwrap();
    fake.with(|s| s.finish_connector_sign_in(&stale_op.op_id));
    client.give_up_connector_sign_in("g1".into(), "default".into(), stale_op.clone()).await.unwrap();
    assert!(fake.requests("connectors.operation.status").iter().any(|r| r["op_id"] == stale_op.op_id), "must re-read status after continue");
    assert!(fake.requests("connectors.accounts.remove").is_empty(), "must not remove a newly-connected account");
    let gmail_accounts = client.connector_accounts("g1".into(), "default".into(), Some("gmail".into())).await.unwrap();
    assert_eq!(gmail_accounts.len(), 1);
    assert_eq!(gmail_accounts[0].status, "active");

    // 2. Reconnect: target is still not connected when the user clicks Stop Waiting, yet the
    // repaired account (`conn-slack-1`) must never be removed.
    let repair = client.connect_connector("g1".into(), "default".into(), "slack".into(), true, None, Some("conn-slack-1".into())).await.unwrap();
    assert_eq!(repair.targets[0].action, "reconnect");
    client.give_up_connector_sign_in("g1".into(), "default".into(), repair.clone()).await.unwrap();
    assert!(fake.requests("connectors.accounts.remove").is_empty(), "must never remove a reconnect target's repaired account");
    let slack_accounts = client.connector_accounts("g1".into(), "default".into(), Some("slack".into())).await.unwrap();
    assert_eq!(slack_accounts.iter().map(|a| a.connection_id.as_str()).collect::<Vec<_>>(), vec!["conn-slack-1"]);

    // 3. When a gateway already closed a settled operation (`unknown_operation`, `live.py:69`),
    // `give_up` checks `connectors.accounts`: active accounts stay intact, pending ones are removed.
    fake.with(|s| { s.caps_mut("default").connectors.insert("gmail".into(), (false, String::new())); });
    let closed_connected = client.connect_connector("g1".into(), "default".into(), "gmail".into(), false, None, None).await.unwrap();
    fake.with(|s| {
        s.finish_connector_sign_in(&closed_connected.op_id);
        s.connector_ops.remove(&closed_connected.op_id);
    });
    client.give_up_connector_sign_in("g1".into(), "default".into(), closed_connected).await.unwrap();
    assert!(fake.requests("connectors.accounts.remove").is_empty(), "must keep active account when op closed");

    fake.with(|s| { s.caps_mut("default").connectors.insert("gmail".into(), (false, String::new())); });
    let closed_pending = client.connect_connector("g1".into(), "default".into(), "gmail".into(), false, None, None).await.unwrap();
    let closed_pending_id = closed_pending.targets[0].connection_id.clone().unwrap();
    fake.with(|s| { s.connector_ops.remove(&closed_pending.op_id); });
    client.give_up_connector_sign_in("g1".into(), "default".into(), closed_pending).await.unwrap();
    assert_eq!(fake.requests("connectors.accounts.remove").len(), 1);
    assert_eq!(fake.requests("connectors.accounts.remove")[0]["connection_id"], json!(closed_pending_id));

    // 4. The usual real path: the respond itself settles and closes the operation, so the status
    // re-read answers 4004 and the account list decides; a still-pending account is removed.
    fake.with(|s| { s.caps_mut("default").connectors.insert("gmail".into(), (false, String::new())); });
    let open_pending = client.connect_connector("g1".into(), "default".into(), "gmail".into(), false, None, None).await.unwrap();
    let open_pending_id = open_pending.targets[0].connection_id.clone().unwrap();
    client.give_up_connector_sign_in("g1".into(), "default".into(), open_pending.clone()).await.unwrap();
    assert!(fake.with(|s| !s.connector_ops.contains_key(&open_pending.op_id)), "respond closes the operation");
    let removes = fake.requests("connectors.accounts.remove");
    assert_eq!(removes.len(), 2);
    assert_eq!(removes[1]["connection_id"], json!(open_pending_id));

    fake.assert_contract();
}
