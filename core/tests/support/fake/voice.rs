//! Fake handlers for Batch 9 Slice 5: `/api/audio/*` REST endpoints and `wake.*` RPC.
//! Built directly from `hermes_cli/web_routers/audio.py` and `tui_gateway/methods_voice.py`.

use std::collections::HashMap;

use serde_json::{json, Value};

use super::{workspace::json_reply, FakeState, Reply};

#[derive(Default)]
pub struct FakeVoice {
    pub transcribe_count: usize,
    pub last_transcribe_mime: Option<String>,
    pub transcribe_text: Option<String>,
    pub speak_count: usize,
    pub tts_leases: HashMap<String, bool>,
    pub stt_leases: HashMap<String, bool>,
    pub elevenlabs_unauthorized: bool,
    pub wake_listening: bool,
    pub wake_paused: bool,
    pub wake_enabled: bool,
    pub wake_owned_by_other: Option<String>,
    pub wake_owner_socket: Option<u64>,
    pub wake_session_id: Option<String>,
    pub wake_fed_chunks: usize,
    pub wake_last_sample_rate: Option<u64>,
    pub emit_wake_on_feed: bool,
}

impl FakeState {
    pub(super) fn rest_voice(
        &mut self,
        verb: &str,
        path: &str,
        _query: &HashMap<String, String>,
        body: &Value,
    ) -> Option<(&'static str, &'static str, String)> {
        if self.disabled_rest_routes.contains(path) {
            return None;
        }
        match (verb, path) {
            ("POST", "/api/audio/transcribe") => {
                self.voice.transcribe_count += 1;
                let data_url = body["data_url"].as_str().unwrap_or_default();
                if !data_url.starts_with("data:") || !data_url.contains(";base64,") {
                    return Some(json_reply("400 Bad Request", json!({"detail": "Audio payload must be base64 encoded"})));
                }
                self.voice.last_transcribe_mime = body["mime_type"].as_str().map(str::to_owned);
                let transcript = self
                    .voice
                    .transcribe_text
                    .clone()
                    .unwrap_or_else(|| "hello hermes from mic".into());
                Some(json_reply(
                    "200 OK",
                    json!({
                        "ok": true,
                        "transcript": transcript,
                        "provider": "openai-whisper"
                    }),
                ))
            }
            ("POST", "/api/audio/speak") => {
                let text = body["text"].as_str().unwrap_or_default().trim();
                if text.is_empty() {
                    return Some(json_reply("400 Bad Request", json!({"detail": "Text is required"})));
                }
                self.voice.speak_count += 1;
                // Valid minimal RIFF/WAVE header bytes encoded in base64 (`data:audio/wav;base64,...`).
                let wav_bytes = b"RIFF\x24\x00\x00\x00WAVEfmt ";
                let b64 = super::base64_encode(wav_bytes);
                Some(json_reply(
                    "200 OK",
                    json!({
                        "ok": true,
                        "data_url": format!("data:audio/wav;base64,{b64}"),
                        "mime_type": "audio/wav",
                        "provider": "edge"
                    }),
                ))
            }
            ("POST", "/api/audio/tts-lease") => {
                let lease = body["lease"].as_str().unwrap_or_default().trim().to_owned();
                if lease.is_empty() {
                    return Some(json_reply("400 Bad Request", json!({"detail": "lease is required"})));
                }
                let active = body["active"].as_bool().unwrap_or(true);
                if active {
                    self.voice.tts_leases.insert(lease.clone(), true);
                } else {
                    self.voice.tts_leases.remove(&lease);
                }
                Some(json_reply(
                    "200 OK",
                    json!({
                        "ok": true,
                        "lease": lease,
                        "active": active,
                        "leases": self.voice.tts_leases.len(),
                        "action": if active { "loaded" } else { "unloaded" },
                        "provider": "edge",
                        "warmed": active,
                        "unloaded": if !active && self.voice.tts_leases.is_empty() { 1 } else { 0 }
                    }),
                ))
            }
            ("POST", "/api/audio/stt-lease") => {
                let lease = body["lease"].as_str().unwrap_or_default().trim().to_owned();
                if lease.is_empty() {
                    return Some(json_reply("400 Bad Request", json!({"detail": "lease is required"})));
                }
                let active = body["active"].as_bool().unwrap_or(true);
                if active {
                    self.voice.stt_leases.insert(lease.clone(), true);
                } else {
                    self.voice.stt_leases.remove(&lease);
                }
                Some(json_reply(
                    "200 OK",
                    json!({
                        "ok": true,
                        "lease": lease,
                        "active": active,
                        "leases": self.voice.stt_leases.len(),
                        "action": if active { json!("loaded") } else { Value::Null },
                        "warmed": active
                    }),
                ))
            }
            ("GET", "/api/audio/elevenlabs/voices") => {
                if self.voice.elevenlabs_unauthorized {
                    Some(json_reply(
                        "200 OK",
                        json!({"available": false, "voices": [], "error": "unauthorized"}),
                    ))
                } else {
                    Some(json_reply(
                        "200 OK",
                        json!({
                            "available": true,
                            "voices": [
                                {"voice_id": "v1", "name": "Rachel", "label": "Rachel (premade)"},
                                {"voice_id": "v2", "name": "Clyde", "label": "Clyde (premade)"}
                            ]
                        }),
                    ))
                }
            }
            _ => None,
        }
    }

    fn wake_owned_by_current_socket(&self) -> bool {
        self.voice.wake_listening
            && self.voice.wake_owned_by_other.is_none()
            && self.voice.wake_owner_socket == Some(self.socket_generation)
    }

