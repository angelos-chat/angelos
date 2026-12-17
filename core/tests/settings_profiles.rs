//! Batch 8 Slice 3: Profiles admin REST connector tests (`hermes_cli/web_routers/profiles.py`).

mod support;

use std::collections::HashMap;

use hermes_core::{is_valid_profile_slug, HermesError, ProfileRestCreateRequest};
use support::control::{connected_ssh, grants_for, ROOT_HOME, WORK_HOME};
use support::{connected, FakeOptions};

#[tokio::test(flavor = "current_thread")]
async fn profiles_crud_rename_soul_description_model_export_import() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let gw = "g1".to_owned();

    // Seeded profiles list includes `default` and `work`.
    let initial = client.profiles_list_rest(gw.clone()).await.unwrap();
    assert_eq!(initial.len(), 2);
    assert!(initial.iter().any(|p| p.name == "default" && p.is_default));
    assert!(initial.iter().any(|p| p.name == "work" && p.model.as_deref() == Some("m2")));

    // Invalid slugs and `default` are rejected locally before sending a request.
    assert!(matches!(
        client
            .profile_create_rest(
                gw.clone(),
                ProfileRestCreateRequest {
                    name: "Bad Slug".into(),
                    ..Default::default()
                },
            )
            .await,
        Err(HermesError::InvalidConfig { .. })
    ));
    assert!(matches!(
        client
            .profile_create_rest(
                gw.clone(),
                ProfileRestCreateRequest {
                    name: "default".into(),
                    ..Default::default()
                },
            )
            .await,
        Err(HermesError::InvalidConfig { .. })
    ));

    // Create custom profile with initial SOUL.md when server requires PUT /soul fallback.
    fake.with(|s| s.settings.force_create_soul_fallback = true);
    let created = client
        .profile_create_rest(
            gw.clone(),
            ProfileRestCreateRequest {
                name: "ops-1".into(),
                clone_from: Some("work".into()),
                provider: Some("anthropic".into()),
                model: Some("claude-sonnet".into()),
                soul: Some("# Ops Soul\nBe precise.".into()),
                clone_config: true,
                no_alias: false,
            },
        )
        .await
        .unwrap();
    assert!(created.ok);
    assert_eq!(created.name, "ops-1");
    assert!(created.soul_set, "fallback PUT /soul should mark soul_set = true");

    let soul = client.profile_soul_get(gw.clone(), "ops-1".into()).await.unwrap();
    assert!(soul.exists);
    assert_eq!(soul.content, "# Ops Soul\nBe precise.");

    // Rename `ops-1` -> `ops_v2`, preserving SOUL.md under new slug.
    let renamed = client
        .profile_rename(gw.clone(), "ops-1".into(), "ops_v2".into())
        .await
        .unwrap();
    assert!(renamed.ok);
    assert_eq!(renamed.old_name, "ops-1");
    assert_eq!(renamed.new_name, "ops_v2");
    assert_eq!(
        client.profile_soul_get(gw.clone(), "ops_v2".into()).await.unwrap().content,
        "# Ops Soul\nBe precise."
    );

    // Rename `default` sets presentation `display_name` while canonical `name` stays "default".
    let renamed_default = client
        .profile_rename(gw.clone(), "default".into(), "Primary Studio".into())
        .await
        .unwrap();
    assert_eq!(renamed_default.new_name, "default");
    assert_eq!(renamed_default.display_name, "Primary Studio");

    // Edit SOUL.md, description, model, and auto-describe (`overwrite` false vs true).
    client
        .profile_soul_set(gw.clone(), "ops_v2".into(), "# Updated Soul".into())
        .await
        .unwrap();
    client
        .profile_description_set(gw.clone(), "ops_v2".into(), "Manual summary".into())
        .await
        .unwrap();
    client
        .profile_model_set(
            gw.clone(),
            "ops_v2".into(),
            Some("openai".into()),
            Some("gpt-5".into()),
        )
        .await
        .unwrap();

    let blocked = client
        .profile_describe_auto(gw.clone(), "ops_v2".into(), false)
        .await
        .unwrap();
    assert!(!blocked.ok);
    assert_eq!(blocked.reason.as_deref(), Some("already_has_description"));

    let generated = client
        .profile_describe_auto(gw.clone(), "ops_v2".into(), true)
        .await
        .unwrap();
    assert!(generated.ok);
    assert!(generated.description_auto);
    assert!(generated.description.contains("ops_v2"));

    // Export, import, and setup CLI commands.
    // `extra_files` is a file-name-to-text map (`web_models.py:480-482`); a list is a 422.
    let exported = client
        .profile_export(
            gw.clone(),
            "ops_v2".into(),
            Some("/tmp/ops_v2.tar.gz".into()),
            HashMap::from([("desktop.json".to_owned(), "{\"theme\":\"dark\"}".to_owned())]),
        )
        .await
        .unwrap();
    assert!(exported.ok);
    assert_eq!(exported.archive, "/tmp/ops_v2.tar.gz");
    let sent = fake.with(|s| s.http_bodies.iter().rev().find(|(l, _)| l.contains("/export")).map(|(_, b)| b.clone()));
    assert_eq!(sent.unwrap()["extra_files"], serde_json::json!({"desktop.json": "{\"theme\":\"dark\"}"}));

    let imported = client
        .profile_import(
            gw.clone(),
            "/tmp/ops_v2.tar.gz".into(),
            Some("ops_copy".into()),
        )
        .await
        .unwrap();
    assert!(imported.ok);
    assert_eq!(imported.name, "ops_copy");

    assert_eq!(
        client.profile_setup_command(gw.clone(), "default".into()).await.unwrap(),
        "hermes setup"
    );
    assert_eq!(
        client.profile_setup_command(gw.clone(), "ops_v2".into()).await.unwrap(),
        "ops_v2 setup"
    );

    // Reused delete_profile refuses `default` and deletes custom profiles cleanly.
    assert!(client.delete_profile(gw.clone(), "default".into()).await.is_err());
    let deleted = client.delete_profile(gw.clone(), "ops_copy".into()).await.unwrap();
    assert!(!deleted.already_absent);
}

