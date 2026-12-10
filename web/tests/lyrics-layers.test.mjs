import assert from 'node:assert/strict'
import { test } from 'node:test'
import { createServer } from 'vite'
import { createPinia, setActivePinia } from 'pinia'

const server = await createServer({
  optimizeDeps: { noDiscovery: true, include: [] },
  server: { middlewareMode: true, watch: null, ws: false },
})
const values = new Map()
globalThis.window = { location: { origin: 'http://localhost' }, matchMedia: () => ({ matches: false }) }
globalThis.localStorage = { getItem: key => values.get(key) ?? null, setItem: (key, value) => values.set(key, value) }
const originalFetch = globalThis.fetch

const ORIGINAL = [
  '[ti:Song]',
  '[kana:1よ(1000,250)る(1250,250)1か2あす]',
  '[1000,2000]夜(1000,500)に(1500,500)駆(2000,500)け(2500,500)る(3000,500)',
  '[4000,1000]明(4000,500)日(4500,500)',
].join('\r\n')
const ROMANIZATION = '[0,500](100,50)\n[1000,2000]yo (1000,500)ni (1500,500)ka (2000,500)ke (2500,500)ru (3000,500)\n[4000,1000]a (4000,500)su (4500,500)'
const TRANSLATION = '[00:00.00]//\n[00:01.01]night\n[00:04.00]tomorrow'

try {
  const layers = await server.ssrLoadModule('/src/utils/lyricsLayers.ts')
  const { useLrcParser } = await server.ssrLoadModule('/src/composables/useLrcParser.ts')
  const { useLyricsStore } = await server.ssrLoadModule('/src/stores/lyrics.ts')
  const { useUiStore } = await server.ssrLoadModule('/src/stores/ui.ts')
  const { parseWordLevel, parseLrc } = useLrcParser()

  await test('parses kana header groups and strips per-kana timing', () => {
    assert.deepEqual(layers.parseKanaHeader(ORIGINAL), [
      { count: 1, reading: 'よる' },
      { count: 1, reading: 'か' },
      { count: 2, reading: 'あす' },
    ])
    assert.deepEqual(layers.parseKanaHeader('[ti:x]\n[00:01.00]no header'), [])
  })

  await test('attaches readings per kanji group and keeps word indexes for highlighting', () => {
    const lines = layers.applyRuby(parseWordLevel(ORIGINAL), layers.parseKanaHeader(ORIGINAL))
    assert.deepEqual(lines[0].segments, [
      { text: '夜', wordIndex: 0, reading: 'よる' },
      { text: 'に', wordIndex: 1 },
      { text: '駆', wordIndex: 2, reading: 'か' },
      { text: 'け', wordIndex: 3 },
      { text: 'る', wordIndex: 4 },
    ])
    assert.deepEqual(lines[1].segments, [{ text: '明日', wordIndex: 0, reading: 'あす' }])
  })

  await test('splits readings out of multi-character words and works for lines without word timing', () => {
    const lines = layers.applyRuby(parseLrc('[00:01.00]夜に走る'), [{ count: 1, reading: 'よる' }, { count: 1, reading: 'はし' }])
    assert.deepEqual(lines[0].segments, [
      { text: '夜', wordIndex: undefined, reading: 'よる' },
      { text: 'に', wordIndex: undefined },
      { text: '走', wordIndex: undefined, reading: 'はし' },
      { text: 'る', wordIndex: undefined },
    ])
  })

  await test('refuses readings that do not line up with the kanji', () => {
    const lines = parseWordLevel(ORIGINAL)
    assert.equal(layers.applyRuby(lines, [{ count: 1, reading: 'よる' }]), null)
    assert.equal(layers.applyRuby(lines, [...layers.parseKanaHeader(ORIGINAL), { count: 1, reading: 'x' }]), null)
    assert.equal(layers.applyRuby(lines, [{ count: 2, reading: 'よる' }, { count: 1, reading: 'か' }, { count: 2, reading: 'あす' }]), null)
    assert.equal(layers.applyRuby(lines, []), null)
  })

  await test('aligns companion lines by timestamp and skips placeholders and timing-only lines', () => {
    const original = parseWordLevel(ORIGINAL)
    const translation = layers.alignCompanion(original, parseLrc(TRANSLATION))
    assert.deepEqual([...translation], [[0, 'night'], [1, 'tomorrow']])
    const romanization = layers.alignCompanion(original, parseWordLevel(ROMANIZATION))
    assert.deepEqual([...romanization], [[0, 'yo ni ka ke ru'], [1, 'a su']])
    assert.equal(layers.alignCompanion(original, parseLrc('[00:30.00]far away')).size, 0)
  })

  await test('store exposes furigana, translation and romanization after loading lyrics', async () => {
    setActivePinia(createPinia())
    const lyrics = useLyricsStore()
    globalThis.fetch = async () => new Response(JSON.stringify({
      track_id: 't', content: ORIGINAL, format: 'lrc_word',
      variants: [
        { kind: 'translation', format: 'lrc', content: TRANSLATION },
        { kind: 'romanization', format: 'lrc_word', content: ROMANIZATION },
      ],
    }), { status: 200, headers: { 'Content-Type': 'application/json' } })
    await lyrics.loadForTrack('t')
    assert.equal(lyrics.hasFurigana, true)
    assert.equal(lyrics.hasTranslation, true)
    assert.equal(lyrics.hasRomanization, true)
    assert.equal(lyrics.parsedLines[0].translation, 'night')
    assert.equal(lyrics.parsedLines[1].romanization, 'a su')
    // Word-level highlighting still works on annotated lines
    lyrics.updateCurrentTime(2.1)
    assert.equal(lyrics.currentLineIndex, 0)
    assert.equal(lyrics.currentWordIndex, 2)
  })

  await test('store ignores mismatched kana and plain companions without losing the lyrics', async () => {
    setActivePinia(createPinia())
    const lyrics = useLyricsStore()
    globalThis.fetch = async () => new Response(JSON.stringify({
      track_id: 't', content: ORIGINAL.replace('1よ(1000,250)る(1250,250)', ''), format: 'lrc_word',
      variants: [{ kind: 'translation', format: 'plain', content: 'night' }],
    }), { status: 200, headers: { 'Content-Type': 'application/json' } })
    await lyrics.loadForTrack('t')
    assert.equal(lyrics.parsedLines.length, 2)
    assert.equal(lyrics.hasFurigana, false)
    assert.equal(lyrics.hasTranslation, false)
  })

  await test('display layers default sensibly and persist', () => {
    values.clear()
    setActivePinia(createPinia())
    const ui = useUiStore()
    assert.deepEqual([ui.showFurigana, ui.showTranslation, ui.showRomanization], [true, true, false])
    ui.setLyricsLayer('romanization', true)
    ui.setLyricsLayer('furigana', false)
    assert.equal(values.get('lyrics-show-romanization'), 'true')
    setActivePinia(createPinia())
    const reloaded = useUiStore()
    assert.deepEqual([reloaded.showFurigana, reloaded.showTranslation, reloaded.showRomanization], [false, true, true])
  })
} finally {
  globalThis.fetch = originalFetch
  await server.close()
  delete globalThis.window
  delete globalThis.localStorage
}