    pub(super) fn handle_voice_rpc(&mut self, method: &str, p: &Value) -> Option<Reply> {
        match method {
            "wake.status" => {
                let client_capture = p.get("client_capture").and_then(Value::as_bool).unwrap_or(false);
                let owned = self.wake_owned_by_current_socket();
                let owner_surface = self
                    .voice
                    .wake_owned_by_other
                    .clone()
                    .or_else(|| owned.then(|| "gui".into()));
                Some(Ok(json!({
                    "listening": owned && !self.voice.wake_paused,
                    "owned_by_caller": owned,
                    "owner_surface": owner_surface,
                    "phrase": "Hey Hermes",
                    "provider": "openwakeword",
                    "configured_surface": "auto",
                    "input_device": {
                        "selector": if client_capture { Value::Null } else { json!(0) },
                        "name": if client_capture { Value::Null } else { json!("Built-in Mic") },
                        "error": Value::Null,
                        "max_input_channels": 1,
                        "default_samplerate": 16000.0,
                        "hostapi_index": 0,
                        "hostapi": "Core Audio"
                    },
                    "available": true,
                    "hint": "",
                    "enabled": self.voice.wake_enabled,
                    "audio_silent": false,
                    "capture": if client_capture { "client" } else { "local" },
                    "local_input_available": !client_capture,
                    "sample_rate": 16000,
                    "frame_length": 512
                })))
            }
            "wake.start" => {
                if let Some(other) = self.voice.wake_owned_by_other.clone() {
                    return Some(Ok(json!({
                        "started": false,
                        "reason": "owned",
                        "owner_surface": other
                    })));
                }
                let persist = p.get("persist").and_then(Value::as_bool).unwrap_or(false);
                let client_capture = p.get("client_capture").and_then(Value::as_bool).unwrap_or(false);
                let surface = p["surface"].as_str().unwrap_or("gui");
                self.voice.wake_session_id = p
                    .get("session_id")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty());
                if persist {
                    self.voice.wake_enabled = true;
                }
                self.voice.wake_listening = true;
                self.voice.wake_paused = false;
                self.voice.wake_owner_socket = Some(self.socket_generation);
                Some(Ok(json!({
                    "started": true,
                    "phrase": "Hey Hermes",
                    "provider": "openwakeword",
                    "owner_surface": surface,
                    "enabled_persisted": persist,
                    "capture": if client_capture { "client" } else { "local" },
                    "sample_rate": 16000,
                    "frame_length": 512
                })))
            }
            "wake.stop" => {
                let persist = p.get("persist").and_then(Value::as_bool).unwrap_or(false);
                let was_listening = self.wake_owned_by_current_socket();
                if was_listening {
                    self.voice.wake_listening = false;
                    self.voice.wake_paused = false;
                    self.voice.wake_session_id = None;
                    self.voice.wake_owner_socket = None;
                }
                let disabled_persisted = persist && self.voice.wake_enabled;
                if persist {
                    self.voice.wake_enabled = false;
                }
                Some(Ok(json!({
                    "stopped": was_listening,
                    "reason": if was_listening { Value::Null } else { json!("not_owner") },
                    "disabled_persisted": disabled_persisted
                })))
            }
            "wake.pause" => {
                // Upstream `_owned_call` (`tools/wake_word.py:865-883`) returns true iff the caller holds the lease.
                let paused = self.wake_owned_by_current_socket();
                if paused {
                    self.voice.wake_paused = true;
                }
                Some(Ok(json!({
                    "paused": paused,
                    "reason": if paused { Value::Null } else { json!("not_owner") }
                })))
            }
            "wake.resume" => {
                let resumed = self.wake_owned_by_current_socket();
                if resumed {
                    self.voice.wake_paused = false;
                }
                Some(Ok(json!({
                    "resumed": resumed,
                    "reason": if resumed { Value::Null } else { json!("not_owner") }
                })))
            }
            "wake.feed" => {
                let b64 = p["pcm"].as_str().or_else(|| p["pcm_b64"].as_str()).unwrap_or_default();
                if b64.is_empty() {
                    return Some(Err((4001, "wake.feed requires base64 pcm".into(), json!({}))));
                }
                let sample_rate = p.get("sample_rate").and_then(Value::as_u64);
                if sample_rate.is_some_and(|r| r != 0 && r != 16000) {
                    return Some(Err((4001, "wake.feed only accepts 16 kHz PCM".into(), json!({}))));
                }
                // Upstream `methods_voice.py:705-711` + `feed_audio` reject non-owner / new socket feeds with `not_owner`.
                if !self.wake_owned_by_current_socket() {
                    return Some(Ok(json!({"fed": false, "reason": "not_owner"})));
                }
                self.voice.wake_fed_chunks += 1;
                self.voice.wake_last_sample_rate = sample_rate;
                if !self.voice.wake_paused && self.voice.emit_wake_on_feed {
                    self.voice.emit_wake_on_feed = false;
                    // Upstream `_wake_detect_handler` pauses the listener before emitting (`methods_voice.py:494`).
                    self.voice.wake_paused = true;
                    let sid = self.voice.wake_session_id.as_deref().unwrap_or("");
                    self.send(json!({
                        "jsonrpc": "2.0",
                        "method": "event",
                        "params": {
                            "type": "wake.detected",
                            "session_id": sid,
                            "payload": {
                                "phrase": "Hey Hermes",
                                "profile": p["profile"],
                                "start_new_session": true
                            }
                        }
                    }));
                }
                Some(Ok(json!({"fed": true})))
            }
            _ => None,
        }
    }
}
