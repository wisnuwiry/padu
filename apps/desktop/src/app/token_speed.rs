//! Live output-token rate for the transcript's "Working for Ns" row.
//!
//! Providers stream text and reasoning chunks, not output-token counts, so
//! tokens are estimated like Pi Web: CJK characters count as one token and
//! every other character as a quarter. A reply's rate is its cumulative
//! estimated tokens over the time since its first streamed token; pauses make
//! it decay instead of hiding it, matching Pi Web's per-reply average.

use std::collections::HashMap;

use uuid::Uuid;

const TOKEN_SPEED_MIN_ELAPSED_MS: u64 = 500;

pub(super) fn estimate_output_tokens(text: &str) -> f64 {
    text.chars()
        .map(|character| if is_cjk(character) { 1.0 } else { 0.25 })
        .sum()
}

fn is_cjk(character: char) -> bool {
    matches!(
        character as u32,
        0x3000..=0x30ff
            | 0x3400..=0x9fff
            | 0xf900..=0xfaff
            | 0x20000..=0x2fa1f
            | 0xac00..=0xd7af
    )
}

struct ReplySpeed {
    turn_id: Option<Uuid>,
    started_at_ms: u64,
    tokens: f64,
}

#[derive(Default)]
pub(super) struct TokenSpeedMeter {
    sessions: HashMap<Uuid, ReplySpeed>,
}

impl TokenSpeedMeter {
    /// Feed one streamed text/reasoning delta; a new turn starts a new average.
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
        let entry = self
            .sessions
            .entry(session_id)
            .or_insert_with(|| ReplySpeed {
                turn_id,
                started_at_ms: at_ms,
                tokens: 0.0,
            });
        if entry.turn_id != turn_id {
            *entry = ReplySpeed {
                turn_id,
                started_at_ms: at_ms,
                tokens: 0.0,
            };
        }
        entry.tokens += tokens;
    }

    /// Cumulative tokens/s for the current reply, or `None` before 0.5s.
    pub(super) fn rate(&self, session_id: Uuid, now_ms: u64) -> Option<f64> {
        let entry = self.sessions.get(&session_id)?;
        if now_ms < entry.started_at_ms {
            return None;
        }
        let elapsed_ms = now_ms - entry.started_at_ms;
        if elapsed_ms <= TOKEN_SPEED_MIN_ELAPSED_MS {
            return None;
        }
        Some(entry.tokens / (elapsed_ms as f64 / 1_000.0))
    }

    /// The suffix for a working label, or `None` before the reply has run 0.5s.
    pub(super) fn suffix(&self, session_id: Uuid, now_ms: u64) -> Option<String> {
        self.rate(session_id, now_ms)
            .map(|rate| format!(" · {rate:.1} tokens/s"))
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

    fn assert_rate(meter: &TokenSpeedMeter, now_ms: u64, expected: f64) {
        let rate = meter.rate(id(1), now_ms).expect("rate should be visible");
        assert!((rate - expected).abs() < 1e-9, "{rate} != {expected}");
    }

    #[test]
    fn estimates_cjk_and_other_characters_like_pi_web() {
        assert_eq!(estimate_output_tokens("hello"), 1.25);
        assert_eq!(estimate_output_tokens("你好"), 2.0);
        assert_eq!(estimate_output_tokens("😀"), 0.25);
        assert_eq!(estimate_output_tokens(""), 0.0);
    }

    #[test]
    fn reports_the_cumulative_average_from_the_first_streamed_token() {
        let mut meter = TokenSpeedMeter::default();
        meter.record(id(1), Some(id(7)), 10_000, &"a".repeat(80));
        assert_eq!(meter.rate(id(1), 10_500), None);
        assert_rate(&meter, 11_000, 20.0);
        meter.record(id(1), Some(id(7)), 12_000, &"a".repeat(320));
        assert_rate(&meter, 12_000, 50.0);
    }

    #[test]
    fn keeps_decaying_through_pauses_and_formats_one_decimal() {
        let mut meter = TokenSpeedMeter::default();
        meter.record(id(1), Some(id(7)), 0, &"a".repeat(160));
        assert_eq!(meter.suffix(id(1), 500), None);
        assert_eq!(meter.suffix(id(1), 1_000), Some(" · 40.0 tokens/s".into()));
        assert_eq!(meter.suffix(id(1), 3_000), Some(" · 13.3 tokens/s".into()));
        assert_eq!(meter.suffix(id(1), 4_000), Some(" · 10.0 tokens/s".into()));
    }

    #[test]
    fn resets_when_the_turn_changes_and_clears() {
        let mut meter = TokenSpeedMeter::default();
        meter.record(id(1), Some(id(7)), 0, &"a".repeat(160));
        assert_rate(&meter, 2_000, 20.0);
        meter.record(id(1), Some(id(8)), 2_000, &"a".repeat(80));
        assert_rate(&meter, 3_000, 20.0);
        meter.record(id(1), Some(id(8)), 3_000, &"a".repeat(80));
        assert_rate(&meter, 3_000, 40.0);
        meter.clear(id(1));
        assert_eq!(meter.rate(id(1), 4_000), None);
    }
}
