import { describe, expect, test } from 'bun:test'
import {
  createTokenSpeedMeter,
  estimateOutputTokens,
  tokenSpeedSuffix,
  TOKEN_SPEED_IDLE_MS,
  TOKEN_SPEED_MIN_ELAPSED_SECONDS,
  TOKEN_SPEED_WINDOW_MS,
} from './token-speed'

describe('output token speed', () => {
  test('estimates ASCII at four characters per token and CJK at one', () => {
    expect(estimateOutputTokens('hello')).toBeCloseTo(1.25)
    expect(estimateOutputTokens('你好')).toBe(2)
    expect(estimateOutputTokens('')).toBe(0)
  })

  test('reports a rounded live rate from streamed deltas', () => {
    const meter = createTokenSpeedMeter()
    meter.record('s', 't', 1_000, 'a'.repeat(160))
    meter.record('s', 't', 1_050, 'a'.repeat(160))
    expect(meter.rate('s', 2_000)).toBe(80)
  })

  test('hides the speed before two seconds of thinking and when there is no output', () => {
    const meter = createTokenSpeedMeter()
    expect(tokenSpeedSuffix(meter, 's', 0, 3)).toBeNull()
    meter.record('s', 't', 0, 'a'.repeat(160))
    expect(tokenSpeedSuffix(meter, 's', 1_000, TOKEN_SPEED_MIN_ELAPSED_SECONDS)).toBeNull()
    expect(tokenSpeedSuffix(meter, 's', 1_000, 3)).toBe(' · 40 tokens/s')
    expect(tokenSpeedSuffix(meter, 's', 1_001 + TOKEN_SPEED_IDLE_MS, 30)).toBeNull()
    expect(tokenSpeedSuffix(meter, 's', 1_000 + TOKEN_SPEED_WINDOW_MS + 1, 30)).toBeNull()
  })

  test('never shows zero tokens per second', () => {
    const meter = createTokenSpeedMeter()
    meter.record('s', 't', 0, 'a')
    expect(meter.rate('s', 1_000)).toBeNull()
  })

  test('drops old samples and resets when the turn changes', () => {
    const meter = createTokenSpeedMeter()
    meter.record('s', 'old', 0, 'a'.repeat(1_600))
    expect(meter.rate('s', TOKEN_SPEED_WINDOW_MS + 1_000)).toBeNull()
    meter.record('s', 'new', TOKEN_SPEED_WINDOW_MS + 1_000, 'a'.repeat(160))
    expect(meter.rate('s', TOKEN_SPEED_WINDOW_MS + 2_000)).toBe(40)
    meter.clear('s')
    expect(meter.rate('s', TOKEN_SPEED_WINDOW_MS + 2_000)).toBeNull()
  })
})
