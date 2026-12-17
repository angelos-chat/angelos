mod support;

use hermes_core::voice::{AUDIO_MAX_TRANSCRIBE_BYTES, WAKE_FEED_MAX_PCM_BYTES};
use hermes_core::HermesError;
use support::{client_with, connected, gateway, FakeOptions, Heard};

#[tokio::test]
async fn voice_rest_transcribe_speak_leases_and_voices_stay_in_memory_and_block_tickets() {
    let (gw, client, _rec) = connected(FakeOptions::default()).await;

    // Local guards reject empty and oversized audio before touching the socket or HTTP layer.
    assert!(matches!(
        client
            .voice_transcribe_audio("g1".into(), None, Vec::new(), "audio/wav".into())
            .await
            .unwrap_err(),
        HermesError::InvalidConfig { .. }
    ));
    assert!(matches!(
        client
            .voice_transcribe_audio(
                "g1".into(),
                None,
                vec![1u8; AUDIO_MAX_TRANSCRIBE_BYTES + 1],
                "audio/wav".into(),
            )
            .await
            .unwrap_err(),
        HermesError::InvalidConfig { .. }
    ));

    let stt = client
        .voice_transcribe_audio("g1".into(), Some("default".into()), b"RIFFdemo".to_vec(), "audio/wav".into())
        .await
        .unwrap();
    assert!(stt.ok);
    assert_eq!(stt.transcript, "hello hermes from mic");
    assert_eq!(stt.provider.as_deref(), Some("openai-whisper"));
    assert_eq!(gw.state.lock().unwrap().voice.last_transcribe_mime.as_deref(), Some("audio/wav"));

    let speak = client
        .voice_speak_text("g1".into(), Some("default".into()), "Read this reply".into())
        .await
        .unwrap();
    assert_eq!(speak.mime_type, "audio/wav");
    assert_eq!(speak.provider.as_deref(), Some("edge"));
    assert!(speak.audio_bytes.starts_with(b"RIFF"));
    assert!(!format!("{speak:?}").contains("RIFF"));

    let tts_lease = client
        .voice_set_tts_lease("g1".into(), None, "macos:read-aloud".into(), true)
        .await
        .unwrap();
    assert!(tts_lease.ok);
    assert_eq!(tts_lease.leases, Some(1));
    assert_eq!(tts_lease.warmed, Some(true));

    let stt_lease = client
        .voice_set_stt_lease("g1".into(), None, "macos:voice-input".into(), true)
        .await
        .unwrap();
    assert!(stt_lease.ok);
    assert_eq!(stt_lease.leases, Some(1));

    let voices = client.voice_elevenlabs_voices("g1".into(), Some("default".into())).await.unwrap();
    assert!(voices.available);
    assert_eq!(voices.voices.len(), 2);
    assert_eq!(voices.voices[0].voice_id, "v1");

    // Ticket credential cannot hit REST audio routes.
    let mut ticket = gateway("t1", &gw.endpoint(), Some("ticket-1"));
    ticket.credential_kind = "ticket".into();
    let (ticket_client, _) = client_with(&[ticket]);
    ticket_client.connect("t1".into()).await.unwrap();
    assert!(matches!(
        ticket_client
            .voice_transcribe_audio("t1".into(), None, b"RIFF".to_vec(), "audio/wav".into())
            .await
            .unwrap_err(),
        HermesError::Unavailable { .. }
    ));

    // Old gateways missing REST audio endpoints map 404 to Unavailable ("too old").
    gw.state.lock().unwrap().disabled_rest_routes.insert("/api/audio/speak".into());
    assert!(matches!(
        client.voice_speak_text("g1".into(), None, "hi".into()).await.unwrap_err(),
        HermesError::Unavailable { message } if message.contains("too old")
    ));
}

