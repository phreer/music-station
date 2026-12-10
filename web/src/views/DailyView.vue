<script setup lang="ts">
import { computed, nextTick, onActivated, onDeactivated, ref } from 'vue'
import { NAlert, NButton, NEmpty, NSpin } from 'naive-ui'
import { ListPlus, Play, RefreshCw } from 'lucide-vue-next'
import { tr } from '@/i18n'
import LibraryPageHeader from '@/components/layout/LibraryPageHeader.vue'
import TrackList from '@/components/tracks/TrackList.vue'
import type { DailyRecommendations } from '@/types'
import { fetchDailyRecommendations } from '@/api/recommendations'
import { usePlayerStore } from '@/stores/player'
import { useQueueStore } from '@/stores/queue'

const player = usePlayerStore()
const queue = useQueueStore()
const daily = ref<DailyRecommendations | null>(null)
const isLoading = ref(false)
const error = ref(false)
let controller: AbortController | null = null

const tracks = computed(() => daily.value?.tracks ?? [])
const trackIds = computed(() => tracks.value.map((track) => track.id))

async function refresh() {
  controller?.abort()
  const request = new AbortController()
  controller = request
  isLoading.value = true
  error.value = false
  try {
    const result = await fetchDailyRecommendations(request.signal)
    if (!request.signal.aborted) daily.value = result
  } catch {
    if (!request.signal.aborted) error.value = true
  } finally {
    if (controller === request) isLoading.value = false
  }
}

function playAll() {
  const ids = trackIds.value
  if (!ids.length) return
  queue.setQueue(ids, 0)
  void player.playTrack(ids[0]!)
}

// The view is kept alive, so refetch on activation to pick up a new day.
onActivated(async () => {
  await nextTick()
  void refresh()
})
onDeactivated(() => controller?.abort())
</script>

<template>
  <div class="library-page">
    <LibraryPageHeader
      :title="tr('Daily Recommendations')"
      :description="daily ? tr('{count} tracks picked for {date}', { count: tracks.length, date: daily.date }) : tr('A fresh selection from your library, every day.')"
    >
      <NButton quaternary circle :aria-label="tr('Refresh recommendations')" :loading="isLoading" @click="refresh">
        <template #icon><RefreshCw :size="16" /></template>
      </NButton>
      <NButton :disabled="!tracks.length" @click="queue.addMultiple(trackIds)">
        <template #icon><ListPlus :size="14" /></template>
        {{ tr('Add to Queue') }}
      </NButton>
      <NButton type="primary" :disabled="!tracks.length" @click="playAll">
        <template #icon><Play :size="14" fill="currentColor" /></template>
        {{ tr('Play All') }}
      </NButton>
    </LibraryPageHeader>

    <NAlert v-if="error" type="error" :class="$style.error">
      {{ tr('Failed to load recommendations') }}
      <NButton size="small" :loading="isLoading" @click="refresh">{{ tr('Retry') }}</NButton>
    </NAlert>

    <NSpin :show="isLoading && !daily">
      <NEmpty v-if="daily && !tracks.length" :description="tr('No tracks')" :class="$style.empty" />
      <TrackList v-else :tracks="tracks" />
    </NSpin>
  </div>
</template>

<style module>
.error { margin-bottom: 16px; }
.error button { margin-left: 12px; }
.empty { padding: 60px 0; }
</style>
