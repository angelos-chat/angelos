mod support;

use hermes_core::pet::{
    parse_pet_changed_event, parse_pet_generate_progress_event, parse_pet_hatch_progress_event,
};
use hermes_core::HermesError;
use support::{client_with, connected, gateway, FakeOptions, Heard};

#[tokio::test]
async fn starmap_rest_graph_detail_edit_delete_ticket_guard_and_old_gateway() {
    let (gw, client, _rec) = connected(FakeOptions::default()).await;

    let graph = client.starmap_graph("g1".into(), Some("work".into())).await.unwrap();
    assert_eq!(gw.state.lock().unwrap().starmap.last_starmap_profile.as_deref(), Some("work"));
    assert_eq!(graph.nodes.len(), 3);
    assert_eq!(graph.edges.len(), 1);
    assert_eq!(graph.stats.learned_skills, 2);
    assert_eq!(graph.stats.memory_nodes, 1);
    assert_eq!(graph.memory.len(), 1);

    // Local guard rejects blank node id before network I/O.
    assert!(matches!(
        client.starmap_node_detail("g1".into(), None, "   ".into()).await.unwrap_err(),
        HermesError::InvalidConfig { .. }
    ));

    let detail = client
        .starmap_node_detail("g1".into(), Some("work".into()), "skill:swift-testing".into())
        .await
        .unwrap();
    assert!(detail.ok);
    assert_eq!(detail.kind.as_deref(), Some("skill"));
    assert!(detail.content.unwrap_or_default().contains("XCTest"));

    // A 404 carrying JSON `{"detail": "Unknown node: …"}` is an unknown-node response, not an old gateway.
    let missing = client
        .starmap_node_detail("g1".into(), Some("work".into()), "skill:nonexistent".into())
        .await
        .unwrap();
    assert!(!missing.ok);
    assert!(missing.message.unwrap_or_default().contains("Unknown node"));

    let edited = client
        .starmap_node_edit(
            "g1".into(),
            Some("work".into()),
            "skill:swift-testing".into(),
            "# swift-testing\nUpdated content".into(),
        )
        .await
        .unwrap();
    assert!(edited.ok);
    let refreshed = client
        .starmap_node_detail("g1".into(), None, "skill:swift-testing".into())
        .await
        .unwrap();
    assert!(refreshed.content.unwrap_or_default().contains("Updated content"));

    // Deleting a pinned skill fails with the gateway's 400 reason.
    assert!(matches!(
        client.starmap_node_delete("g1".into(), None, "skill:security-rules".into()).await.unwrap_err(),
        HermesError::Rpc { code: 400, .. }
    ));

    // Deleting a memory node succeeds and drops its incident edge.
    let deleted = client
        .starmap_node_delete("g1".into(), Some("work".into()), "mem:macos-hints".into())
        .await
        .unwrap();
    assert!(deleted.ok);
    let after = client.starmap_graph("g1".into(), None).await.unwrap();
    assert_eq!(after.nodes.len(), 2);
    assert!(after.edges.is_empty());

    // Ticket credential cannot hit REST star-map routes.
    let mut ticket = gateway("t1", &gw.endpoint(), Some("ticket-1"));
    ticket.credential_kind = "ticket".into();
    let (ticket_client, _) = client_with(&[ticket]);
    ticket_client.connect("t1".into()).await.unwrap();
    assert!(matches!(
        ticket_client.starmap_graph("t1".into(), None).await.unwrap_err(),
        HermesError::Unavailable { .. }
    ));
    assert!(matches!(
        ticket_client.starmap_node_delete("t1".into(), None, "skill:swift-testing".into()).await.unwrap_err(),
        HermesError::Unavailable { .. }
    ));

    // Old gateway missing REST routes maps 404 to "too old".
    gw.state.lock().unwrap().disabled_rest_routes.insert("/api/learning/graph".into());
    gw.state.lock().unwrap().disabled_rest_routes.insert("/api/learning/node".into());
    assert!(matches!(
        client.starmap_graph("g1".into(), None).await.unwrap_err(),
        HermesError::Unavailable { message } if message.contains("too old")
    ));
    assert!(matches!(
        client.starmap_node_detail("g1".into(), None, "skill:swift-testing".into()).await.unwrap_err(),
        HermesError::Unavailable { message } if message.contains("too old")
    ));
}

