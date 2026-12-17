//! Batch 9 Slice 5: Voice STT/TTS REST client (`/api/audio/*`) and wake-word RPC (`wake.*`).
//!
//! Upstream references:
//! - `hermes_cli/web_routers/audio.py:89-150` (`POST /api/audio/transcribe`),
//!   `:223-295` (`GET /api/audio/elevenlabs/voices`), `:298-353` (`POST /api/audio/speak`),
//!   `:355-397` (`POST /api/audio/tts-lease`), `:487-520` (`POST /api/audio/stt-lease`)
//! - `apps/desktop/src/api/system.ts:28-56,189-263` (timeout budgets, lease payloads)
//! - `tui_gateway/methods_voice.py:551-712` (`wake.start` / `stop` / `pause` / `resume` / `status` / `feed`)
//!
//! Owner Decision 3: all audio travels strictly in memory between capture/playback and the
//! connected gateway's endpoints; zero audio bytes are ever written to disk or logged.

use std::fmt;
use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::client::{params, with_profile, HermesClient};
use crate::error::{HermesError, Result};
use crate::protocol::{opt_f64_field, opt_str_field, opt_u32_field, str_field, value_text};
use crate::settings::{bool_field, clean_profile, map_old_gateway_error, query_url};
use crate::workspace::{decode_data_url, encode_base64};

/// `web_routers/audio.py:52` `_MAX_TRANSCRIPTION_UPLOAD_BYTES`.
pub const AUDIO_MAX_TRANSCRIBE_BYTES: usize = 25 * 1024 * 1024;
/// Base64 JSON wrapper around up to 25 MiB of synthesized speech (`POST /api/audio/speak`).
pub const AUDIO_SPEAK_MAX_RESPONSE_BYTES: usize = 36 * 1024 * 1024;
/// `methods_voice.py:701` (`if len(pcm) > 64000`).
pub const WAKE_FEED_MAX_PCM_BYTES: usize = 64_000;
/// `methods_voice.py:703` (`16 kHz` int16 mono LE).
pub const WAKE_EXPECTED_SAMPLE_RATE: u32 = 16_000;

const AUDIO_LEASE_TIMEOUT_MS: u64 = 180_000;
const AUDIO_MIN_TIMEOUT_MS: u64 = 180_000;
const AUDIO_MAX_TIMEOUT_MS: u64 = 600_000;
pub(crate) const WAKE_START_TIMEOUT_MS: u64 = 180_000;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct VoiceTranscribeOutcome {
    pub ok: bool,
    pub transcript: String,
    pub provider: Option<String>,
}

/// Synthesized speech returned from `POST /api/audio/speak` (`audio.py:349-352`).
#[derive(Clone, PartialEq, uniffi::Record)]
pub struct VoiceSpeakOutcome {
    pub mime_type: String,
    pub provider: Option<String>,
    pub audio_bytes: Vec<u8>,
}

