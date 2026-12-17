import { describe, expect, test } from 'bun:test'
import { appendQuote, quoteText } from './composer-quote'

describe('composer quote', () => {
  test('prefixes every line', () => {
    expect(quoteText('first\n\nthird')).toBe('> first\n>\n> third')
  })

  test('first quote ends after two returns', () => {
    expect(appendQuote('', 'hello')).toBe('> hello\n\n')
  })

  test('later quotes are separated by one blank line', () => {
    const first = appendQuote('', 'hello')
    const withReply = `${first}my reply`
    expect(appendQuote(withReply, 'world')).toBe('> hello\n\nmy reply\n\n> world\n\n')
  })

  test('trailing blank lines do not accumulate', () => {
    expect(appendQuote('> hello\n\n   \n', 'again')).toBe('> hello\n\n> again\n\n')
  })
})
