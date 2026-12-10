import { defineStore } from 'pinia'
import { ref, computed } from 'vue'
import type { LyricFormat, Lyrics, ParsedLyricsLine } from '@/types'
import { fetchLyrics } from '@/api/lyrics'
import { ApiError } from '@/api/client'
import { useLrcParser } from '@/composables/useLrcParser'
import { alignCompanion, applyRuby, parseKanaHeader } from '@/utils/lyricsLayers'

const BACKWARD_JITTER_SECONDS = 0.3

export const useLyricsStore = defineStore('lyrics', () => {
  const currentLyrics = ref<Lyrics | null>(null)
  const isLoading = ref(false)
  const loadError = ref(false)
  const parsedLines = ref<ParsedLyricsLine[]>([])
  const currentLineIndex = ref(-1)
  // Index of the last active word within the current line (for word-level highlighting)
  const currentWordIndex = ref(-1)
  const sidebarVisible = ref(true)
  const hasLyrics = ref(false)
  let loadController: AbortController | null = null
  let requestId = 0
  let lastTime = 0
  const { parseLrc, parseWordLevel } = useLrcParser()

  const hasParsedLines = computed(() => parsedLines.value.length > 0)
  const hasTranslation = computed(() => parsedLines.value.some((line) => line.translation))
  const hasRomanization = computed(() => parsedLines.value.some((line) => line.romanization))
  const hasFurigana = computed(() => parsedLines.value.some((line) => line.segments?.some((segment) => segment.reading)))

  async function loadForTrack(trackId: string) {
    reset()
    const id = requestId
    const controller = new AbortController()
    loadController = controller
    isLoading.value = true
    try {
      const lyrics = await fetchLyrics(trackId, controller.signal)
      if (id !== requestId) return
      currentLyrics.value = lyrics
      hasLyrics.value = true
      parseContent(lyrics)
    } catch (e) {
      if (id !== requestId || controller.signal.aborted) return
      loadError.value = !(e instanceof ApiError && e.status === 404)
    } finally {
      if (id === requestId) {
        isLoading.value = false
        loadController = null
      }
    }
  }

  function parseByFormat(content: string, format: LyricFormat): ParsedLyricsLine[] {
    if (format === 'lrc') return parseLrc(content)
    if (format === 'lrc_word') return parseWordLevel(content)
    // Plain text: one "line" per text line, no timestamps
    return content.split('\n').map((text) => ({ time: -1, text }))
  }

  function parseContent(lyrics: Lyrics) {
    let lines = parseByFormat(lyrics.content, lyrics.format)
    if (lyrics.format === 'plain') {
      parsedLines.value = lines
      return
    }

    lines = applyRuby(lines, parseKanaHeader(lyrics.content)) ?? lines
    for (const variant of lyrics.variants ?? []) {
      if (variant.format === 'plain') continue
      const aligned = alignCompanion(lines, parseByFormat(variant.content, variant.format))
      for (const [index, text] of aligned) lines[index]![variant.kind] = text
    }
    parsedLines.value = lines
  }

  function updateCurrentTime(time: number) {
    const lines = parsedLines.value
    if (lines.length === 0) return

    // Ignore tiny backward jitter (buffering, timeupdate vs seeked ordering) so the
    // active line/word doesn't flip back and forth. Larger drops are real seeks.
    if (time < lastTime && lastTime - time < BACKWARD_JITTER_SECONDS) return
    lastTime = time

    const prevIdx = currentLineIndex.value

    // Incremental forward scan: during normal playback the active line is
    // almost always the current or next line, so start from prevIdx.
    let idx = -1
    if (prevIdx >= 0 && prevIdx < lines.length && lines[prevIdx]!.time <= time) {
      // Scan forward from the previous position
      idx = prevIdx
      for (let i = prevIdx + 1; i < lines.length; i++) {
        if (lines[i]!.time >= 0 && lines[i]!.time <= time) {
          idx = i
        } else {
          break
        }
      }
    } else {
      // Seek / jump: use binary search to find the last line with time <= current
      let lo = 0
      let hi = lines.length - 1
      while (lo <= hi) {
        const mid = (lo + hi) >>> 1
        if (lines[mid]!.time <= time) {
          idx = mid
          lo = mid + 1
        } else {
          hi = mid - 1
        }
      }
      // Skip lines without timestamps (time < 0)
      if (idx >= 0 && lines[idx]!.time < 0) idx = -1
    }

    if (currentLineIndex.value !== idx) {
      currentLineIndex.value = idx
    }
    // Compute active word index for the current line
    let wIdx = -1
    if (idx >= 0) {
      const words = parsedLines.value[idx]?.words
      if (words && words.length > 0) {
        for (let w = 0; w < words.length; w++) {
          if (time >= words[w]!.offset) {
            wIdx = w
          } else {
            break
          }
        }
      }
    }
    if (currentWordIndex.value !== wIdx) {
      currentWordIndex.value = wIdx
    }
  }

  function reset() {
    requestId++
    loadController?.abort()
    loadController = null
    isLoading.value = false
    loadError.value = false
    currentLyrics.value = null
    parsedLines.value = []
    currentLineIndex.value = -1
    currentWordIndex.value = -1
    lastTime = 0
    hasLyrics.value = false
  }

  function toggleSidebar() {
    sidebarVisible.value = !sidebarVisible.value
  }

  return {
    currentLyrics,
    isLoading,
    loadError,
    parsedLines,
    currentLineIndex,
    currentWordIndex,
    sidebarVisible,
    hasLyrics,
    hasParsedLines,
    hasTranslation,
    hasRomanization,
    hasFurigana,
    loadForTrack,
    updateCurrentTime,
    reset,
    toggleSidebar,
  }
})
