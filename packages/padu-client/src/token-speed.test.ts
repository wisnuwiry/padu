import { describe, expect, test } from 'bun:test'
import {
  createTokenSpeedMeter,
  estimateOutputTokens,
  tokenSpeedSuffix,
  TOKEN_SPEED_MIN_ELAPSED_MS,
} from './token-speed'

describe('output token speed', () => {
  test('estimates CJK at one token and other characters at a quarter', () => {
    expect(estimateOutputTokens('hello')).toBeCloseTo(1.25)
    expect(estimateOutputTokens('你好')).toBe(2)
    expect(estimateOutputTokens('😀')).toBeCloseTo(0.25)
    expect(estimateOutputTokens('')).toBe(0)
  })

  test('reports the cumulative average from the first streamed token', () => {
    const meter = createTokenSpeedMeter()
    meter.record('s', 't', 10_000, 'a'.repeat(80))
    expect(meter.rate('s', 10_000 + TOKEN_SPEED_MIN_ELAPSED_MS)).toBeNull()
    expect(meter.rate('s', 11_000)).toBeCloseTo(20)
    meter.record('s', 't', 12_000, 'a'.repeat(320))
    expect(meter.rate('s', 12_000)).toBeCloseTo(50)
  })

  test('keeps decaying through pauses instead of hiding', () => {
    const meter = createTokenSpeedMeter()
    meter.record('s', 't', 0, 'a'.repeat(160))
    expect(tokenSpeedSuffix(meter, 's', 1_000)).toBe(' · 40.0 tokens/s')
    expect(tokenSpeedSuffix(meter, 's', 3_000)).toBe(' · 13.3 tokens/s')
    expect(tokenSpeedSuffix(meter, 's', 4_000)).toBe(' · 10.0 tokens/s')
  })

  test('hides before half a second and without output', () => {
    const meter = createTokenSpeedMeter()
    expect(tokenSpeedSuffix(meter, 's', 1_000)).toBeNull()
    meter.record('s', 't', 1_000, 'a'.repeat(160))
    expect(tokenSpeedSuffix(meter, 's', 1_500)).toBeNull()
    expect(tokenSpeedSuffix(meter, 's', 2_000)).toBe(' · 40.0 tokens/s')
  })

  test('resets when the turn changes and clears on demand', () => {
    const meter = createTokenSpeedMeter()
    meter.record('s', 'old', 0, 'a'.repeat(160))
    expect(meter.rate('s', 2_000)).toBeCloseTo(20)
    meter.record('s', 'new', 2_000, 'a'.repeat(80))
    expect(meter.rate('s', 3_000)).toBeCloseTo(20)
    meter.record('s', 'new', 3_000, 'a'.repeat(80))
    expect(meter.rate('s', 3_000)).toBeCloseTo(40)
    meter.clear('s')
    expect(meter.rate('s', 4_000)).toBeNull()
  })
})
