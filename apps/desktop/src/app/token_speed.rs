//! Live output-token rate for the transcript's "Working for Ns" row.
//!
//! Providers stream text and reasoning chunks, not output-token counts, so
//! tokens are estimated from the characters a client receives (ASCII ≈ 4
//! characters per token, CJK and other non-ASCII ≈ 1 character per token).
//! The rate is estimated tokens in a 4-second sliding window divided by the
//! observed span of that window. Samples are bucketed so a render frame walks
//! at most ~40 entries, and nothing here touches disk, network or the UI clock.

use std::collections::{HashMap, VecDeque};

use uuid::Uuid;

pub(super) const TOKEN_SPEED_WINDOW_MS: u64 = 4_000;
/// No output for this long means there is no current speed to show.
pub(super) const TOKEN_SPEED_IDLE_MS: u64 = 2_000;
/// The working label must have run longer than this before a speed appears.
pub(super) const TOKEN_SPEED_MIN_ELAPSED_SECONDS: u64 = 2;
const SAMPLE_BUCKET_MS: u64 = 100;
const MIN_SPAN_MS: u64 = 1_000;

pub(super) fn estimate_output_tokens(text: &str) -> f64 {
    text.chars()
        .map(|character| {
            if character.is_ascii() {
                0.25
            } else {
                1.0
            }
        })
        .sum()
}

struct Sample {
    at_ms: u64,
    tokens: f64,
}

struct SessionSpeed {
    turn_id: Option<Uuid>,
    samples: VecDeque<Sample>,
}

#[derive(Default)]
pub(super) struct TokenSpeedMeter {
    sessions: HashMap<Uuid, SessionSpeed>,
}

impl TokenSpeedMeter {
    /// Feed one streamed text/reasoning delta; a new turn starts a new window.
    pub(super) fn record(
        &mut self,
        session_id: Uuid,
        turn_id: Option<Uuid>,
        at_ms: u64,
        delta: &str,
    ) {
        let tokens = estimate_output_tokens(delta);
        if tokens <= 0.0 {
            return;
        }
        let stale = self.sessions.get(&session_id).is_some_and(|entry| {
            entry.turn_id != turn_id
                || entry
                    .samples
                    .back()
                    .is_some_and(|last| at_ms < last.at_ms.saturating_sub(TOKEN_SPEED_WINDOW_MS))
        });
        if stale {
            self.sessions.remove(&session_id);
        }
        let entry = self
            .sessions
            .entry(session_id)
            .or_insert_with(|| SessionSpeed {
                turn_id,
                samples: VecDeque::new(),
            });
        let at = entry
            .samples
            .back()
            .map_or(at_ms, |last| at_ms.max(last.at_ms));
        if let Some(last) = entry.samples.back_mut()
            && at.saturating_sub(last.at_ms) < SAMPLE_BUCKET_MS
        {
            last.tokens += tokens;
        } else {
            entry.samples.push_back(Sample { at_ms: at, tokens });
        }
        while entry
            .samples
            .front()
            .is_some_and(|first| at.saturating_sub(first.at_ms) > TOKEN_SPEED_WINDOW_MS)
        {
            entry.samples.pop_front();
        }
    }

    /// Rounded tokens/s, or `None` when no output is currently being produced.
    pub(super) fn rate(&self, session_id: Uuid, now_ms: u64) -> Option<u32> {
        let entry = self.sessions.get(&session_id)?;
        let last = entry.samples.back()?;
        if now_ms < last.at_ms || now_ms.saturating_sub(last.at_ms) > TOKEN_SPEED_IDLE_MS {
            return None;
        }
        let mut tokens = 0.0;
        let mut oldest = now_ms;
        for sample in &entry.samples {
            if sample.at_ms <= now_ms && now_ms - sample.at_ms <= TOKEN_SPEED_WINDOW_MS {
                tokens += sample.tokens;
                oldest = oldest.min(sample.at_ms);
            }
        }
        let span_ms = (now_ms - oldest).clamp(MIN_SPAN_MS, TOKEN_SPEED_WINDOW_MS);
        let rounded = (tokens / (span_ms as f64 / 1_000.0)).round() as u32;
        (rounded >= 1).then_some(rounded)
    }

    /// The suffix for a working label, or `None` when it must stay hidden.
    pub(super) fn suffix(
        &self,
        session_id: Uuid,
        now_ms: u64,
        elapsed_seconds: u64,
    ) -> Option<String> {
        if elapsed_seconds <= TOKEN_SPEED_MIN_ELAPSED_SECONDS {
            return None;
        }
        self.rate(session_id, now_ms)
            .map(|rate| format!(" · {rate} tokens/s"))
    }

    pub(super) fn clear(&mut self, session_id: Uuid) {
        self.sessions.remove(&session_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(value: u128) -> Uuid {
        Uuid::from_u128(value)
    }

    #[test]
    fn estimates_ascii_and_cjk_characters() {
        assert_eq!(estimate_output_tokens("hello"), 1.25);
        assert_eq!(estimate_output_tokens("你好"), 2.0);
        assert_eq!(estimate_output_tokens(""), 0.0);
    }

    #[test]
    fn reports_a_rounded_live_rate_from_streamed_deltas() {
        let mut meter = TokenSpeedMeter::default();
        meter.record(id(1), Some(id(7)), 1_000, &"a".repeat(160));
        meter.record(id(1), Some(id(7)), 1_050, &"a".repeat(160));
        assert_eq!(meter.rate(id(1), 2_000), Some(80));
    }

    #[test]
    fn hides_before_two_seconds_and_without_current_output() {
        let mut meter = TokenSpeedMeter::default();
        assert_eq!(meter.suffix(id(1), 0, 3), None);
        meter.record(id(1), Some(id(7)), 0, &"a".repeat(160));
        assert_eq!(meter.suffix(id(1), 1_000, TOKEN_SPEED_MIN_ELAPSED_SECONDS), None);
        assert_eq!(meter.suffix(id(1), 1_000, 3), Some(" · 40 tokens/s".into()));
        assert_eq!(meter.suffix(id(1), 1_001 + TOKEN_SPEED_IDLE_MS, 30), None);
        assert_eq!(
            meter.suffix(id(1), 1_000 + TOKEN_SPEED_WINDOW_MS + 1, 30),
            None
        );
    }

    #[test]
    fn never_shows_zero_tokens_per_second() {
        let mut meter = TokenSpeedMeter::default();
        meter.record(id(1), Some(id(7)), 0, "a");
        assert_eq!(meter.rate(id(1), 1_000), None);
    }

    #[test]
    fn drops_old_samples_and_resets_when_the_turn_changes() {
        let mut meter = TokenSpeedMeter::default();
        meter.record(id(1), Some(id(7)), 0, &"a".repeat(1_600));
        assert_eq!(meter.rate(id(1), TOKEN_SPEED_WINDOW_MS + 1_000), None);
        meter.record(
            id(1),
            Some(id(8)),
            TOKEN_SPEED_WINDOW_MS + 1_000,
            &"a".repeat(160),
        );
        assert_eq!(meter.rate(id(1), TOKEN_SPEED_WINDOW_MS + 2_000), Some(40));
        meter.clear(id(1));
        assert_eq!(meter.rate(id(1), TOKEN_SPEED_WINDOW_MS + 2_000), None);
    }
}
