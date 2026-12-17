mod support;

use hermes_core::HermesError;
use serde_json::json;
use support::{client_with, connected, gateway, FakeOptions};

#[tokio::test]
async fn command_center_reads_status_system_stats_filtered_logs_and_analytics_and_blocks_tickets() {
    let (gw, client, _rec) = connected(FakeOptions::default()).await;
    {
        let mut s = gw.state.lock().unwrap();
        s.ops.logs_by_file.insert(
            "gateway".into(),
            vec![
                "2026-11-14 INFO telegram connected".into(),
                "2026-11-14 ERROR rpc failed".into(),
                "2026-11-14 ERROR disk full".into(),
            ],
        );
        s.ops.logs_by_file.insert("missing".into(), vec![]);
    }

    let status = client.gateway_status("g1".into(), Some("default".into())).await.unwrap();
    assert_eq!(status.version, "1.9.0");
    assert!(status.gateway_running);
    assert_eq!(status.platforms.len(), 2);
    assert_eq!(status.platforms[0].name, "discord");
    assert_eq!(status.platforms[0].error_code.as_deref(), Some("token_revoked"));
    assert_eq!(status.platforms[1].name, "telegram");

    let stats = client.system_stats("g1".into(), None).await.unwrap();
    assert_eq!(stats.os, "Linux");
    assert_eq!(stats.arch, "x86_64");
    assert!(stats.psutil);
    assert_eq!(stats.memory.unwrap().percent, 50.0);
    assert_eq!(stats.disk.unwrap().percent, 40.0);
    assert_eq!(stats.process.unwrap().pid, 4242);

    let logs = client
        .gateway_logs(
            "g1".into(),
            Some("default".into()),
            Some("gateway".into()),
            Some("ERROR".into()),
            None,
            Some(50),
            Some("disk".into()),
        )
        .await
        .unwrap();
    assert_eq!(logs.file, "gateway");
    assert!(logs.exists);
    assert_eq!(logs.lines, vec!["2026-11-14 ERROR disk full".to_string()]);
    assert_eq!(
        gw.state.lock().unwrap().ops.logs_requests.last().unwrap().get("lines").map(String::as_str),
        Some("50")
    );

    // Filtered empty reply keeps `exists = true`, while unfiltered empty reply infers `exists = false`
    // because upstream `/api/logs` omits `exists` and returns `{"file", "lines": []}` when missing.
    let no_match = client
        .gateway_logs(
            "g1".into(),
            Some("default".into()),
            Some("gateway".into()),
            Some("ALL".into()),
            Some("all".into()),
            Some(50),
            Some("nonexistent-needle".into()),
        )
        .await
        .unwrap();
    assert!(no_match.lines.is_empty());
    assert!(no_match.exists);

    let missing_log = client
        .gateway_logs(
            "g1".into(),
            Some("default".into()),
            Some("missing".into()),
            Some("ALL".into()),
            None,
            Some(200),
            None,
        )
        .await
        .unwrap();
    assert_eq!(missing_log.file, "missing");
    assert!(missing_log.lines.is_empty());
    assert!(!missing_log.exists);

    let analytics = client.analytics_usage("g1".into(), Some("default".into()), 999).await.unwrap();
    assert_eq!(analytics.period_days, 365);
    assert_eq!(analytics.totals.total_sessions, 4);
    assert_eq!(analytics.by_model[0].model, "claude-opus");
    assert_eq!(analytics.tools[0].tool, "terminal");
    assert_eq!(analytics.skills_summary.distinct_skills_used, 2);

    // Ticket credential cannot hit REST ops routes.
    let mut ticket = gateway("t1", &gw.endpoint(), Some("ticket-1"));
    ticket.credential_kind = "ticket".into();
    let (ticket_client, _) = client_with(&[ticket]);
    ticket_client.connect("t1".into()).await.unwrap();
    assert!(matches!(
        ticket_client.gateway_status("t1".into(), None).await.unwrap_err(),
        HermesError::Unavailable { .. }
    ));

    // Missing route on an older gateway maps cleanly.
    gw.state.lock().unwrap().disabled_rest_routes.insert("/api/system/stats".into());
    assert!(matches!(
        client.system_stats("g1".into(), None).await.unwrap_err(),
        HermesError::Unavailable { message } if message.contains("too old")
    ));
}

#[tokio::test]
async fn session_import_lists_previews_imports_idempotently_and_maps_old_gateway() {
    let (gw, client, _rec) = connected(FakeOptions::default()).await;

    // Invalid filter & blank ids rejected locally before hitting wire.
    assert!(matches!(
        client
            .session_foreign_list("g1".into(), None, Some("cursor".into()), None, None)
            .await
            .unwrap_err(),
        HermesError::InvalidConfig { .. }
    ));
    assert!(matches!(
        client.session_foreign_preview("g1".into(), None, "   ".into()).await.unwrap_err(),
        HermesError::InvalidConfig { .. }
    ));

    let page = client
        .session_foreign_list("g1".into(), Some("default".into()), Some("claude".into()), Some(0), Some(10))
        .await
        .unwrap();
    assert_eq!(page.host, "hermes-box");
    assert_eq!(page.sessions.len(), 1);
    assert_eq!(page.sessions[0].id, "claude:abc-1");
    assert_eq!(page.sessions[0].source, "claude");

    let preview = client
        .session_foreign_preview("g1".into(), Some("default".into()), "claude:abc-1".into())
        .await
        .unwrap();
    assert_eq!(preview.messages.len(), 2);
    assert_eq!(preview.total, 2);
    assert_eq!(preview.already_imported, None);

    let imported = client
        .session_foreign_import("g1".into(), Some("default".into()), "claude:abc-1".into())
        .await
        .unwrap();
    assert_eq!(imported.session_id, "imported-1");
    assert!(!imported.already_imported);

    // Repeat import returns idempotent outcome matching preview.
    let again = client
        .session_foreign_import("g1".into(), Some("default".into()), "claude:abc-1".into())
        .await
        .unwrap();
    assert_eq!(again.session_id, "imported-1");
    assert!(again.already_imported);

    let after_preview = client
        .session_foreign_preview("g1".into(), Some("default".into()), "claude:abc-1".into())
        .await
        .unwrap();
    assert_eq!(after_preview.already_imported.as_deref(), Some("imported-1"));

    // OpenRPC schema contract stayed spotless.
    assert!(
        gw.state.lock().unwrap().violations.is_empty(),
        "OpenRPC violations: {:?}",
        gw.state.lock().unwrap().violations
    );

    // `-32601` unknown method maps to "gateway is too old".
    gw.state.lock().unwrap().options.refuse.insert(
        "session.foreign.list".into(),
        (-32601, "unknown method".into(), json!({})),
    );
    assert!(matches!(
        client.session_foreign_list("g1".into(), None, None, None, None).await.unwrap_err(),
        HermesError::Unavailable { message } if message.contains("too old")
    ));
}