#[tokio::test(flavor = "current_thread")]
async fn profiles_map_missing_routes_to_gateway_too_old() {
    let opts = FakeOptions {
        no_settings_routes: true,
        ..Default::default()
    };
    let (_fake, client, _) = connected(opts).await;
    let gw = "g1".to_owned();

    assert!(is_valid_profile_slug("work-2".into()));
    let err = client.profiles_list_rest(gw.clone()).await.unwrap_err();
    match err {
        HermesError::Unavailable { message } => assert!(message.contains("too old"), "{message}"),
        other => panic!("expected Unavailable, got {other:?}"),
    }
    let soul_err = client
        .profile_soul_get(gw.clone(), "default".into())
        .await
        .unwrap_err();
    assert!(matches!(soul_err, HermesError::Unavailable { .. }));
}

/// P1 #5: over SSH each profile call rides the grant upstream redeems, minted for the profile its
/// path names (`dashboard_auth/native_http.py:79-111`, `_redeem_http_ticket` at 164-181): another
/// profile's SOUL/description/export reads that profile's `native-http` grant, create rides
/// `native-profile-create`, rename and delete ride `native-profile-registry` for their target.
#[tokio::test(flavor = "current_thread")]
async fn ssh_profile_calls_carry_the_grant_of_the_profile_they_name() {
    let (fake, client, requests) = connected_ssh(FakeOptions::default()).await;
    let gw = "box".to_owned();

    client.profiles_list_rest(gw.clone()).await.unwrap();
    client.profile_soul_get(gw.clone(), "work".into()).await.unwrap();
    client.profile_description_set(gw.clone(), "default".into(), "Main".into()).await.unwrap();
    client
        .profile_create_rest(gw.clone(), ProfileRestCreateRequest { name: "ops".into(), clone_config: true, ..Default::default() })
        .await
        .unwrap();
    client.profile_rename(gw.clone(), "default".into(), "Studio".into()).await.unwrap();
    client.profile_export(gw.clone(), "work".into(), None, HashMap::new()).await.unwrap();
    client.delete_profile(gw.clone(), "work".into()).await.unwrap();

    let rest: Vec<(String, String, String)> = grants_for(&fake, &requests, "/api/profiles")
        .into_iter()
        .filter(|(line, _, _)| !line.contains("/api/profiles/sessions"))
        .collect();
    let want = |line: &str, purpose: &str, home: &str| (line.to_owned(), purpose.to_owned(), home.to_owned());
    assert_eq!(
        rest,
        vec![
            want("GET /api/profiles", "native-http", ROOT_HOME),
            want("GET /api/profiles/work/soul", "native-http", WORK_HOME),
            want("PUT /api/profiles/default/description", "native-http", ROOT_HOME),
            want("POST /api/profiles", "native-profile-create", ROOT_HOME),
            want("PATCH /api/profiles/default", "native-profile-registry", ROOT_HOME),
            want("POST /api/profiles/work/export", "native-http", WORK_HOME),
            want("DELETE /api/profiles/work", "native-profile-registry", WORK_HOME),
        ]
    );

    // A profile the gateway does not serve can't be reached through it; import has no grant at all.
    let err = client.profile_soul_get(gw.clone(), "ops".into()).await.unwrap_err();
    assert!(err.to_string().contains("does not serve the profile"), "{err}");
    let err = client.profile_import(gw.clone(), "/tmp/a.tar.gz".into(), None).await.unwrap_err();
    assert!(matches!(&err, HermesError::Unavailable { message } if message.contains("hermes profile import /tmp/a.tar.gz")), "{err:?}");
    assert!(fake.with(|s| s.http.iter().all(|(l, _)| !l.contains("/api/profiles/import"))));
}