#[tokio::test]
async fn pet_lifecycle_gallery_select_scale_export_generate_hatch_and_events() {
    let (gw, client, rec) = connected(FakeOptions::default()).await;

    let meta = client.pet_info_meta("g1".into(), Some("default".into())).await.unwrap();
    assert!(meta.enabled);
    assert_eq!(meta.slug.as_deref(), Some("hermes-owl"));
    assert_eq!(meta.spritesheet_revision.as_deref(), Some("rev-owl-1"));

    let full = client.pet_info("g1".into(), Some("default".into()), None).await.unwrap();
    assert!(full.enabled);
    assert!(!full.spritesheet_unchanged);
    assert!(full.spritesheet_base64.is_some());
    assert_eq!(full.frame_w, Some(192));
    assert_eq!(full.frame_h, Some(208));
    assert_eq!(full.state_rows.len(), 9);

    let unchanged = client
        .pet_info("g1".into(), Some("default".into()), Some("rev-owl-1".into()))
        .await
        .unwrap();
    assert!(unchanged.spritesheet_unchanged);
    assert!(unchanged.spritesheet_base64.is_none());

    let local_gallery = client.pet_gallery("g1".into(), None, true).await.unwrap();
    assert_eq!(local_gallery.pets.len(), 2);
    let full_gallery = client.pet_gallery("g1".into(), None, false).await.unwrap();
    assert_eq!(full_gallery.pets.len(), 3);

    let adopted = client.pet_select("g1".into(), None, "hermes-fox".into()).await.unwrap();
    assert!(adopted.ok);
    assert_eq!(adopted.slug, "hermes-fox");
    rec.wait("pet.changed event", |events| {
        events.iter().any(|h| matches!(h, Heard::Gateway(g, t) if g == "g1" && t == "pet.changed"))
    })
    .await;

    let sample_changed = parse_pet_changed_event(
        r#"{"enabled":true,"slug":"hermes-fox","displayName":"Hermes Fox","scale":0.5,"spritesheetRevision":"rev-fox-1"}"#.into(),
    )
    .unwrap();
    assert_eq!(sample_changed.slug.as_deref(), Some("hermes-fox"));

    assert!(matches!(
        client.pet_scale("g1".into(), None, f64::NAN).await.unwrap_err(),
        HermesError::InvalidConfig { .. }
    ));
    let scaled = client.pet_scale("g1".into(), None, 5.0).await.unwrap();
    assert!(scaled.ok);
    assert!((scaled.scale - 3.0).abs() < f64::EPSILON);

    let renamed = client
        .pet_rename("g1".into(), None, "custom-sprite".into(), "Pixel Sprite".into())
        .await
        .unwrap();
    assert!(renamed.ok);
    assert_eq!(renamed.display_name.as_deref(), Some("Pixel Sprite"));

    let thumb = client.pet_thumb("g1".into(), None, "hermes-fox".into(), None).await.unwrap();
    assert!(thumb.ok);
    assert!(thumb.data_uri.unwrap_or_default().starts_with("data:image/png;base64,"));

    let exported = client.pet_export("g1".into(), None, "hermes-fox".into()).await.unwrap();
    assert!(exported.ok);
    assert_eq!(exported.filename, "hermes-fox.zip");
    assert!(exported.zip_bytes.starts_with(b"PK"));

    let gen_status = client.pet_generate_status("g1".into(), None).await.unwrap();
    assert!(gen_status.available);
    assert_eq!(gen_status.providers.len(), 1);

    // Local guard requires prompt or referenceImage before calling RPC.
    assert!(matches!(
        client.pet_generate("g1".into(), None, Some("  ".into()), None, Some(2), None, None).await.unwrap_err(),
        HermesError::InvalidConfig { .. }
    ));

    let drafted = client
        .pet_generate(
            "g1".into(),
            None,
            Some("pixel owl mage".into()),
            None,
            Some(2),
            Some("pixel".into()),
            Some("openrouter".into()),
        )
        .await
        .unwrap();
    assert!(drafted.ok);
    assert_eq!(drafted.token, "gen-tok-1");
    assert_eq!(drafted.drafts.len(), 2);

    rec.wait("pet.generate.progress", |events| {
        events.iter().any(|h| matches!(h, Heard::Gateway(g, t) if g == "g1" && t == "pet.generate.progress"))
    })
    .await;

    let gen_evt = parse_pet_generate_progress_event(
        r#"{"token":"gen-tok-1","count":2,"index":0,"dataUri":"data:image/png;base64,AA=="}"#.into(),
    )
    .unwrap();
    assert_eq!(gen_evt.token, "gen-tok-1");
    assert_eq!(gen_evt.count, 2);

    let hatched = client
        .pet_hatch(
            "g1".into(),
            None,
            drafted.token.clone(),
            "Arcane Drake".into(),
            Some("cancel-1".into()),
            Some(0),
            Some("owl mage".into()),
            Some("pixel owl mage".into()),
            Some("pixel".into()),
            Some("openrouter".into()),
        )
        .await
        .unwrap();
    assert!(hatched.ok);
    assert_eq!(hatched.slug, "hatched-drake");
    assert!(hatched.pet.spritesheet_base64.is_some());

    rec.wait("pet.hatch.progress", |events| {
        events.iter().any(|h| matches!(h, Heard::Gateway(g, t) if g == "g1" && t == "pet.hatch.progress"))
    })
    .await;
    let hatch_evt = parse_pet_hatch_progress_event(
        r#"{"event":"row","state":"idle","done":"1","total":"9"}"#.into(),
    )
    .unwrap();
    assert_eq!(hatch_evt.state.as_deref(), Some("idle"));

    assert!(client.pet_cancel("g1".into(), None, Some("cancel-1".into())).await.unwrap());
    assert!(client.pet_disable("g1".into(), None).await.unwrap());
    let removed = client.pet_remove("g1".into(), None, "hatched-drake".into()).await.unwrap();
    assert!(removed.ok);

    // Every JSON-RPC frame sent matched `gateway-contract.openrpc.json`.
    let violations = gw.state.lock().unwrap().violations.clone();
    assert!(violations.is_empty(), "OpenRPC violations: {violations:?}");

    gw.state.lock().unwrap().disabled_rpc_methods.insert("pet.info".into());
    assert!(matches!(
        client.pet_info("g1".into(), None, None).await.unwrap_err(),
        HermesError::Unavailable { message } if message.contains("too old")
    ));
}
