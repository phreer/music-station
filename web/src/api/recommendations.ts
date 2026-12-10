import { get } from './client'
import type { DailyRecommendations } from '@/types'

export async function fetchDailyRecommendations(signal?: AbortSignal): Promise<DailyRecommendations> {
  return get<DailyRecommendations>('/recommendations/daily', signal)
}
