/** Live output-token rate for the "working" indicator.
 *
 * Providers stream characters, not output-token counts, so tokens are
 * estimated the same way Pi Web does it: CJK characters count as one token and
 * every other character as a quarter. A reply's rate is its cumulative
 * estimated tokens over the time since its first streamed token; pauses make
 * it decay instead of hiding it, matching Pi Web's per-reply average.
 */

export const TOKEN_SPEED_MIN_ELAPSED_MS = 500

// CJK characters ~1 token each; other characters ~4 chars/token.
const CJK_PATTERN = /[\u3000-\u30ff\u3400-\u9fff\uf900-\ufaff\u{20000}-\u{2fa1f}\uac00-\ud7af]/u

export function estimateOutputTokens(text: string): number {
  let tokens = 0
  for (const character of text) {
    tokens += CJK_PATTERN.test(character) ? 1 : 0.25
  }
  return tokens
}

interface ReplySpeed {
  turnId: string | null
  startedAtMs: number
  tokens: number
}

export interface TokenSpeedMeter {
  /** Feed one streamed text/reasoning delta; `turnId` resets an old turn. */
  record(sessionId: string, turnId: string | null, atMs: number, delta: string): void
  /** Cumulative tokens/s for the current reply, or null before 0.5s. */
  rate(sessionId: string, nowMs: number): number | null
  clear(sessionId: string): void
}

export function createTokenSpeedMeter(): TokenSpeedMeter {
  const sessions = new Map<string, ReplySpeed>()

  return {
    record(sessionId, turnId, atMs, delta) {
      const tokens = estimateOutputTokens(delta)
      if (tokens <= 0) return
      let entry = sessions.get(sessionId)
      if (!entry || entry.turnId !== turnId) {
        entry = { turnId, startedAtMs: atMs, tokens: 0 }
        sessions.set(sessionId, entry)
      }
      entry.tokens += tokens
    },
    rate(sessionId, nowMs) {
      const entry = sessions.get(sessionId)
      if (!entry || nowMs < entry.startedAtMs) return null
      const elapsedMs = nowMs - entry.startedAtMs
      if (elapsedMs <= TOKEN_SPEED_MIN_ELAPSED_MS) return null
      return entry.tokens / (elapsedMs / 1_000)
    },
    clear(sessionId) {
      sessions.delete(sessionId)
    },
  }
}

/** The suffix for a working label, or null before the reply has run 0.5s. */
export function tokenSpeedSuffix(
  meter: TokenSpeedMeter,
  sessionId: string,
  nowMs: number,
): string | null {
  const rate = meter.rate(sessionId, nowMs)
  return rate === null ? null : ` · ${rate.toFixed(1)} tokens/s`
}
