/** Shared semantics for quoting a selected assistant reply into the composer. */

/** Two line breaks — pressing return twice — between blocks of the draft. */
export const QUOTE_GAP = '\n\n'

/** A Markdown block quote of `selected`, prefixed line by line. */
export function quoteText(selected: string): string {
  return selected.replace(/^[\r\n]+|[\r\n]+$/gu, '')
    .split(/\r?\n/u)
    .map((line) => (line ? `> ${line}` : '>'))
    .join('\n')
}

/**
 * Append a quoted selection to a composer draft: one blank line before it
 * when the draft already has content, and two line breaks after it so the caret
 * lands on a fresh line. Trailing whitespace is normalized first, so repeated
 * quotes never pile up blank lines.
 */
export function appendQuote(existing: string, selected: string): string {
  const quote = quoteText(selected)
  const base = existing.replace(/[ \t\r\n]+$/u, '')
  if (!quote) return base
  return `${base}${base ? QUOTE_GAP : ''}${quote}${QUOTE_GAP}`
}

/** Shared growth cap for the auto-growing composer, in CSS pixels. */
export const COMPOSER_DEFAULT_MAX_HEIGHT = 300
export const COMPOSER_MIN_HEIGHT = 96
export const COMPOSER_MAX_HEIGHT = 600

export function clampComposerMaxHeight(value: number): number {
  return Math.min(COMPOSER_MAX_HEIGHT, Math.max(COMPOSER_MIN_HEIGHT, value))
}
