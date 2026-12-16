/** Live output-token rate for the "working" indicator.
 *
 * Providers stream text (`textDelta`) and thinking (`reasoningDelta`) chunks,
 * not output-token counts, so tokens are estimated from the characters a
 * client receives: ASCII ≈ 4 characters per token, CJK and other non-ASCII
 * ≈ 1 character per token. The rate is the estimated tokens produced over the
 * observed part of a 4-second sliding window, in tokens/s. It is deliberately
 * a live rate, not a cumulative turn average: a turn that stops producing
 * output (a tool call, a provider stall) is not "generating tokens".
 */

export const TOKEN_SPEED_WINDOW_MS = 4_000
/** No output for this long means there is no current speed to show. */
export const TOKEN_SPEED_IDLE_MS = 2_000
/** The working label must have run longer than this before a speed appears. */
export const TOKEN_SPEED_MIN_ELAPSED_SECONDS = 2
/** Samples within one bucket merge, bounding work done by a render frame. */
const SAMPLE_BUCKET_MS = 100
const MIN_SPAN_MS = 1_000

export function estimateOutputTokens(text: string): number {
  let tokens = 0
  for (const character of text) {
    tokens += character.charCodeAt(0) < 128 ? 0.25 : 1
  }
  return tokens
}

interface TokenSample {
  atMs: number
  tokens: number
}

interface SessionSpeed {
  turnId: string | null
  samples: TokenSample[]
}

export interface TokenSpeedMeter {
  /** Feed one streamed text/reasoning delta; `turnId` resets an old turn. */
  record(sessionId: string, turnId: string | null, atMs: number, delta: string): void
  /** Rounded tokens/s, or null when no output is currently being produced. */
  rate(sessionId: string, nowMs: number): number | null
  clear(sessionId: string): void
}

export function createTokenSpeedMeter(): TokenSpeedMeter {
  const sessions = new Map<string, SessionSpeed>()

  const prune = (entry: SessionSpeed, nowMs: number) => {
    while (entry.samples.length && nowMs - entry.samples[0]!.atMs > TOKEN_SPEED_WINDOW_MS) {
      entry.samples.shift()
    }
  }

  return {
    record(sessionId, turnId, atMs, delta) {
      const tokens = estimateOutputTokens(delta)
      if (tokens <= 0) return
      let entry = sessions.get(sessionId)
      if (!entry || entry.turnId !== turnId || (entry.samples.length && atMs < entry.samples.at(-1)!.atMs - TOKEN_SPEED_WINDOW_MS)) {
        entry = { turnId, samples: [] }
        sessions.set(sessionId, entry)
      }
      const last = entry.samples.at(-1)
      const at = Math.max(atMs, last?.atMs ?? atMs)
      if (last && at - last.atMs < SAMPLE_BUCKET_MS) {
        last.tokens += tokens
      } else {
        entry.samples.push({ atMs: at, tokens })
      }
      prune(entry, at)
    },
    rate(sessionId, nowMs) {
      const entry = sessions.get(sessionId)
      if (!entry) return null
      prune(entry, nowMs)
      const last = entry.samples.at(-1)
      if (!last || nowMs < last.atMs || nowMs - last.atMs > TOKEN_SPEED_IDLE_MS) return null
      const oldest = entry.samples[0]!.atMs
      const spanMs = Math.min(TOKEN_SPEED_WINDOW_MS, Math.max(MIN_SPAN_MS, nowMs - oldest))
      let tokens = 0
      for (const sample of entry.samples) tokens += sample.tokens
      const rounded = Math.round(tokens / (spanMs / 1_000))
      return rounded >= 1 ? rounded : null
    },
    clear(sessionId) {
      sessions.delete(sessionId)
    },
  }
}

/** The suffix for a working label, or null when the speed must stay hidden. */
export function tokenSpeedSuffix(
  meter: TokenSpeedMeter,
  sessionId: string,
  nowMs: number,
  elapsedSeconds: number,
): string | null {
  if (elapsedSeconds <= TOKEN_SPEED_MIN_ELAPSED_SECONDS) return null
  const rate = meter.rate(sessionId, nowMs)
  return rate === null ? null : ` · ${rate} tokens/s`
}
