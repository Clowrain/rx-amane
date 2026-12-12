<script setup>
import { ref } from 'vue'
import { Film, Layers, Play } from 'lucide-vue-next'
import { adminApi } from '../../api/admin'
defineProps({ item: Object })
defineEmits(['open-detail'])
const hovering = ref(false)
</script>

<template>
  <article
    class="rx-card rx-card-interactive overflow-hidden flex flex-col justify-between group"
    @mouseenter="hovering = true"
    @mouseleave="hovering = false"
    @focusin="hovering = true"
    @focusout="hovering = false"
  >
    <button type="button" @click="$emit('open-detail', item.Id)" class="cursor-pointer text-left w-full block focus-visible:outline-offset-[-2px]">
      <div class="aspect-[2/3] bg-slate-950 relative overflow-hidden flex items-center justify-center rx-on-dark">
        <img
          v-if="item.HasPoster"
          :src="adminApi.imageUrl(item.Id, 'Primary', item.PosterRevision)"
          :alt="item.Name"
          loading="lazy"
          class="w-full h-full object-cover"
        />
        <div v-else class="px-4 text-center space-y-2">
          <Film class="w-8 h-8 text-slate-400 mx-auto" :stroke-width="1.5" />
          <div class="text-xs text-slate-300 line-clamp-2 break-all">{{ item.ContentType === 'unidentified' ? item.Name : item.Number }}</div>
        </div>
        <img
          v-if="hovering && item.HasPreview"
          :src="adminApi.imageUrl(item.Id, 'Preview', item.PreviewRevision, 'gif')"
          :alt="item.Name + ' 预览'"
          class="w-full h-full object-cover absolute inset-0 z-10 bg-slate-950"
        />
        <div class="absolute inset-x-2 top-2 z-20 flex items-center justify-between gap-1.5 pointer-events-none">
          <span
            class="px-2 py-0.5 text-[10px] font-bold rounded-md backdrop-blur-md border"
            :class="item.ContentType === 'unidentified'
              ? 'bg-sky-950/80 text-sky-200 border-sky-500/40'
              : item.PublicationState === 'published'
                ? 'bg-emerald-950/80 text-emerald-200 border-emerald-500/40'
                : 'bg-amber-950/80 text-amber-200 border-amber-500/40'"
          >
            {{ item.ContentType === 'unidentified' ? '本地视频' : item.PublicationState === 'published' ? '已发布' : '待刮削' }}
          </span>
          <span v-if="item.ScrapeStatus === 'failed'" class="px-2 py-0.5 text-[10px] rounded-md bg-rose-950/85 text-rose-200 border border-rose-500/40">
            {{ item.ScrapeError || '失败' }}
          </span>
          <span v-else-if="item.HasPreview && item.ContentType === 'unidentified'" class="px-1.5 py-0.5 text-[10px] font-mono rounded-md bg-slate-950/80 text-emerald-300 border border-emerald-500/40">
            GIF
          </span>
          <span v-else-if="item.ContentType !== 'unidentified'" class="px-2 py-0.5 text-[10px] rounded-md bg-slate-950/80 text-slate-100 border border-white/20">
            {{ item.Number }}
          </span>
        </div>
        <div v-if="!item.HasPreview" class="absolute inset-0 bg-slate-950/45 opacity-0 group-hover:opacity-100 transition-opacity duration-200 flex items-center justify-center pointer-events-none">
          <span class="px-3 py-1.5 rounded-full bg-slate-950/90 border border-white/25 text-[11px] font-semibold text-white shadow-lg flex items-center gap-1.5">
            <Layers class="w-3.5 h-3.5" />查看详情
          </span>
        </div>
        <div class="absolute inset-x-0 bottom-0 z-20 bg-gradient-to-t from-black/90 via-black/60 to-transparent pt-8 pb-2 px-2.5 flex items-center justify-between">
          <span class="text-[10px] text-slate-300">{{ item.UserData?.Played ? '已看' : item.UserData?.PlaybackPositionTicks ? '观看中' : '未看' }}</span>
          <span class="px-1.5 py-0.5 text-[10px] font-mono rounded-md bg-slate-950/80 text-slate-100 border border-white/20">{{ item.MediaSourceCount }} 版本</span>
        </div>
      </div>
      <div class="px-3 pt-2.5 pb-2 space-y-1">
        <div class="font-bold text-xs rx-ink truncate group-hover:text-[var(--rx-primary)]">{{ item.Name }}</div>
        <div class="text-[11px] rx-ink-3 truncate">{{ (item.MediaSources || []).map(s => s.Version).join(' · ') }}</div>
      </div>
    </button>
    <div class="px-2.5 py-2 border-t border-[var(--rx-border)] bg-[var(--rx-surface-well)]">
      <button @click="$emit('open-detail', item.Id)" class="rx-btn rx-btn-soft w-full min-h-[36px] lg:min-h-0 lg:h-7 text-[11px]"><Play class="w-3 h-3" />选择片源</button>
    </div>
  </article>
</template>
