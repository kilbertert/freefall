//! Live duplex voice session controller (`gemini-live` / `openai-realtime`),
//! `LiveSupport` capability & eligibility checks, transcript + activity state
//! transitions, and instant barge-in `VoicePlayer` playback flush.
//!
//! 1:1 OS-neutral port of macOS `LiveProviders`, `LiveSupport.swift`, and the
//! Live session handling in `ClientSession.swift` / `AppState.swift`.

use std::sync::Arc;

use freefall_client_core::media::{self, MediaKind};
pub use freefall_client_core::protocol::brain::{LiveActivity, LiveStart, LiveState, LiveTranscript, Speaker};

use crate::audio::mic::PcmSink;
use crate::audio::pcm::PillState;
use crate::audio::speech::{LocalSpeechModel, VoiceConfig, VoiceNotice, live_refused_notice};

/// Allowed Live backends the desktop app may start (`LiveProviders` in `Protocol.swift`).
pub struct LiveProviders;

impl LiveProviders {
    /// Default app live provider (`gemini-live:gemini-live-1`).
    pub const APP_DEFAULT: &'static str = "gemini-live:gemini-live-1";

    /// Allowed app live vendor prefixes (untested stubs like `qwen`/`dashscope`
    /// and `fake` are excluded for desktop app runs).
    pub const APP_VENDORS: [&'static str; 6] = [
        "gemini-live",
        "gemini",
        "gemini-duplex",
        "openai-realtime",
        "realtime",
        "openai",
    ];

    /// Return `spec` when the desktop app is permitted to start it, else [`Self::APP_DEFAULT`].
    pub fn for_app(spec: Option<&str>) -> String {
        let Some(raw) = spec.map(str::trim).filter(|s| !s.is_empty()) else {
            return Self::APP_DEFAULT.into();
        };
        let vendor = raw.split(':').next().unwrap_or("").to_ascii_lowercase();
        if Self::APP_VENDORS.contains(&vendor.as_str()) {
            raw.to_string()
        } else {
            Self::APP_DEFAULT.into()
        }
    }

    /// Cloud company receiving live audio for `spec`, or `None` if unknown/local.
    pub fn company(spec: &str) -> Option<&'static str> {
        let vendor = spec.trim().split(':').next().unwrap_or("").to_ascii_lowercase();
        match vendor.as_str() {
            "gemini-live" | "gemini" | "gemini-duplex" => Some("Google"),
            "openai-realtime" | "realtime" | "openai" => Some("OpenAI"),
            _ => None,
        }
    }
}

/// Capability advertisement and eligibility gating for Live duplex voice.
pub struct LiveSupport;

/// Result of checking whether Live mode may start right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveEligibility {
    /// Allowed to start Live duplex mode.
    Allowed,
    /// Refused because voice stays local (never asks consent when refused).
    RefusedLocalVoice(VoiceNotice),
    /// Consent disclosure must be accepted for the Live provider's company first.
    NeedsConsent { company: &'static str },
}

impl LiveSupport {
    /// Voice/Live capabilities advertised in `session.create.capabilities`.
    pub const VOICE_CAPABILITIES: [&'static str; 2] = ["live", "voice.out"];

    /// Build the dynamic capability list for `session.create` including voice/live.
    pub fn capabilities(has_draw_overlay: bool, drawings_visible: bool, is_private: bool) -> Vec<&'static str> {
        let mut caps = vec!["ax.query", "ax.elements", "live", "voice.out"];
        if has_draw_overlay {
            caps.push("draw");
            if drawings_visible && !is_private {
                caps.push("draw.visible");
            }
        }
        caps
    }

    /// Check whether Live mode is eligible to start.
    ///
    /// Order matches macOS `AppState.setLive(true)`:
    /// 1. Local voice refusal FIRST (before asking for any disclosure consent!).
    /// 2. Disclosure consent coverage for the Live model's company.
    pub fn check_eligibility(
        voice: &VoiceConfig,
        brain_reports_voice_local: Option<bool>,
        live_provider: Option<&str>,
        consent_covers_live: bool,
    ) -> LiveEligibility {
        if voice.voice_kept_local() || VoiceConfig::stays_local(brain_reports_voice_local) {
            let model = LocalSpeechModel::named(Some(&voice.model));
            return LiveEligibility::RefusedLocalVoice(live_refused_notice(model, voice.local));
        }
        if !consent_covers_live {
            let resolved = LiveProviders::for_app(live_provider);
            let company = LiveProviders::company(&resolved).unwrap_or("Google");
            return LiveEligibility::NeedsConsent { company };
        }
        LiveEligibility::Allowed
    }
}

