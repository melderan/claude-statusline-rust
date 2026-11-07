use crate::*;

// ─────────────────────────────────────────────────────────────────────
// Voice card: what this session sounds like, from claude-code-tts.
// Contract: docs/voice-card.md in github.com/melderan/claude-code-tts
// (schema 1). The card is the only file read; config.json and the
// session files belong to that project and may change shape.
// ─────────────────────────────────────────────────────────────────────

pub(crate) const VOICE_CARD_SCHEMA: i64 = 1;

#[derive(Deserialize, Default)]
pub(crate) struct VoiceCard {
    pub(crate) schema: Option<i64>,
    pub(crate) persona: Option<String>,
    pub(crate) voice: Option<String>,
    pub(crate) speed: Option<f64>,
    pub(crate) muted: Option<bool>,
}

/// The session id claude-tts keys the card by: `$CLAUDE_TTS_SESSION` when the
/// environment sets it (a launcher can use it to name the session), else the
/// Claude Code project folder name. The pin under `active/<host>-<pid>.session`
/// is not tried: the binary has no portable parent pid, and the first two
/// cover the usual setups.
pub(crate) fn voice_session(env_session: Option<&str>, project_dir: &str) -> Option<String> {
    if let Some(s) = env_session
        && !s.is_empty()
    {
        return Some(s.to_string());
    }
    if project_dir.is_empty() {
        return None;
    }
    Some(project_slug(project_dir))
}

/// `/Users/me/code/app` becomes `-Users-me-code-app`: every character that
/// is not an ASCII letter or digit turns into a dash.
pub(crate) fn project_slug(dir: &str) -> String {
    dir.chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect()
}

pub(crate) fn voice_card_path(home: &str, session: &str) -> String {
    format!("{}/.claude-tts/voice.d/{}.json", home, session)
}

/// Reads the card; None when there is none (the session never spoke) or
/// it cannot be read. Never a guess.
pub(crate) fn read_voice_card(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// `voice: narrator (en_US-demo-medium) 2.0x`, `muted` appended when
/// the session is muted. None for a card of another schema or without a
/// persona. The engine's voice string is shortened to the part after the
/// last colon (a speaker preset), so `some-engine/model-bf16:speaker_a`
/// reads as `speaker_a`.
pub(crate) fn voice_segment(card_json: &str) -> Option<String> {
    let card: VoiceCard = serde_json::from_str(card_json).ok()?;
    if card.schema != Some(VOICE_CARD_SCHEMA) {
        return None;
    }
    let persona = card.persona.as_deref().filter(|p| !p.is_empty())?;
    let mut s = format!("voice: {}", persona);
    if let Some(v) = card.voice.as_deref()
        && !v.is_empty()
    {
        let short = v.rsplit(':').next().unwrap_or(v);
        let _ = write!(s, " ({})", short);
    }
    if let Some(sp) = card.speed {
        let _ = write!(s, " {:.1}x", sp);
    }
    if card.muted == Some(true) {
        s.push_str(" muted");
    }
    Some(s)
}

// ─────────────────────────────────────────────────────────────────────
// Meeting hold: while another app has the Mac's microphone, claude-code-tts
// holds every voice (9.82.0 and later). Contract: the `meeting` key of
// ~/.claude-tts/playback.json, `{"apps": ["us.zoom.xos"], "since": <epoch
// seconds>}`, absent or null when there is no call; on when `apps` is a
// non-empty list. It sits beside `paused` and says nothing about it.
// docs/http-bridge.md in github.com/melderan/claude-code-tts has the same
// field on GET /pause.
// ─────────────────────────────────────────────────────────────────────

#[derive(Deserialize, Default)]
struct Playback {
    meeting: Option<Meeting>,
}

#[derive(Deserialize)]
struct Meeting {
    #[serde(default)]
    apps: Vec<serde_json::Value>,
    since: Option<serde_json::Value>,
}

pub(crate) fn playback_path(home: &str) -> String {
    format!("{}/.claude-tts/playback.json", home)
}

/// `meeting hold since 15:00Z`, amber, while a call holds the voices; the
/// time is when the call took the microphone. `meeting hold` alone when
/// `since` is missing or not a number. None with no call, or for a file
/// that does not parse: never a guess.
pub(crate) fn meeting_segment(playback_json: &str, cfg: &Config) -> Option<String> {
    let pb: Playback = serde_json::from_str(playback_json).ok()?;
    let m = pb.meeting?;
    if m.apps.is_empty() {
        return None;
    }
    let mut s = format!("{}meeting hold{}", c(cfg, AMBER), reset(cfg));
    if let Some(since) = m.since.as_ref().and_then(|v| v.as_f64())
        && since.is_finite()
        && since > 0.0
    {
        let _ = write!(s, " since {}", fmt_hm_utc(since as i64));
    }
    Some(s)
}

#[cfg(test)]
mod meeting_tests {
    use super::*;

    fn plain() -> Config {
        Config {
            color: false,
            ..Config::default()
        }
    }

    #[test]
    fn a_call_shows_the_hold_and_when_it_began() {
        let pb = r#"{"paused":false,"meeting":{"apps":["us.zoom.xos"],"since":1793080800.12}}"#;
        // 1793080800 is 2026-10-27T06:00:00Z (`date -u -d @1793080800`).
        assert_eq!(
            meeting_segment(pb, &plain()).as_deref(),
            Some("meeting hold since 06:00Z")
        );
        let coloured = meeting_segment(pb, &Config::default()).unwrap();
        assert!(coloured.starts_with(AMBER), "{coloured:?}");
    }

    #[test]
    fn no_call_shows_nothing() {
        for pb in [
            r#"{"paused":true}"#,
            r#"{"meeting":null}"#,
            r#"{"meeting":{"apps":[],"since":1793080800}}"#,
            "not json",
        ] {
            assert_eq!(meeting_segment(pb, &plain()), None, "{pb}");
        }
    }

    #[test]
    fn a_since_that_is_not_a_number_drops_the_time() {
        let pb = r#"{"meeting":{"apps":["Granola[412]"],"since":"2026-10-27T15:00:00Z"}}"#;
        assert_eq!(
            meeting_segment(pb, &plain()).as_deref(),
            Some("meeting hold")
        );
    }
}
