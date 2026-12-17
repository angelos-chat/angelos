//! Batch 8 Slice 4: Cron Manage & Automation Blueprints connector tests
//! (`hermes_cli/web_routers/cron.py`, `apps/desktop/src/app/cron/*`).

mod support;

use hermes_core::{
    cron_blueprint_initial_values, cron_delivery_target_warning, cron_job_active_execution_id,
    cron_job_is_live_running, cron_remaining_stopping_ids, CronBlueprintSlotValue,
    CronJobAction, CronJobCreateInput, CronJobUpdatePatch, HermesError,
};
use serde_json::json;
use support::{connected, FakeOptions};

#[tokio::test(flavor = "current_thread")]
async fn cron_manage_create_update_profile_scope_and_targets() {
    let (_fake, client, _) = connected(FakeOptions::default()).await;
    let gw = "g1".to_owned();

    let targets = client
        .cron_delivery_targets(gw.clone(), Some("work".into()))
        .await
        .unwrap();
    assert_eq!(targets.len(), 3);
    assert!(cron_delivery_target_warning("telegram".into(), targets.clone()).is_none());
    let slack_warn = cron_delivery_target_warning("slack".into(), targets.clone()).unwrap();
    assert!(slack_warn.contains("SLACK_HOME_CHANNEL"), "{slack_warn}");

    let created = client
        .cron_job_create(
            gw.clone(),
            Some("work".into()),
            CronJobCreateInput {
                name: Some("Nightly audit".into()),
                prompt: "Check overnight logs".into(),
                schedule: "0 2 * * *".into(),
                deliver: Some("slack".into()),
                repeat: Some("3".into()),
                model: Some("claude-sonnet-4".into()),
                provider: Some("anthropic".into()),
                base_url: Some("https://proxy.example.com/v1/".into()),
                script: None,
                no_agent: false,
                timezone: Some("America/Los_Angeles".into()),
                catch_up: Some(true),
                paused: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(created.name.as_deref(), Some("Nightly audit"));
    assert_eq!(created.deliver, "slack");
    assert_eq!(created.base_url.as_deref(), Some("https://proxy.example.com/v1"));
    assert_eq!(created.repeat.as_deref(), Some("3"));
    assert_eq!(created.profile.as_deref(), Some("work"));
    assert!(created.enabled);

    // Per-profile scoping: `default` hides `work`'s job; `work` and `all` (`None`) include it.
    let work_jobs = client.cron_manage_jobs(gw.clone(), Some("work".into())).await.unwrap();
    assert_eq!(work_jobs.len(), 1);
    let default_jobs = client.cron_manage_jobs(gw.clone(), Some("default".into())).await.unwrap();
    assert!(default_jobs.is_empty());
    let all_jobs = client.cron_manage_jobs(gw.clone(), None).await.unwrap();
    assert_eq!(all_jobs.len(), 1);

    // Update: empty deliver normalizes to "local", clear_base_url clears override, enabled: false pauses.
    let updated = client
        .cron_job_update(
            gw.clone(),
            Some("work".into()),
            created.id.clone(),
            CronJobUpdatePatch {
                deliver: Some("".into()),
                clear_base_url: true,
                enabled: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.deliver, "local");
    assert_eq!(updated.base_url, None);
    assert!(!updated.enabled);
    assert_eq!(updated.state, "paused");

    // Existing pause/resume/delete actions work on the same job record.
    let resumed = client
        .cron_job_action(gw.clone(), "work".into(), created.id.clone(), CronJobAction::Resume)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resumed.state, "scheduled");

    let fetched = client
        .cron_manage_job(gw.clone(), Some("work".into()), created.id.clone())
        .await
        .unwrap();
    assert!(fetched.enabled);

    // Invalid empty prompt/schedule rejected locally.
    assert!(matches!(
        client
            .cron_job_create(
                gw,
                Some("work".into()),
                CronJobCreateInput {
                    name: None,
                    prompt: "  ".into(),
                    schedule: "0 9 * * *".into(),
                    deliver: None,
                    repeat: None,
                    model: None,
                    provider: None,
                    base_url: None,
                    script: None,
                    no_agent: false,
                    timezone: None,
                    catch_up: None,
                    paused: false,
                },
            )
            .await,
        Err(HermesError::InvalidConfig { .. })
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn cron_blueprints_list_instantiate_422_and_cancel_live_run() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let gw = "g1".to_owned();

    let blueprints = client.cron_blueprints(gw.clone(), Some("default".into())).await.unwrap();
    assert_eq!(blueprints.len(), 2);
    let morning = blueprints.iter().find(|b| b.key == "morning-brief").unwrap();
    let plugin_bp = blueprints.iter().find(|b| b.key == "digest:weekly").unwrap();
    assert_eq!(plugin_bp.source, "plugin");
    assert_eq!(plugin_bp.plugin.as_deref(), Some("digest"));

    let initial = cron_blueprint_initial_values(morning.fields.clone());
    let deliver_slot = initial.iter().find(|s| s.name == "deliver").unwrap();
    assert_eq!(deliver_slot.value, "local");

    // Empty required `time` triggers 422 with `422: ` prefix stripped.
    let err = client
        .cron_blueprint_instantiate(
            gw.clone(),
            Some("default".into()),
            "morning-brief".into(),
            vec![
                CronBlueprintSlotValue { name: "time".into(), value: "".into() },
                CronBlueprintSlotValue { name: "deliver".into(), value: "local".into() },
            ],
        )
        .await
        .unwrap_err();
    match err {
        HermesError::Rpc { code: 422, message } => {
            assert!(!message.starts_with("422:"), "{message}");
            assert!(message.contains("time"), "{message}");
        }
        other => panic!("expected 422 Rpc error, got {other:?}"),
    }

    let created = client
        .cron_blueprint_instantiate(gw.clone(), Some("default".into()), "morning-brief".into(), initial)
        .await
        .unwrap();
    assert_eq!(created.deliver, "local");
    assert!(!cron_job_is_live_running(created.clone()));

    // Cancelling while idle reports cancelled: false.
    let idle_cancel = client
        .cron_job_cancel(gw.clone(), Some("default".into()), created.id.clone())
        .await
        .unwrap();
    assert!(!idle_cancel.cancelled);

    // Seed a live running execution on the job, verify settle helpers & cancel transition.
    let job_id = created.id.clone();
    fake.with(|s| {
        let jobs = s.cron_jobs.as_array_mut().unwrap();
        let row = jobs.iter_mut().find(|j| j["id"] == job_id).unwrap();
        row["live_execution"] = json!({"id": "exec-42", "status": "running", "claimed_at": "2026-11-13T08:00:00Z"});
        row["latest_execution"] = row["live_execution"].clone();
    });

    let live_list = client.cron_manage_jobs(gw.clone(), Some("default".into())).await.unwrap();
    assert!(cron_job_is_live_running(live_list[0].clone()));
    assert_eq!(cron_job_active_execution_id(live_list[0].clone()), Some("exec-42".into()));
    assert_eq!(cron_remaining_stopping_ids(vec![job_id.clone()], live_list), vec![job_id.clone()]);

    let cancelled = client
        .cron_job_cancel(gw.clone(), Some("default".into()), job_id.clone())
        .await
        .unwrap();
    assert!(cancelled.cancelled);
    assert_eq!(cancelled.execution_id.as_deref(), Some("exec-42"));

    let settled_list = client.cron_manage_jobs(gw, Some("default".into())).await.unwrap();
    assert!(!cron_job_is_live_running(settled_list[0].clone()));
    assert!(cron_remaining_stopping_ids(vec![job_id], settled_list.clone()).is_empty());
    assert_eq!(settled_list[0].last_cancel_reason.as_deref(), Some("cancelled on request (Stop)"));
}

#[tokio::test(flavor = "current_thread")]
async fn cron_manage_old_gateway_maps_404_to_unavailable_while_resource_404_stays_404() {
    let (_fake, client, _) = connected(FakeOptions::default()).await;
    let err = client
        .cron_manage_job("g1".into(), Some("default".into()), "missing-job".into())
        .await
        .unwrap_err();
    assert!(matches!(err, HermesError::Rpc { code: 404, .. }), "got {err:?}");

    let (_old_fake, old_client, _) = connected(FakeOptions {
        no_settings_routes: true,
        ..FakeOptions::default()
    })
    .await;
    let gw = "g1".to_owned();
    assert!(matches!(
        old_client.cron_delivery_targets(gw.clone(), None).await,
        Err(HermesError::Unavailable { .. })
    ));
    assert!(matches!(
        old_client.cron_blueprints(gw.clone(), None).await,
        Err(HermesError::Unavailable { .. })
    ));
    assert!(matches!(
        old_client.cron_job_cancel(gw, None, "j1".into()).await,
        Err(HermesError::Unavailable { .. })
    ));
}

/// P1 #5: an SSH gateway's tickets reach one profile each and it refuses `?profile=all`
/// (`dashboard_auth/native_http.py:79-82`), so "all profiles" lists each profile with that
/// profile's own `native-http` grant and merges them as upstream does (`cron.py:116-156`).
#[tokio::test(flavor = "current_thread")]
async fn ssh_all_profiles_lists_each_profile_with_its_own_grant() {
    use support::control::{connected_ssh, grants_for, ROOT_HOME, WORK_HOME};
    let (fake, client, requests) = connected_ssh(FakeOptions::default()).await;
    fake.with(|s| {
        s.cron_jobs = json!([
            {"id": "j2", "name": "Work only", "prompt": "w", "schedule": "0 9 * * *", "profile": "work"},
            {"id": "j1", "name": "Copied", "prompt": "c", "schedule": "0 9 * * *", "profile": "work"},
            {"id": "j1", "name": "Original", "prompt": "o", "schedule": "0 9 * * *", "profile": "default"},
        ]);
    });

    let jobs = client.cron_manage_jobs("box".into(), None).await.unwrap();
    let mut seen: Vec<(String, String)> = jobs.iter().map(|j| (j.id.clone(), j.name.clone().unwrap_or_default())).collect();
    seen.sort();
    assert_eq!(seen, vec![("j1".into(), "Original".into()), ("j2".into(), "Work only".into())], "the default profile's copy wins");

    let mut lists = grants_for(&fake, &requests, "/api/cron/jobs");
    lists.sort();
    let want = |line: &str, home: &str| (line.to_owned(), "native-http".to_owned(), home.to_owned());
    assert_eq!(
        lists,
        vec![want("GET /api/cron/jobs?profile=default", ROOT_HOME), want("GET /api/cron/jobs?profile=work", WORK_HOME)]
    );
    assert!(fake.with(|s| s.http.iter().all(|(l, _)| !l.contains("profile=all"))));
}
