<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { NButton, NEmpty, NSpin } from 'naive-ui'
import { tr } from '@/i18n'
import { useLyricsStore } from '@/stores/lyrics'
import { usePlayerStore } from '@/stores/player'
import { LYRICS_FONT_STACKS, useUiStore } from '@/stores/ui'

defineProps<{ immersive?: boolean }>()

const lyrics = useLyricsStore()
const player = usePlayerStore()
const ui = useUiStore()
const scroller = ref<HTMLElement | null>(null)
const following = ref(true)

type Layer = 'furigana' | 'romanization' | 'translation'
const layers = computed(() => {
  const available: [Layer, string, boolean, boolean][] = [
    ['furigana', tr('Furigana'), lyrics.hasFurigana, ui.showFurigana],
    ['romanization', tr('Romanization'), lyrics.hasRomanization, ui.showRomanization],
    ['translation', tr('Translation'), lyrics.hasTranslation, ui.showTranslation],
  ]
  return available.filter(([, , present]) => present).map(([key, label, , on]) => ({ key, label, on }))
})

function wordActive(lineIndex: number, wordIndex: number | undefined) {
  return lineIndex === lyrics.currentLineIndex && wordIndex !== undefined && wordIndex <= lyrics.currentWordIndex
}

const SCROLL_EPSILON_PX = 2
let frame = 0
let pendingInstant = false

// Coalesce triggers within a frame so a burst of line changes yields one scroll
// instead of repeatedly restarting an in-flight smooth scroll.
function follow(instant = false) {
  pendingInstant ||= instant
  if (frame) return
  frame = requestAnimationFrame(() => {
    frame = 0
    const forceInstant = pendingInstant
    pendingInstant = false
    scrollToCurrent(forceInstant)
  })
}

function scrollToCurrent(instant: boolean) {
  const container = scroller.value
  const line = container?.querySelector<HTMLElement>(`[data-idx="${lyrics.currentLineIndex}"]`)
  if (!container || !line || !following.value) return
  const top = Math.round(line.offsetTop - container.clientHeight / 2 + line.offsetHeight / 2)
  if (!instant && Math.abs(top - container.scrollTop) < SCROLL_EPSILON_PX) return
  // Scroll only this container; scrollIntoView can move the entire application.
  container.scrollTo({
    top,
    behavior: instant || window.matchMedia('(prefers-reduced-motion: reduce)').matches ? 'instant' : 'smooth',
  })
}

function returnToCurrent() {
  following.value = true
  follow()
}

function manualScroll() { following.value = false }
function handleKey(event: KeyboardEvent) {
  if (['ArrowUp', 'ArrowDown', 'PageUp', 'PageDown', 'Home', 'End', ' '].includes(event.key)) manualScroll()
}

watch(() => lyrics.currentLineIndex, () => follow())
watch(() => lyrics.parsedLines, () => follow(true), { immediate: true })
watch(() => [ui.showFurigana, ui.showRomanization, ui.showTranslation], () => follow(true))
watch(() => player.currentTrackId, () => {
  following.value = true
  if (scroller.value) scroller.value.scrollTop = 0
})
watch(() => [ui.lyricsFontSize, ui.lyricsFontFamily], () => follow(true))
onBeforeUnmount(() => cancelAnimationFrame(frame))
</script>

<template>
  <div :class="[$style.content, immersive && $style.immersive]" :style="{ '--lyrics-font-size': `${ui.lyricsFontSize}px`, '--lyrics-font-family': LYRICS_FONT_STACKS[ui.lyricsFontFamily] }">
    <div v-if="layers.length" :class="$style.layers" role="group" :aria-label="tr('Lyrics display')">
      <NButton v-for="layer in layers" :key="layer.key" size="tiny" round :secondary="layer.on" :quaternary="!layer.on"
        :type="layer.on ? 'primary' : 'default'" :aria-pressed="layer.on" @click="ui.setLyricsLayer(layer.key, !layer.on)">{{ layer.label }}</NButton>
    </div>
    <div ref="scroller" :class="$style.scroller" tabindex="0" :aria-label="tr('Lyrics')"
      :aria-busy="lyrics.isLoading" @wheel.passive="manualScroll" @touchstart.passive="manualScroll"
      @pointerdown="manualScroll" @keydown="handleKey">
      <div v-if="lyrics.isLoading" :class="$style.state" role="status"><NSpin size="small" /><span>{{ tr('Loading lyrics') }}</span></div>
      <NEmpty v-else-if="lyrics.loadError" :description="tr('Failed to load lyrics')" :class="$style.state" />
      <NEmpty v-else-if="!player.currentTrack" :description="tr('Nothing playing')" :class="$style.state" />
      <NEmpty v-else-if="!lyrics.hasLyrics" :description="tr('No lyrics')" :class="$style.state" />
      <div v-else-if="lyrics.currentLyrics?.format === 'plain' || !lyrics.parsedLines.length" :class="$style.plain">{{ lyrics.currentLyrics?.content }}</div>
      <div v-else :class="$style.lines">
        <div v-for="(line, idx) in lyrics.parsedLines" :key="idx" :data-idx="idx"
          :aria-current="idx === lyrics.currentLineIndex ? 'true' : undefined"
          :class="[$style.line, idx === lyrics.currentLineIndex && $style.active]">
          <div :class="[$style.main, ui.showFurigana && line.segments?.some((segment) => segment.reading) && $style.withReadings]">
            <template v-if="ui.showFurigana && line.segments">
              <template v-for="(segment, si) in line.segments" :key="si">
                <ruby v-if="segment.reading" :class="wordActive(idx, segment.wordIndex) && $style.wordActive">{{ segment.text }}<rt>{{ segment.reading }}</rt></ruby>
                <span v-else :class="wordActive(idx, segment.wordIndex) && $style.wordActive">{{ segment.text }}</span>
              </template>
            </template>
            <template v-else-if="line.words?.length">
              <span v-for="(word, wi) in line.words" :key="wi"
                :class="idx === lyrics.currentLineIndex && wi <= lyrics.currentWordIndex && $style.wordActive">{{ word.text }}</span>
            </template>
            <template v-else>{{ line.text || '\u00a0' }}</template>
          </div>
          <div v-if="ui.showRomanization && line.romanization" :class="$style.companion">{{ line.romanization }}</div>
          <div v-if="ui.showTranslation && line.translation" :class="$style.companion">{{ line.translation }}</div>
        </div>
      </div>
    </div>
    <NButton v-if="!following && lyrics.currentLineIndex >= 0" :class="$style.follow" size="small" round @click="returnToCurrent">{{ tr('Back to current lyric') }}</NButton>
  </div>