impl fmt::Debug for VoiceSpeakOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VoiceSpeakOutcome")
            .field("mime_type", &self.mime_type)
            .field("provider", &self.provider)
            .field("audio_bytes", &format!("<redacted {} bytes>", self.audio_bytes.len()))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AudioLeaseOutcome {
    pub ok: bool,
    pub lease: String,
    pub active: bool,
    pub leases: Option<u32>,
    pub action: Option<String>,
    pub provider: Option<String>,
    pub error: Option<String>,
    pub warmed: Option<bool>,
    pub unloaded: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ElevenLabsVoiceEntry {
    pub voice_id: String,
    pub name: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ElevenLabsVoicesOutcome {
    pub available: bool,
    pub voices: Vec<ElevenLabsVoiceEntry>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct WakeInputDeviceInfo {
    pub selector: Option<String>,
    pub name: Option<String>,
    pub error: Option<String>,
    pub max_input_channels: Option<u32>,
    pub default_sample_rate: Option<f64>,
    pub hostapi: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct WakeStartOutcome {
    pub started: bool,
    pub reason: Option<String>,
    pub hint: Option<String>,
    pub phrase: Option<String>,
    pub provider: Option<String>,
    pub owner_surface: Option<String>,
    pub enabled_persisted: Option<bool>,
    pub capture: Option<String>,
    pub sample_rate: Option<u32>,
    pub frame_length: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct WakeStopOutcome {
    pub stopped: bool,
    pub reason: Option<String>,
    pub disabled_persisted: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct WakePauseOutcome {
    pub paused: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct WakeResumeOutcome {
    pub resumed: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct WakeFeedOutcome {
    pub fed: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct WakeStatusOutcome {
    pub listening: bool,
    pub owned_by_caller: bool,
    pub owner_surface: Option<String>,
    pub phrase: String,
    pub provider: String,
    pub configured_surface: String,
    pub input_device: WakeInputDeviceInfo,
    pub available: bool,
    pub hint: String,
    pub enabled: bool,
    pub audio_silent: bool,
    pub capture: String,
    pub local_input_available: bool,
    pub sample_rate: u32,
    pub frame_length: u32,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct WakeDetectedEvent {
    pub phrase: String,
    pub profile: Option<String>,
    pub start_new_session: bool,
}

/// Timeout parity with `apps/desktop/src/api/system.ts:48-57`.
pub(crate) fn transcribe_timeout_ms(data_url_chars: usize) -> u64 {
    let estimated = (data_url_chars as f64 * 0.1).ceil() as u64;
    estimated.clamp(AUDIO_MIN_TIMEOUT_MS, AUDIO_MAX_TIMEOUT_MS)
}

/// Timeout parity with `apps/desktop/src/api/system.ts:32-39`.
pub(crate) fn speak_timeout_ms(text_chars: usize) -> u64 {
    let estimated = (text_chars as u64).saturating_mul(35);
    estimated.clamp(AUDIO_MIN_TIMEOUT_MS, AUDIO_MAX_TIMEOUT_MS)
}

/// Decode the `wake.detected` JSON-RPC event payload (`contracts: WakeDetectedPayload`).
#[uniffi::export]
pub fn parse_wake_detected_event(payload_json: String) -> Option<WakeDetectedEvent> {
    let v: Value = serde_json::from_str(&payload_json).ok()?;
    let phrase = opt_str_field(&v, "phrase")?;
    Some(WakeDetectedEvent {
        phrase,
        profile: opt_str_field(&v, "profile"),
        start_new_session: bool_field(&v, "start_new_session"),
    })
}

fn clean_audio_mime(mime: &str) -> String {
    let trimmed = mime.trim();
    if trimmed.is_empty() {
        "audio/wav".into()
    } else {
        trimmed.to_owned()
    }
}

fn parse_lease_outcome(v: &Value) -> AudioLeaseOutcome {
    AudioLeaseOutcome {
        ok: bool_field(v, "ok"),
        lease: str_field(v, "lease"),
        active: bool_field(v, "active"),
        leases: opt_u32_field(v, "leases"),
        action: opt_str_field(v, "action"),
        provider: opt_str_field(v, "provider"),
        error: opt_str_field(v, "error"),
        warmed: v.get("warmed").and_then(Value::as_bool),
        unloaded: opt_u32_field(v, "unloaded"),
    }
}

fn parse_wake_input_device(v: &Value) -> WakeInputDeviceInfo {
    let selector = v.get("selector").and_then(|s| match s {
        Value::Null => None,
        _ => Some(value_text(s)).filter(|t| !t.is_empty()),
    });
    WakeInputDeviceInfo {
        selector,
        name: opt_str_field(v, "name"),
        error: opt_str_field(v, "error"),
        max_input_channels: opt_u32_field(v, "max_input_channels"),
        default_sample_rate: opt_f64_field(v, "default_sample_rate"),
        hostapi: opt_str_field(v, "hostapi"),
    }
}

fn parse_wake_status(v: &Value) -> WakeStatusOutcome {
    WakeStatusOutcome {
        listening: bool_field(v, "listening"),
        owned_by_caller: bool_field(v, "owned_by_caller"),
        owner_surface: opt_str_field(v, "owner_surface"),
        phrase: str_field(v, "phrase"),
        provider: str_field(v, "provider"),
        configured_surface: str_field(v, "configured_surface"),
        input_device: v
            .get("input_device")
            .map(parse_wake_input_device)
            .unwrap_or(WakeInputDeviceInfo {
                selector: None,
                name: None,
                error: None,
                max_input_channels: None,
                default_sample_rate: None,
                hostapi: None,
            }),
        available: bool_field(v, "available"),
        hint: str_field(v, "hint"),
        enabled: bool_field(v, "enabled"),
        audio_silent: bool_field(v, "audio_silent"),
        capture: str_field(v, "capture"),
        local_input_available: bool_field(v, "local_input_available"),
        sample_rate: opt_u32_field(v, "sample_rate").unwrap_or(0),
        frame_length: opt_u32_field(v, "frame_length").unwrap_or(0),
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    /// Upload an in-memory recorded clip to `POST /api/audio/transcribe` (`audio.py:89-150`).
    /// Audio bytes stay purely in memory and are never written to disk or logs.
    pub async fn voice_transcribe_audio(
        &self,
        gateway_id: String,
        profile: Option<String>,
        audio_bytes: Vec<u8>,
        mime_type: String,
    ) -> Result<VoiceTranscribeOutcome> {
        if audio_bytes.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Audio recording is empty.".into(),
            });
        }
        if audio_bytes.len() > AUDIO_MAX_TRANSCRIBE_BYTES {
            return Err(HermesError::InvalidConfig {
                message: "Audio recording exceeds the 25 MB gateway limit.".into(),
            });
        }
        self.require_rest(&gateway_id, "Voice transcription")?;
        let mime = clean_audio_mime(&mime_type);
        let data_url = format!("data:{mime};base64,{}", encode_base64(&audio_bytes));
        let timeout = Duration::from_millis(transcribe_timeout_ms(data_url.len()));
        let clean = clean_profile(profile.as_deref());
        let path = query_url("/api/audio/transcribe", clean, &[]);
        let body = json!({ "data_url": data_url, "mime_type": mime });
        let v = self
            .http_timed(&gateway_id, "POST", &path, clean, Some(body), 1024 * 1024, timeout)
            .await
            .map_err(|e| map_old_gateway_error("transcribe audio", e))?;
        Ok(VoiceTranscribeOutcome {
            ok: bool_field(&v, "ok"),
            transcript: str_field(&v, "transcript").trim().to_owned(),
            provider: opt_str_field(&v, "provider"),
        })
    }

    /// Synthesize text via `POST /api/audio/speak` (`audio.py:298-353`), decoding the
    /// returned `data_url` purely in memory.
    pub async fn voice_speak_text(
        &self,
        gateway_id: String,
        profile: Option<String>,
        text: String,
    ) -> Result<VoiceSpeakOutcome> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Text to speak cannot be empty.".into(),
            });
        }
        self.require_rest(&gateway_id, "Text-to-speech playback")?;
        let timeout = Duration::from_millis(speak_timeout_ms(trimmed.len()));
        let clean = clean_profile(profile.as_deref());
        let path = query_url("/api/audio/speak", clean, &[]);
        let v = self
            .http_timed(
                &gateway_id,
                "POST",
                &path,
                clean,
                Some(json!({ "text": trimmed })),
                AUDIO_SPEAK_MAX_RESPONSE_BYTES,
                timeout,
            )
            .await
            .map_err(|e| map_old_gateway_error("synthesize speech", e))?;
        let raw_url = opt_str_field(&v, "data_url").ok_or_else(|| HermesError::Protocol {
            message: "Gateway TTS response omitted audio data.".into(),
        })?;
        let (decoded_mime, audio_bytes) = decode_data_url(&raw_url).ok_or_else(|| HermesError::Protocol {
            message: "Gateway TTS response contained an invalid audio data URL.".into(),
        })?;
        let mime_type = opt_str_field(&v, "mime_type").unwrap_or(decoded_mime);
        Ok(VoiceSpeakOutcome {
            mime_type,
            provider: opt_str_field(&v, "provider"),
            audio_bytes,
        })
    }

    /// Acquire or release a warm-up lease on TTS (`POST /api/audio/tts-lease`).
    pub async fn voice_set_tts_lease(
        &self,
        gateway_id: String,
        profile: Option<String>,
        lease: String,
        active: bool,
    ) -> Result<AudioLeaseOutcome> {
        self.post_audio_lease(&gateway_id, profile, "/api/audio/tts-lease", "manage TTS leases", lease, active)
            .await
    }

    /// Acquire or release a warm-up lease on STT (`POST /api/audio/stt-lease`).
    pub async fn voice_set_stt_lease(
        &self,
        gateway_id: String,
        profile: Option<String>,
        lease: String,
        active: bool,
    ) -> Result<AudioLeaseOutcome> {
        self.post_audio_lease(&gateway_id, profile, "/api/audio/stt-lease", "manage STT leases", lease, active)
            .await
    }

    /// List configured ElevenLabs voices (`GET /api/audio/elevenlabs/voices`, keys remain on gateway).
    pub async fn voice_elevenlabs_voices(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<ElevenLabsVoicesOutcome> {
        self.require_rest(&gateway_id, "ElevenLabs voice listing")?;
        let clean = clean_profile(profile.as_deref());
        let path = query_url("/api/audio/elevenlabs/voices", clean, &[]);
        let v = self
            .http(&gateway_id, "GET", &path, clean, None)
            .await
            .map_err(|e| map_old_gateway_error("list ElevenLabs voices", e))?;
        let voices = v
            .get("voices")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(|r| {
                        let voice_id = opt_str_field(r, "voice_id")?;
                        let name = opt_str_field(r, "name").unwrap_or_else(|| voice_id.clone());
                        let label = opt_str_field(r, "label").unwrap_or_else(|| name.clone());
                        Some(ElevenLabsVoiceEntry { voice_id, name, label })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(ElevenLabsVoicesOutcome {
            available: bool_field(&v, "available"),
            voices,
            error: opt_str_field(&v, "error"),
        })
    }

    /// Arm the gateway's wake-word listener (`wake.start`). Call only after explicit user opt-in.
    pub async fn wake_start(
        &self,
        gateway_id: String,
        profile: Option<String>,
        surface: Option<String>,
        persist: Option<bool>,
        client_capture: Option<bool>,
        session_id: Option<String>,
    ) -> Result<WakeStartOutcome> {
        let mut obj = Map::new();
        if let Some(s) = surface.filter(|v| !v.trim().is_empty()) {
            obj.insert("surface".into(), json!(s.trim()));
        }
        if let Some(p) = persist {
            obj.insert("persist".into(), json!(p));
        }
        if let Some(cc) = client_capture {
            obj.insert("client_capture".into(), json!(cc));
        }
        if let Some(sid) = session_id.filter(|v| !v.trim().is_empty()) {
            obj.insert("session_id".into(), json!(sid.trim()));
        }
        let v = self
            .call_timed(&gateway_id, "wake.start", with_profile(params(Value::Object(obj)), &profile), WAKE_START_TIMEOUT_MS)
            .await
            .map_err(|e| map_old_gateway_error("start wake-word listening", e))?;
        Ok(WakeStartOutcome {
            started: bool_field(&v, "started"),
            reason: opt_str_field(&v, "reason"),
            hint: opt_str_field(&v, "hint"),
            phrase: opt_str_field(&v, "phrase"),
            provider: opt_str_field(&v, "provider"),
            owner_surface: opt_str_field(&v, "owner_surface"),
            enabled_persisted: v.get("enabled_persisted").and_then(Value::as_bool),
            capture: opt_str_field(&v, "capture"),
            sample_rate: opt_u32_field(&v, "sample_rate"),
            frame_length: opt_u32_field(&v, "frame_length"),
        })
    }

    /// Stop the caller's wake-word listener (`wake.stop`).
    pub async fn wake_stop(
        &self,
        gateway_id: String,
        profile: Option<String>,
        persist: Option<bool>,
    ) -> Result<WakeStopOutcome> {
        let mut obj = Map::new();
        if let Some(p) = persist {
            obj.insert("persist".into(), json!(p));
        }
        let v = self
            .call(&gateway_id, "wake.stop", with_profile(params(Value::Object(obj)), &profile))
            .await
            .map_err(|e| map_old_gateway_error("stop wake-word listening", e))?;
        Ok(WakeStopOutcome {
            stopped: bool_field(&v, "stopped"),
            reason: opt_str_field(&v, "reason"),
            disabled_persisted: bool_field(&v, "disabled_persisted"),
        })
    }

    /// Pause wake-word detector while STT capture owns the mic (`wake.pause`).
    pub async fn wake_pause(&self, gateway_id: String, profile: Option<String>) -> Result<WakePauseOutcome> {
        let v = self
            .call(&gateway_id, "wake.pause", with_profile(params(json!({})), &profile))
            .await
            .map_err(|e| map_old_gateway_error("pause wake-word listening", e))?;
        Ok(WakePauseOutcome {
            paused: bool_field(&v, "paused"),
            reason: opt_str_field(&v, "reason"),
        })
    }

    /// Resume wake-word detector after paused voice input (`wake.resume`).
    pub async fn wake_resume(&self, gateway_id: String, profile: Option<String>) -> Result<WakeResumeOutcome> {
        let v = self
            .call(&gateway_id, "wake.resume", with_profile(params(json!({})), &profile))
            .await
            .map_err(|e| map_old_gateway_error("resume wake-word listening", e))?;
        Ok(WakeResumeOutcome {
            resumed: bool_field(&v, "resumed"),
            reason: opt_str_field(&v, "reason"),
        })
    }

    /// Query wake-word availability, active ownership, and capture mode (`wake.status`).
    pub async fn wake_status(
        &self,
        gateway_id: String,
        profile: Option<String>,
        surface: Option<String>,
        client_capture: Option<bool>,
    ) -> Result<WakeStatusOutcome> {
        let mut obj = Map::new();
        if let Some(s) = surface.filter(|v| !v.trim().is_empty()) {
            obj.insert("surface".into(), json!(s.trim()));
        }
        if let Some(cc) = client_capture {
            obj.insert("client_capture".into(), json!(cc));
        }
        let v = self
            .call(&gateway_id, "wake.status", with_profile(params(Value::Object(obj)), &profile))
            .await
            .map_err(|e| map_old_gateway_error("inspect wake-word status", e))?;
        Ok(parse_wake_status(&v))
    }

    /// Stream client-captured 16 kHz int16 mono LE PCM frames to the armed wake detector (`wake.feed`).
    pub async fn wake_feed(
        &self,
        gateway_id: String,
        profile: Option<String>,
        pcm_int16_le: Vec<u8>,
        sample_rate: u32,
    ) -> Result<WakeFeedOutcome> {
        if pcm_int16_le.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Wake PCM frame cannot be empty.".into(),
            });
        }
        if pcm_int16_le.len() > WAKE_FEED_MAX_PCM_BYTES {
            return Err(HermesError::InvalidConfig {
                message: "Wake PCM frame exceeds the 64 KB cap.".into(),
            });
        }
        if pcm_int16_le.len() % 2 != 0 {
            return Err(HermesError::InvalidConfig {
                message: "Wake PCM must be aligned to 16-bit samples.".into(),
            });
        }
        if sample_rate != 0 && sample_rate != WAKE_EXPECTED_SAMPLE_RATE {
            return Err(HermesError::InvalidConfig {
                message: "Wake detection only accepts 16 kHz PCM.".into(),
            });
        }
        let body = json!({
            "pcm": encode_base64(&pcm_int16_le),
            "sample_rate": WAKE_EXPECTED_SAMPLE_RATE,
        });
        let v = self
            .call(&gateway_id, "wake.feed", with_profile(params(body), &profile))
            .await
            .map_err(|e| map_old_gateway_error("feed wake-word audio", e))?;
        Ok(WakeFeedOutcome {
            fed: bool_field(&v, "fed"),
            reason: opt_str_field(&v, "reason"),
        })
    }
}

impl HermesClient {
    async fn post_audio_lease(
        &self,
        gateway_id: &str,
        profile: Option<String>,
        endpoint: &str,
        feature: &str,
        lease: String,
        active: bool,
    ) -> Result<AudioLeaseOutcome> {
        let trimmed = lease.trim();
        if trimmed.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Audio lease identifier cannot be empty.".into(),
            });
        }
        self.require_rest(gateway_id, feature)?;
        let clean = clean_profile(profile.as_deref());
        let path = query_url(endpoint, clean, &[]);
        let v = self
            .http_timed(
                gateway_id,
                "POST",
                &path,
                clean,
                Some(json!({ "lease": trimmed, "active": active })),
                256 * 1024,
                Duration::from_millis(AUDIO_LEASE_TIMEOUT_MS),
            )
            .await
            .map_err(|e| map_old_gateway_error(feature, e))?;
        Ok(parse_lease_outcome(&v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speak_debug_output_never_includes_raw_audio_bytes() {
        let secret_marker = b"SUPER-SECRET-PCM-MARKER-998877".to_vec();
        let outcome = VoiceSpeakOutcome {
            mime_type: "audio/wav".into(),
            provider: Some("edge".into()),
            audio_bytes: secret_marker,
        };
        let rendered = format!("{outcome:?}");
        assert!(!rendered.contains("SUPER-SECRET"));
        assert!(!rendered.contains("83, 85, 80"));
        assert!(rendered.contains("<redacted 30 bytes>"));
    }

    #[test]
    fn timeout_helpers_match_desktop_bounds() {
        assert_eq!(transcribe_timeout_ms(10), AUDIO_MIN_TIMEOUT_MS);
        assert_eq!(transcribe_timeout_ms(3_000_000), 300_000);
        assert_eq!(transcribe_timeout_ms(100_000_000), AUDIO_MAX_TIMEOUT_MS);
        assert_eq!(speak_timeout_ms(100), AUDIO_MIN_TIMEOUT_MS);
        assert_eq!(speak_timeout_ms(10_000), 350_000);
        assert_eq!(WAKE_START_TIMEOUT_MS, 180_000);
    }

    #[test]
    fn parses_wake_detected_payload() {
        let ev = parse_wake_detected_event(
            r#"{"phrase":"Hey Hermes","profile":"work","start_new_session":true}"#.into(),
        )
        .expect("wake event");
        assert_eq!(ev.phrase, "Hey Hermes");
        assert_eq!(ev.profile.as_deref(), Some("work"));
        assert!(ev.start_new_session);
        assert!(parse_wake_detected_event(r#"{"phrase":""}"#.into()).is_none());
    }
}
