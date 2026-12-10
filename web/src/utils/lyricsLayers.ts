import type { LyricsSegment, ParsedLyricsLine } from '@/types'

export interface KanaGroup {
  /** Number of consecutive kanji the reading covers. */
  count: number
  reading: string
}

const KANJI = /[\u3400-\u4dbf\u4e00-\u9fff\u3005\u3006]/
const TIMING = /\(\d+,\d+\)/g
// Placeholder QQ Music uses for lines a translation leaves empty.
const EMPTY_PLACEHOLDER = '//'
// Largest gap between a companion line and its original line to still count as the same line.
const ALIGN_TOLERANCE_SECONDS = 0.3

/**
 * Parse the `[kana:...]` header QQ Music embeds in Japanese lyrics.
 * It is a sequence of `<count><reading>` groups, one per kanji group in order of appearance,
 * e.g. `1よる1か2あす`; kana may carry optional `(offset,duration)` timing.
 */
export function parseKanaHeader(content: string): KanaGroup[] {
  const header = /^\[kana:([^\]\r\n]*)\]/m.exec(content)
  if (!header) return []
  const groups: KanaGroup[] = []
  for (const [, count, reading] of header[1]!.matchAll(/(\d+)((?:[^\d()\s]\(\d+,\d+\)|[^\d()\s])+)/g)) {
    groups.push({ count: parseInt(count!), reading: reading!.replace(TIMING, '') })
  }
  return groups
}

interface Cell {
  char: string
  wordIndex?: number
}

function lineCells(line: ParsedLyricsLine): Cell[] {
  if (!line.words?.length) return Array.from(line.text, (char) => ({ char }))
  return line.words.flatMap((word, wordIndex) => Array.from(word.text, (char) => ({ char, wordIndex })))
}

/**
 * Attach furigana to the lines by consuming `groups` in order of kanji appearance.
 * Returns null unless the groups line up exactly with the kanji in the text, so a
 * malformed or mismatched header never produces wrong readings.
 */
export function applyRuby(lines: ParsedLyricsLine[], groups: KanaGroup[]): ParsedLyricsLine[] | null {
  if (groups.length === 0) return null
  let next = 0
  const annotated: ParsedLyricsLine[] = []

  for (const line of lines) {
    const cells = lineCells(line)
    const segments: LyricsSegment[] = []
    for (let i = 0; i < cells.length; ) {
      if (!KANJI.test(cells[i]!.char)) {
        const last = segments[segments.length - 1]
        if (last && !last.reading && last.wordIndex === cells[i]!.wordIndex) last.text += cells[i]!.char
        else segments.push({ text: cells[i]!.char, wordIndex: cells[i]!.wordIndex })
        i++
        continue
      }
      const group = groups[next++]
      const base = group && cells.slice(i, i + group.count)
      if (!group || base!.length !== group.count || !base!.every((cell) => KANJI.test(cell.char))) return null
      segments.push({ text: base!.map((cell) => cell.char).join(''), wordIndex: base![0]!.wordIndex, reading: group.reading })
      i += group.count
    }
    annotated.push({ ...line, segments })
  }

  return next === groups.length ? annotated : null
}

function companionText(line: ParsedLyricsLine): string {
  const text = line.text.trim()
  return text === EMPTY_PLACEHOLDER ? '' : text
}

/** Index of the line in `sorted` whose time is closest to `time`, or -1 when `sorted` is empty. */
function nearestIndex(sorted: ParsedLyricsLine[], time: number): number {
  let lo = 0
  let hi = sorted.length - 1
  while (lo < hi) {
    const mid = (lo + hi) >>> 1
    if (sorted[mid]!.time < time) lo = mid + 1
    else hi = mid
  }
  if (sorted.length === 0) return -1
  const before = lo > 0 ? lo - 1 : lo
  return Math.abs(sorted[before]!.time - time) <= Math.abs(sorted[lo]!.time - time) ? before : lo
}

/**
 * Match companion lines (translation or romanization) to original lines by timestamp.
 * Returns the companion text per original line index; unmatched lines are omitted.
 */
export function alignCompanion(original: ParsedLyricsLine[], companion: ParsedLyricsLine[]): Map<number, string> {
  const aligned = new Map<number, { text: string; distance: number }>()
  for (const line of companion) {
    const text = companionText(line)
    if (!text || line.time < 0) continue
    const index = nearestIndex(original, line.time)
    if (index < 0 || original[index]!.time < 0) continue
    const distance = Math.abs(original[index]!.time - line.time)
    const current = aligned.get(index)
    if (distance <= ALIGN_TOLERANCE_SECONDS && (!current || distance < current.distance)) {
      aligned.set(index, { text, distance })
    }
  }
  return new Map([...aligned].map(([index, { text }]) => [index, text]))
}