/// Decision returned by [`LiveSessionController::request_start`].
#[derive(Debug, Clone, PartialEq)]
pub enum LiveStartDecision {
    /// Already active; no action required.
    AlreadyActive,
    /// Blocked because voice stays local.
    RefusedLocalVoice(VoiceNotice),
    /// User must accept updated disclosure before Live starts (`wants_live` set to `true`).
    NeedsConsent { company: &'static str },
    /// Ready to open the microphone and send `live.start` with this payload.
    Start(LiveStart),
}

/// Overlay / UI effect triggered by a `live.state` event from the brain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveStateEffect {
    pub overlay_state: PillState,
    pub stop_microphone: bool,
    pub flushed_voice: bool,
    pub detail: Option<String>,
    pub error: Option<String>,
}

/// Bubble / UI effect triggered by a `live.transcript` event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveTranscriptEffect {
    /// User transcript displayed with live caret.
    UserTranscript { text: String, is_final: bool },
    /// Agent spoken/text reply displayed as speech bubble.
    AgentReply { text: String, is_final: bool },
}

/// Effect triggered by a `live.activity` event (including barge-in flush).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveActivityEffect {
    pub flushed_voice: bool,
    pub set_listening: bool,
    pub user_active: bool,
    pub agent_active: bool,
}

/// Reconnect reconciliation decision (`AppState.swift:982-986`).
#[derive(Debug, Clone, PartialEq)]
pub enum ReconnectLiveAction {
    None,
    Restart(LiveStart),
    EndBecauseVoiceLocal,
}

/// Latest live transcript snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptSnapshot {
    pub role: Speaker,
    pub text: String,
    pub is_final: bool,
}

/// Live duplex voice session state machine and `VoicePlayer` coordinator.
pub struct LiveSessionController {
    active: bool,
    wants_live: bool,
    /// Spoken replies in Live mode are opt-in (`false` by default).
    speak_live: bool,
    stopped: bool,
    provider: Option<String>,
    detail: Option<String>,
    user_active: bool,
    agent_active: bool,
    last_transcript: Option<TranscriptSnapshot>,
    audio_seq: u32,
    sink: Arc<dyn PcmSink>,
}