</template>

<style module>
.content { position: relative; flex: 1; min-height: 0; display: flex; flex-direction: column; overflow: hidden; }
.scroller { position: relative; flex: 1; min-height: 0; overflow-y: auto; overscroll-behavior: contain; padding: 32px 20px; scrollbar-width: thin; }
.state { padding: 40px 0; display: flex; flex-direction: column; align-items: center; gap: 14px; color: var(--app-text-muted); }
.plain { white-space: pre-wrap; font-family: var(--lyrics-font-family); font-size: var(--lyrics-font-size); line-height: 1.8; color: var(--app-text-muted); }
.lines { display: flex; flex-direction: column; gap: 14px; padding-block: 12px 40px; }
/* Keep font-weight identical across states: changing it alters text width and re-wraps lines, shifting the layout. */
.line { font-family: var(--lyrics-font-family); font-size: var(--lyrics-font-size); font-weight: 500; line-height: 1.6; text-align: center; padding: 8px; border-radius: 8px; color: var(--app-text-muted); transition: color 0.2s, background 0.2s; }
.active { color: var(--app-primary); background: var(--app-active-bg); box-shadow: inset 2px 0 var(--app-primary); }
.wordActive { color: var(--app-primary); }
.main.withReadings { line-height: 2.1; }
.main rt { font-size: 0.5em; line-height: 1; font-weight: 400; }
.companion { margin-top: 2px; font-size: 0.78em; line-height: 1.5; font-weight: 400; opacity: 0.8; }
.layers { display: flex; justify-content: center; flex-wrap: wrap; gap: 6px; padding: 8px 12px 0; flex-shrink: 0; }
.follow { position: absolute; bottom: 12px; left: 50%; transform: translateX(-50%); box-shadow: 0 4px 16px var(--app-shadow); }

.immersive .scroller {
  padding: 48px 24px;
  scrollbar-gutter: stable both-edges;
  scrollbar-color: transparent transparent;
  mask-image: linear-gradient(to bottom, transparent, #000 32px, #000 calc(100% - 32px), transparent);
}
.immersive .scroller:hover,
.immersive .scroller:focus-visible { scrollbar-color: var(--app-scrollbar-thumb) transparent; }
.immersive .scroller::-webkit-scrollbar { width: 6px; }
.immersive .scroller::-webkit-scrollbar-track { background: transparent; }
.immersive .scroller::-webkit-scrollbar-thumb { border-radius: 999px; background: transparent; }
.immersive .scroller:hover::-webkit-scrollbar-thumb,
.immersive .scroller:focus-visible::-webkit-scrollbar-thumb { background: var(--app-scrollbar-thumb); }
.immersive .scroller::-webkit-scrollbar-thumb:hover { background: var(--app-scrollbar-thumb-hover); }
.immersive .scroller:focus-visible { outline-offset: -3px; border-radius: 12px; }
.immersive .lines { gap: 6px; }
.immersive .line {
  font-size: calc(var(--lyrics-font-size) + 3px);
  line-height: 1.6;
  padding-block: 5px;
}
.immersive .active { color: var(--app-text); background: transparent; box-shadow: none; }
.immersive .plain { font-size: calc(var(--lyrics-font-size) + 3px); line-height: 1.6; }
.immersive .follow { background: var(--app-surface); border-color: var(--app-border); box-shadow: 0 4px 16px var(--app-shadow); }
@media (hover: none) {
  .immersive .scroller { scrollbar-color: var(--app-scrollbar-thumb) transparent; }
  .immersive .scroller::-webkit-scrollbar-thumb { background: var(--app-scrollbar-thumb); }
}
@media (max-width: 700px) {
  .immersive .scroller { padding: 32px 12px; }
  .immersive .lines { gap: 4px; }
  .immersive .line, .immersive .plain { font-size: calc(var(--lyrics-font-size) + 1px); }
}
</style>
