<script setup>
import { ref, onMounted, onUnmounted } from 'vue'
import { Activity, RefreshCw, FastForward, Play, Pause, ArrowUpRight } from 'lucide-vue-next'
import { adminApi } from '../api/admin'
import { useToast } from '../composables/useToast'

const emit = defineEmits(['open-detail'])
const toast = useToast()
const loading = ref(false)
const activeSessions = ref([])
const SESSION_POLL_MS = 3000
let pollTimer = null
let polling = false
let inflight = null

function formatDuration(sec) {
  const total = Math.max(0, Math.floor(sec || 0))
  const h = Math.floor(total / 3600)
  const m = Math.floor((total % 3600) / 60)
  const s = total % 60
  const pad = (n) => String(n).padStart(2, '0')
  return h > 0 ? `${h}:${pad(m)}:${pad(s)}` : `${m}:${pad(s)}`
}

function progressPercent(s) {
  if (!s.duration_sec || s.duration_sec <= 0) return 0
  return Math.min(100, Math.round((s.position_sec / s.duration_sec) * 100))
}

async function loadSessions(silent = false) {
  if (inflight) return inflight
  if (!silent && activeSessions.value.length === 0) {
    loading.value = true
  }
  inflight = (async () => {
    try {
      const data = await adminApi.listActiveSessions()
      activeSessions.value = data.active_sessions || []
    } catch (err) {
      if (!silent) {
        toast.error('加载实时会话失败：' + err.message)
      }
    } finally {
      loading.value = false
      inflight = null
    }
  })()
  return inflight
}

function scheduleNextPoll() {
  if (pollTimer) clearTimeout(pollTimer)
  pollTimer = null
  if (!polling || document.hidden) return
  pollTimer = setTimeout(async () => {
    pollTimer = null
    if (!polling || document.hidden) return
    await loadSessions(true)
    scheduleNextPoll()
  }, SESSION_POLL_MS)
}

function handleVisibilityChange() {
  if (document.hidden) {
    if (pollTimer) {
      clearTimeout(pollTimer)
      pollTimer = null
    }
    return
  }
  if (polling) loadSessions(true).then(scheduleNextPoll)
}

onMounted(() => {
  document.addEventListener('visibilitychange', handleVisibilityChange)
  loadSessions(false)
  polling = true
  scheduleNextPoll()
})

onUnmounted(() => {
  polling = false
  document.removeEventListener('visibilitychange', handleVisibilityChange)
  if (pollTimer) {
    clearTimeout(pollTimer)
    pollTimer = null
  }
  inflight = null
})
</script>

<template>
  <section class="space-y-5">
    <div class="rx-card p-5 space-y-4">
      <div class="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h2 class="text-sm sm:text-base font-bold rx-ink flex items-center gap-2">
            <Activity class="w-4 h-4 rx-primary-text" aria-hidden="true" />
            <span>实时播放会话</span>
          </h2>
          <p class="text-xs rx-ink-3 mt-1">
            展示当前正在播放或暂停中的客户端会话。分段播至 85% 自动预热下一段直链，达 90% 自动标记为已看。
          </p>
        </div>
        <button
          type="button"
          @click="loadSessions(false)"
          :disabled="loading"
          class="rx-btn px-3.5 py-2 text-xs"
        >
          <RefreshCw class="w-3.5 h-3.5" :class="{ 'animate-spin': loading }" aria-hidden="true" />
          <span>刷新状态</span>
        </button>
      </div>

      <div
        v-if="activeSessions.length === 0"
        class="rx-well rounded-xl p-10 text-center space-y-1.5"
      >
        <p class="text-xs font-medium rx-ink-2">当前没有正在播放的会话</p>
        <p class="text-[11px] rx-ink-3">
          在 Web 详情页或 VidHub、Infuse、SenPlayer 等客户端开始播放时，将在此实时显示进度与直链预热状态。
        </p>
      </div>

      <div v-else class="grid grid-cols-1 md:grid-cols-2 gap-4 text-sm">
        <div
          v-for="s in activeSessions"
          :key="s.session_id"
          class="rx-well rounded-xl p-4 space-y-2.5 tabular-nums border-[var(--rx-signal-border)]"
        >
          <div class="flex items-center justify-between gap-2">
            <div class="flex items-center gap-2 min-w-0">
              <span
                class="rx-pulse-dot"
                :style="s.is_paused ? 'background: var(--rx-warn); box-shadow: 0 0 0 3px var(--rx-warn-soft)' : ''"
                aria-hidden="true"
              ></span>
              <button
                v-if="s.work_id"
                type="button"
                @click="emit('open-detail', s.work_id)"
                class="font-bold rx-ink hover:text-[var(--rx-primary)] text-sm truncate inline-flex items-center gap-1 cursor-pointer transition-colors"
              >
                <span class="truncate">{{ s.playing_title }}</span>
                <ArrowUpRight class="w-3.5 h-3.5 shrink-0 opacity-70" aria-hidden="true" />
              </button>
              <span v-else class="font-bold rx-ink text-sm truncate">{{ s.playing_title }}</span>
            </div>

            <span
              v-if="s.next_part_prewarmed"
              class="rx-badge rx-badge-primary text-[10px] shrink-0"
            >
              <FastForward class="w-3 h-3" aria-hidden="true" />
              <span>下一段已预热</span>
            </span>
            <span
              v-else-if="s.is_paused"
              class="rx-badge rx-badge-warn text-[10px] shrink-0"
            >
              <Pause class="w-3 h-3" aria-hidden="true" />
              <span>已暂停</span>
            </span>
            <span
              v-else
              class="rx-badge rx-badge-live text-[10px] shrink-0"
            >
              <Play class="w-3 h-3 fill-current" aria-hidden="true" />
              <span>直链播放中</span>
            </span>
          </div>

          <div class="text-xs rx-ink-2 flex items-center justify-between font-mono">
            <span>
              {{ formatDuration(s.position_sec) }}
              <template v-if="s.duration_sec > 0"> / {{ formatDuration(s.duration_sec) }}</template>
            </span>
            <span class="rx-ink-3">心跳: {{ s.idle_sec }}s 前</span>
          </div>

          <div v-if="s.duration_sec > 0" class="rx-progress-track w-full h-1.5">
            <div
              class="rx-progress-fill h-full"
              :style="{ width: progressPercent(s) + '%' }"
            ></div>
          </div>

          <div class="text-[11px] rx-ink-3 flex items-center justify-between gap-2 truncate">
            <span class="truncate">
              {{ s.client_name }}<template v-if="s.device_name"> · {{ s.device_name }}</template>
            </span>
            <span class="font-mono rx-ink-2 shrink-0">
              {{ s.username }}<template v-if="s.is_current">（当前浏览器）</template>
            </span>
          </div>
        </div>
      </div>
    </div>
  </section>
</template>
