<script setup>
import { computed, ref } from 'vue'
import { adminApi } from '../api/admin'
import { playbackTime } from '../utils/playback'
import { Film, FolderGit2, Database, ListTodo, ArrowUpRight, Play } from 'lucide-vue-next'

const props = defineProps({ roots: Array, pending: Number, recentMedia: Array, resumable: Array, total: Number, loading: Boolean })
defineEmits(['navigate', 'open-detail'])
const hoveredId = ref(null)
const stats = computed(() => [
  { name: '在库影视', value: props.total, icon: Film, tab: 'poster', hint: '浏览媒体库海报墙' },
  { name: '待确认文件', value: props.pending, icon: FolderGit2, tab: 'sync', hint: '绑定番号、版本与分段' },
  { name: '同步目录', value: props.roots.length, icon: Database, tab: 'tasks', hint: '查看小雅目录' },
  { name: '正在扫描', value: props.roots.filter(r => r.run?.status === 'running').length, icon: ListTodo, tab: 'tasks', hint: '查看任务进度' }
])
</script>
<template>
  <section class="space-y-5">
    <div class="grid grid-cols-1 sm:grid-cols-2 xl:grid-cols-4 gap-4">
      <button v-for="stat in stats" :key="stat.name" @click="$emit('navigate', stat.tab)"
        class="rx-card rx-card-interactive p-5 flex flex-col justify-between gap-3 text-left cursor-pointer group tabular-nums">
        <div class="flex items-center justify-between gap-2 w-full">
          <span class="text-xs font-semibold rx-ink-3 group-hover:text-[var(--rx-primary)] transition-colors">{{ stat.name }}</span>
          <span class="w-8 h-8 rounded-[10px] bg-[var(--rx-primary-soft)] border border-[var(--rx-primary-border)] rx-primary-text flex items-center justify-center">
            <component :is="stat.icon" class="w-4 h-4" :stroke-width="1.9" />
          </span>
        </div>
        <span class="text-3xl font-extrabold rx-ink tracking-tight leading-none">{{ stat.value.toLocaleString() }}</span>
        <span class="text-xs rx-ink-3">{{ stat.hint }}</span>
      </button>
    </div>
    <div v-if="resumable.length" class="rx-card p-4 sm:p-5 space-y-3">
      <h2 class="text-sm font-bold rx-ink">继续观看</h2>
      <div class="grid grid-cols-1 sm:grid-cols-2 xl:grid-cols-4 gap-3">
        <button v-for="item in resumable" :key="item.Id"
          class="rx-well p-3 text-left cursor-pointer group hover:border-[var(--rx-primary-border)]"
          @click="$emit('open-detail', item.Id, item.UserData.MediaSourceId)">
          <span class="flex items-center gap-3">
            <span class="rx-brand-icon w-9 h-9 rounded-full flex items-center justify-center shrink-0">
              <Play class="w-4 h-4 fill-current" />
            </span>
            <span class="min-w-0">
              <span class="block truncate text-sm font-semibold rx-ink group-hover:text-[var(--rx-primary)]">{{ item.Name }}</span>
              <span class="block truncate text-xs rx-ink-3 mt-1">{{ item.UserData.MediaSourceName }} · {{ playbackTime(item.UserData.PlaybackPositionTicks) }}</span>
            </span>
          </span>
          <span v-if="item.RunTimeTicks" class="rx-progress-track block h-1 mt-3">
            <span class="rx-progress-fill block h-full" :style="{ width: 100 * item.UserData.PlaybackPositionTicks / item.RunTimeTicks + '%' }"></span>
          </span>
        </button>
      </div>
    </div>
    <div class="rx-card p-4 sm:p-5 space-y-3">
      <div class="flex items-center justify-between gap-2">
        <h2 class="text-sm font-bold rx-ink">近期入库</h2>
        <button
          type="button"
          @click="$emit('navigate', 'poster')"
          class="text-xs font-semibold rx-primary-text hover:underline inline-flex items-center gap-1 cursor-pointer"
        >
          <span>查看全部</span>
          <ArrowUpRight class="w-3.5 h-3.5" aria-hidden="true" />
        </button>
      </div>

      <div v-if="loading && !recentMedia.length" class="grid grid-cols-2 sm:grid-cols-4 lg:grid-cols-8 gap-3">
        <div v-for="n in 8" :key="n" class="space-y-1.5">
          <div class="rx-skeleton aspect-[2/3] w-full rounded-lg"></div>
          <div class="rx-skeleton h-3 w-3/4"></div>
        </div>
      </div>

      <div
        v-else-if="recentMedia.length"
        class="grid grid-cols-2 sm:grid-cols-4 lg:grid-cols-8 gap-3"
      >
        <button
          v-for="item in recentMedia"
          :key="item.Id"
          type="button"
          @click="$emit('open-detail', item.Id)"
          @mouseenter="hoveredId = item.Id"
          @mouseleave="hoveredId = null"
          class="group text-left cursor-pointer min-w-0 focus:outline-none"
        >
          <div class="relative aspect-[2/3] w-full rounded-lg overflow-hidden bg-[var(--rx-surface-well)] border border-[var(--rx-border)] group-hover:border-[var(--rx-primary-border)] transition-colors flex items-center justify-center">
            <img
              v-if="item.HasPoster"
              :src="adminApi.imageUrl(item.Id, 'Primary', item.PosterRevision)"
              :alt="item.Name"
              loading="lazy"
              class="w-full h-full object-cover"
            />
            <div v-else class="flex flex-col items-center justify-center gap-1 rx-ink-3 px-2 text-center">
              <Film class="w-5 h-5 opacity-50" aria-hidden="true" />
              <span class="text-[10px] truncate max-w-full">{{ item.ContentType === 'unidentified' ? item.Name : item.Number }}</span>
            </div>
            <img
              v-if="hoveredId === item.Id && item.HasPreview"
              :src="adminApi.imageUrl(item.Id, 'Preview', item.PreviewRevision, 'gif')"
              :alt="item.Name + ' 预览'"
              class="w-full h-full object-cover absolute inset-0 z-10 bg-slate-950"
            />
          </div>
          <div class="mt-1.5 px-0.5 space-y-0.5">
            <div class="text-xs font-semibold rx-ink group-hover:text-[var(--rx-primary)] transition-colors truncate">
              {{ item.Name }}
            </div>
            <div class="text-[10px] rx-ink-3 truncate tabular-nums">
              电影 · {{ item.MediaSourceCount }} 个版本
            </div>
          </div>
        </button>
      </div>

      <div v-else class="py-8 text-center text-xs rx-ink-3">
        暂无已入库影视，请先执行一次媒体库同步
      </div>
    </div>
  </section>
</template>