#[tokio::test]
async fn wake_rpc_lifecycle_validates_pcm_contract_emits_detection_and_maps_old_gateway() {
    let (gw, client, rec) = connected(FakeOptions::default()).await;

    let initial = client
        .wake_status("g1".into(), None, Some("gui".into()), Some(true))
        .await
        .unwrap();
    assert!(!initial.listening);
    assert_eq!(initial.phrase, "Hey Hermes");
    assert_eq!(initial.capture, "client");
    assert_eq!(initial.sample_rate, 16_000);
    assert_eq!(initial.frame_length, 512);

    let started = client
        .wake_start("g1".into(), Some("default".into()), Some("gui".into()), Some(true), Some(true), None)
        .await
        .unwrap();
    assert!(started.started);
    assert_eq!(started.capture.as_deref(), Some("client"));
    assert_eq!(started.enabled_persisted, Some(true));

    // Local guards before sending `wake.feed`.
    assert!(matches!(
        client.wake_feed("g1".into(), None, Vec::new(), 16_000).await.unwrap_err(),
        HermesError::InvalidConfig { .. }
    ));
    assert!(matches!(
        client.wake_feed("g1".into(), None, vec![0u8; WAKE_FEED_MAX_PCM_BYTES + 2], 16_000).await.unwrap_err(),
        HermesError::InvalidConfig { .. }
    ));
    assert!(matches!(
        client.wake_feed("g1".into(), None, vec![1u8, 2u8, 3u8], 16_000).await.unwrap_err(),
        HermesError::InvalidConfig { .. }
    ));
    assert!(matches!(
        client.wake_feed("g1".into(), None, vec![0u8; 640], 44_100).await.unwrap_err(),
        HermesError::InvalidConfig { .. }
    ));

    gw.state.lock().unwrap().voice.emit_wake_on_feed = true;
    let fed = client
        .wake_feed("g1".into(), Some("default".into()), vec![0u8; 1024], 16_000)
        .await
        .unwrap();
    assert!(fed.fed);

    rec.wait("wake.detected gateway event", |events| {
        events.iter().any(|h| matches!(h, Heard::Gateway(g, t) if g == "g1" && t == "wake.detected"))
    })
    .await;

    // Upstream `_wake_detect_handler` pauses the detector on emit (`methods_voice.py:494`):
    // `wake.status` reports `listening == false` with `enabled == true` + `owned_by_caller == true`,
    // while `wake.feed` (`tools/wake_word.py:923-930`) and `_owned_call` (`wake.pause` / `wake.resume`,
    // `:865-888`) still return `true` for the lease owner until `wake.stop` releases the lease.
    let status_after_detect = client
        .wake_status("g1".into(), None, Some("gui".into()), Some(true))
        .await
        .unwrap();
    assert!(!status_after_detect.listening);
    assert!(status_after_detect.owned_by_caller);
    assert!(status_after_detect.enabled);

    let while_auto_paused = client
        .wake_feed("g1".into(), None, vec![0u8; 1024], 16_000)
        .await
        .unwrap();
    assert!(while_auto_paused.fed);
    assert_eq!(while_auto_paused.reason, None);

    let paused_again = client.wake_pause("g1".into(), None).await.unwrap();
    assert!(paused_again.paused);

    let resumed_after_detect = client.wake_resume("g1".into(), None).await.unwrap();
    assert!(resumed_after_detect.resumed);
    let status_resumed = client
        .wake_status("g1".into(), None, Some("gui".into()), Some(true))
        .await
        .unwrap();
    assert!(status_resumed.listening);

    let paused = client.wake_pause("g1".into(), None).await.unwrap();
    assert!(paused.paused);
    let status_paused = client
        .wake_status("g1".into(), None, Some("gui".into()), Some(true))
        .await
        .unwrap();
    assert!(!status_paused.listening);
    let while_paused = client
        .wake_feed("g1".into(), None, vec![0u8; 1024], 16_000)
        .await
        .unwrap();
    assert!(while_paused.fed);
    assert_eq!(while_paused.reason, None);

    let resumed = client.wake_resume("g1".into(), None).await.unwrap();
    assert!(resumed.resumed);
    let resumed_again = client.wake_resume("g1".into(), None).await.unwrap();
    assert!(resumed_again.resumed);

    // Passing `session_id` to `wake.start` binds `wake.detected` to that session stream
    // instead of the unscoped gateway channel (`methods_voice.py:505,592`, `connection.rs:755`).
    let _ = client.wake_stop("g1".into(), None, Some(false)).await.unwrap();
    let scoped = client
        .wake_start(
            "g1".into(),
            Some("default".into()),
            Some("gui".into()),
            Some(true),
            Some(true),
            Some("sess-focused".into()),
        )
        .await
        .unwrap();
    assert!(scoped.started);
    gw.state.lock().unwrap().voice.emit_wake_on_feed = true;
    let fed_scoped = client
        .wake_feed("g1".into(), Some("default".into()), vec![0u8; 1024], 16_000)
        .await
        .unwrap();
    assert!(fed_scoped.fed);
    rec.wait("wake.detected routed to session when session_id was sent", |events| {
        events.iter().any(|h| matches!(
            h,
            Heard::Session(g, s, hermes_core::SessionEvent::Other { event_type, .. })
                if g == "g1" && s == "sess-focused" && event_type == "wake.detected"
        ))
    })
    .await;

    let stopped = client.wake_stop("g1".into(), None, Some(true)).await.unwrap();
    assert!(stopped.stopped);
    assert!(stopped.disabled_persisted);

    // After release (`wake.stop`), `wake.pause` / `wake.resume` / `wake.feed` all fail ownership (`not_owner`).
    let unowned_pause = client.wake_pause("g1".into(), None).await.unwrap();
    assert!(!unowned_pause.paused);
    assert_eq!(unowned_pause.reason.as_deref(), Some("not_owner"));
    let unowned_resume = client.wake_resume("g1".into(), None).await.unwrap();
    assert!(!unowned_resume.resumed);
    assert_eq!(unowned_resume.reason.as_deref(), Some("not_owner"));
    let unowned_feed = client.wake_feed("g1".into(), None, vec![0u8; 1024], 16_000).await.unwrap();
    assert!(!unowned_feed.fed);
    assert_eq!(unowned_feed.reason.as_deref(), Some("not_owner"));

    // Every JSON-RPC frame sent matched `gateway-contract.openrpc.json`.
    let violations = gw.state.lock().unwrap().violations.clone();
    assert!(violations.is_empty(), "OpenRPC violations: {violations:?}");

    // Old gateway returning -32601 maps to "too old".
    gw.state.lock().unwrap().disabled_rpc_methods.insert("wake.status".into());
    assert!(matches!(
        client.wake_status("g1".into(), None, Some("gui".into()), Some(true)).await.unwrap_err(),
        HermesError::Unavailable { message } if message.contains("too old")
    ));
}