impl LiveSessionController {
    pub fn new(sink: Arc<dyn PcmSink>) -> Self {
        Self {
            active: false,
            wants_live: false,
            speak_live: false,
            stopped: false,
            provider: None,
            detail: None,
            user_active: false,
            agent_active: false,
            last_transcript: None,
            audio_seq: 0,
            sink,
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn wants_live(&self) -> bool {
        self.wants_live
    }

    pub fn speak_live(&self) -> bool {
        self.speak_live
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped
    }

    pub fn provider(&self) -> Option<&str> {
        self.provider.as_deref()
    }

    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    pub fn user_active(&self) -> bool {
        self.user_active
    }

    pub fn agent_active(&self) -> bool {
        self.agent_active
    }

    pub fn last_transcript(&self) -> Option<&TranscriptSnapshot> {
        self.last_transcript.as_ref()
    }

    /// Toggle opt-in Live agent voice output. Turning it off immediately flushes
    /// any queued audio in `VoicePlayer`.
    pub fn set_speak_live(&mut self, speak: bool) {
        let was_on = self.speak_live;
        self.speak_live = speak;
        if was_on && !speak {
            self.sink.flush();
        }
    }

    /// Request starting Live duplex mode. Validates eligibility (local-voice
    /// refusal first, then consent) and produces the `live.start` payload.
    pub fn request_start(
        &mut self,
        voice: &VoiceConfig,
        brain_reports_voice_local: Option<bool>,
        live_provider: Option<&str>,
        consent_covers_live: bool,
    ) -> LiveStartDecision {
        if self.active {
            return LiveStartDecision::AlreadyActive;
        }
        match LiveSupport::check_eligibility(voice, brain_reports_voice_local, live_provider, consent_covers_live) {
            LiveEligibility::RefusedLocalVoice(notice) => {
                self.wants_live = false;
                LiveStartDecision::RefusedLocalVoice(notice)
            }
            LiveEligibility::NeedsConsent { company } => {
                self.wants_live = true;
                LiveStartDecision::NeedsConsent { company }
            }
            LiveEligibility::Allowed => {
                let resolved = LiveProviders::for_app(live_provider);
                self.wants_live = false;
                self.active = true;
                self.stopped = false;
                self.provider = Some(resolved.clone());
                self.detail = Some("Starting".into());
                LiveStartDecision::Start(LiveStart {
                    provider: Some(resolved),
                    speak: Some(self.speak_live),
                })
            }
        }
    }

    /// Encode a 24 kHz mono PCM16LE chunk as a binary `audio_in` frame (`kind = 2`).
    /// Returns `None` if Live mode is not active or stopped.
    pub fn encode_audio_in(&mut self, ts: f64, pcm_le_24k_mono: &[u8]) -> Option<Vec<u8>> {
        if !self.active || self.stopped || pcm_le_24k_mono.is_empty() {
            return None;
        }
        self.audio_seq = self.audio_seq.wrapping_add(1);
        Some(media::encode(MediaKind::AudioIn, ts, self.audio_seq, pcm_le_24k_mono))
    }

    /// Handle an incoming binary media frame from the brain.
    /// Plays `MediaKind::VoiceOut` (`kind = 3`) ONLY when `speak_live && !stopped && active`.
    /// Returns `Ok(true)` if audio was played, `Ok(false)` if ignored/dropped.
    pub fn handle_media_frame(&self, frame: &[u8]) -> Result<bool, String> {
        let (kind, _ts, _seq, payload) = media::decode(frame)?;
        if kind != MediaKind::VoiceOut {
            return Ok(false);
        }
        if !self.active || !self.speak_live || self.stopped || payload.is_empty() {
            return Ok(false);
        }
        self.sink.play(payload);
        Ok(true)
    }

    /// Process a `live.state` event from the brain.
    pub fn handle_live_state(&mut self, state: &LiveState, sends_microphone: bool) -> LiveStateEffect {
        let formatted_detail = state.error.clone().or_else(|| {
            state.provider.as_deref().map(|p| {
                let model = p.rsplit(':').next().unwrap_or(p);
                let fps = state.fps.unwrap_or(1.0).round() as i64;
                format!("{model} · {fps} fps")
            })
        });

        let mut flushed_voice = false;
        let mut stop_microphone = false;

        if state.on {
            self.active = true;
            if let Some(p) = &state.provider {
                self.provider = Some(p.clone());
            }
            self.detail = formatted_detail.clone();
        } else {
            if self.active {
                stop_microphone = true;
            }
            self.active = false;
            self.user_active = false;
            self.agent_active = false;
            self.detail = formatted_detail.clone();
            self.sink.flush();
            flushed_voice = true;
        }

        let overlay_state = if let Some(err) = &state.error {
            PillState::Error(err.clone())
        } else if state.on && sends_microphone {
            PillState::Listening
        } else {
            PillState::Idle
        };

        LiveStateEffect {
            overlay_state,
            stop_microphone,
            flushed_voice,
            detail: formatted_detail,
            error: state.error.clone(),
        }
    }

    /// Process a `live.transcript` event from the brain.
    pub fn handle_live_transcript(&mut self, transcript: &LiveTranscript) -> LiveTranscriptEffect {
        let is_final = transcript.is_final.unwrap_or(false);
        self.last_transcript = Some(TranscriptSnapshot {
            role: transcript.role,
            text: transcript.text.clone(),
            is_final,
        });
        match transcript.role {
            Speaker::User => LiveTranscriptEffect::UserTranscript {
                text: transcript.text.clone(),
                is_final,
            },
            Speaker::Agent => LiveTranscriptEffect::AgentReply {
                text: transcript.text.clone(),
                is_final,
            },
        }
    }

    /// Process a `live.activity` event from the brain.
    ///
    /// On barge-in (`interrupted == Some(true)`), IMMEDIATELY flushes `VoicePlayer`.
    pub fn handle_live_activity(&mut self, activity: &LiveActivity, agent_busy: bool) -> LiveActivityEffect {
        match activity.who {
            Speaker::User => self.user_active = activity.active,
            Speaker::Agent => self.agent_active = activity.active,
        }
        let mut flushed_voice = false;
        if activity.interrupted == Some(true) {
            self.sink.flush();
            self.agent_active = false;
            flushed_voice = true;
        }
        let set_listening = activity.who == Speaker::User && activity.active && !agent_busy;
        LiveActivityEffect {
            flushed_voice,
            set_listening,
            user_active: self.user_active,
            agent_active: self.agent_active,
        }
    }

    /// Stop Live mode (user toggled Live off or disconnected). Flushes voice immediately.
    /// Returns `true` if Live was active (caller should send `live.stop` when notifying).
    pub fn stop(&mut self) -> bool {
        let was_active = self.active;
        self.active = false;
        self.wants_live = false;
        self.detail = None;
        self.user_active = false;
        self.agent_active = false;
        self.sink.flush();
        was_active
    }

    /// Emergency stop (Esc twice or Stop button): halts Live and flushes audio at once.
    pub fn on_stop(&mut self) -> bool {
        self.stopped = true;
        self.stop()
    }

    /// Reconcile Live state after reconnecting to the brain (`AppState.swift:982-986`).
    pub fn on_reconnect(
        &mut self,
        voice: &VoiceConfig,
        brain_reports_voice_local: Option<bool>,
        live_provider: Option<&str>,
    ) -> ReconnectLiveAction {
        if !self.active {
            return ReconnectLiveAction::None;
        }
        if voice.voice_kept_local() || VoiceConfig::stays_local(brain_reports_voice_local) {
            self.stop();
            return ReconnectLiveAction::EndBecauseVoiceLocal;
        }
        let resolved = LiveProviders::for_app(live_provider.or(self.provider.as_deref()));
        self.provider = Some(resolved.clone());
        self.detail = Some("Starting".into());
        ReconnectLiveAction::Restart(LiveStart {
            provider: Some(resolved),
            speak: Some(self.speak_live),
        })
    }
}