#[tokio::test]
async fn wake_start_uses_180s_timeout_override_beyond_default_rpc_timeout() {
    let (_gw, client, _rec) =
        connected(FakeOptions { wake_start_delay_ms: 400, ..FakeOptions::default() }).await;

    // Warm up the transport before lowering the default RPC timeout so only `wake.start` is tested.
    let status = client.wake_status("g1".into(), None, Some("gui".into()), Some(true)).await.unwrap();
    assert!(!status.listening);
    client.set_request_timeout_ms(100);

    // `wake.start` delays 400 ms (> 100 ms default RPC timeout) and must still succeed via `call_timed`.
    let started = client
        .wake_start("g1".into(), None, Some("gui".into()), Some(true), Some(true), None)
        .await
        .expect("wake.start must use 180s timeout instead of the default 100 ms RPC timeout");
    assert!(started.started);
}

#[tokio::test]
async fn wake_lease_is_tied_to_socket_and_new_socket_must_rearm() {
    let (gw, client, _rec) = connected(FakeOptions::default()).await;

    let started = client
        .wake_start("g1".into(), None, Some("gui".into()), Some(true), Some(true), None)
        .await
        .unwrap();
    assert!(started.started);
    let fed_before = client.wake_feed("g1".into(), None, vec![0u8; 640], 16_000).await.unwrap();
    assert!(fed_before.fed);

    gw.drop_connection();
    support::eventually(|| (gw.connections() == 2 && client.is_connected("g1".into())).then_some(()))
        .await
        .expect("client reconnects to fake gateway");

    // Upstream `methods_voice.py:551-711`: a new socket is not the lease owner until it calls `wake.start`.
    let status = client.wake_status("g1".into(), None, Some("gui".into()), Some(true)).await.unwrap();
    assert!(!status.listening);
    assert!(!status.owned_by_caller);

    let fed_after = client.wake_feed("g1".into(), None, vec![0u8; 640], 16_000).await.unwrap();
    assert!(!fed_after.fed);
    assert_eq!(fed_after.reason.as_deref(), Some("not_owner"));

    let rearmed = client
        .wake_start("g1".into(), None, Some("gui".into()), None, Some(true), None)
        .await
        .unwrap();
    assert!(rearmed.started);
    let fed_rearmed = client.wake_feed("g1".into(), None, vec![0u8; 640], 16_000).await.unwrap();
    assert!(fed_rearmed.fed);
}
