<script setup>
import { ref } from 'vue'
import { Check, Film, Heart, Layers, Play } from 'lucide-vue-next'
import { adminApi } from '../../api/admin'

const props = defineProps({
  item: Object,
  selectable: Boolean,
  selected: Boolean
})
const emit = defineEmits(['open-detail', 'toggle-favorite', 'toggle-select', 'select-tag'])
const hovering = ref(false)

function handleCardClick() {
  if (props.selectable) emit('toggle-select', props.item.Id)
  else emit('open-detail', props.item.Id)
}
</script>

<template>
  <article
    class="rx-card rx-card-interactive overflow-hidden flex flex-col justify-between group relative"
    :class="selected ? 'ring-2 ring-[var(--rx-primary)] border-[var(--rx-primary)]' : ''"
    @mouseenter="hovering = true"
    @mouseleave="hovering = false"
    @focusin="hovering = true"
    @focusout="hovering = false"
  >
    <div>
      <div class="aspect-[2/3] bg-slate-950 relative overflow-hidden flex items-center justify-center rx-on-dark">
        <button
          type="button"
          @click="handleCardClick"
          :aria-label="selectable ? ((selected ? '取消选择 ' : '选择 ') + item.Name) : ('查看 ' + item.Name)"
          class="w-full h-full block cursor-pointer text-left focus-visible:outline-offset-[-2px]"
        >
          <img
            v-if="item.HasPoster"
            :src="adminApi.imageUrl(item.Id, 'Primary', item.PosterRevision)"
            :alt="item.Name"
            loading="lazy"
            class="w-full h-full object-cover"
          />
          <div v-else class="w-full h-full flex flex-col items-center justify-center px-4 text-center space-y-2">
            <Film class="w-8 h-8 text-slate-400 mx-auto" :stroke-width="1.5" aria-hidden="true" />
            <div class="text-xs text-slate-300 line-clamp-2 break-all">
              {{ item.ContentType === 'unidentified' ? item.Name : item.Number }}
            </div>
          </div>
          <img
            v-if="!selectable && hovering && item.HasPreview"
            :src="adminApi.imageUrl(item.Id, 'Preview', item.PreviewRevision, 'gif')"
            :alt="item.Name + ' 预览'"
            class="w-full h-full object-cover absolute inset-0 z-10 bg-slate-950"
          />
          <div
            v-if="!selectable && !item.HasPreview"
            class="absolute inset-0 bg-slate-950/45 opacity-0 group-hover:opacity-100 transition-opacity duration-200 flex items-center justify-center pointer-events-none"
          >
            <span class="px-3 py-1.5 rounded-full bg-slate-950/90 border border-white/25 text-[11px] font-semibold text-white shadow-lg flex items-center gap-1.5">
              <Layers class="w-3.5 h-3.5" aria-hidden="true" />查看详情
            </span>
          </div>
        </button>

        <div class="absolute inset-x-2 top-2 z-20 flex items-center justify-between gap-1.5 pointer-events-none">
          <span
            v-if="selectable"
            class="w-6 h-6 rounded-lg border flex items-center justify-center backdrop-blur-md transition-colors"
            :class="selected ? 'bg-[var(--rx-primary)] border-[var(--rx-primary)] text-white' : 'bg-slate-950/75 border-white/30 text-transparent'"
          >
            <Check class="w-3.5 h-3.5" aria-hidden="true" />
          </span>
          <span
            v-else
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
            {{ item.ScrapeError || '刮削失败' }}
          </span>
          <span v-else-if="item.HasPreview && item.ContentType === 'unidentified'" class="px-1.5 py-0.5 text-[10px] font-mono rounded-md bg-slate-950/80 text-emerald-300 border border-emerald-500/40">
            GIF
          </span>
          <span v-else-if="item.ContentType !== 'unidentified'" class="px-2 py-0.5 text-[10px] rounded-md bg-slate-950/80 text-slate-100 border border-white/20">
            {{ item.Number }}
          </span>
        </div>

        <div class="absolute inset-x-0 bottom-0 z-20 bg-gradient-to-t from-black/90 via-black/60 to-transparent pt-8 pb-2 px-2.5 flex items-center justify-between gap-2 pointer-events-none">
          <span class="text-[10px] text-slate-300">{{ item.UserData?.Played ? '已看' : item.UserData?.PlaybackPositionTicks ? '观看中' : '未看' }}</span>
          <div class="flex items-center gap-1.5 pointer-events-auto">
            <button
              type="button"
              @click.stop="emit('toggle-favorite', item)"
              :aria-label="(item.IsFavorite ? '取消收藏 ' : '加入收藏 ') + item.Name"
              :aria-pressed="Boolean(item.IsFavorite)"
              :title="item.IsFavorite ? '取消收藏' : '加入收藏'"
              class="w-8 h-8 rounded-full flex items-center justify-center border transition-colors cursor-pointer"
              :class="item.IsFavorite
                ? 'bg-rose-500/90 border-rose-400 text-white'
                : 'bg-slate-950/75 border-white/20 text-slate-300 hover:text-rose-300 hover:border-rose-400/60'"
            >
              <Heart class="w-3.5 h-3.5" :class="{ 'fill-current': item.IsFavorite }" aria-hidden="true" />
            </button>
            <span class="px-1.5 py-0.5 text-[10px] font-mono rounded-md bg-slate-950/80 text-slate-100 border border-white/20">{{ item.MediaSourceCount }} 版本</span>
          </div>
        </div>
      </div>

      <div class="px-3 pt-2.5 pb-2 space-y-1.5">
        <button
          type="button"
          @click="handleCardClick"
          class="w-full text-left font-bold text-xs rx-ink truncate group-hover:text-[var(--rx-primary)] cursor-pointer block"
        >
          {{ item.Name }}
        </button>
        <div v-if="item.CustomTags?.length" class="flex flex-wrap gap-1">
          <button
            v-for="tag in item.CustomTags.slice(0, 2)"
            :key="tag"
            type="button"
            @click="emit('select-tag', tag)"
            class="px-1.5 py-0.5 rounded text-[10px] bg-[var(--rx-primary-soft)] text-[var(--rx-primary)] border border-[var(--rx-primary-border)] hover:opacity-80 truncate max-w-[110px] cursor-pointer"
          >
            #{{ tag }}
          </button>
          <span v-if="item.CustomTags.length > 2" class="text-[10px] rx-ink-3 self-center">+{{ item.CustomTags.length - 2 }}</span>
        </div>
        <div v-else class="text-[11px] rx-ink-3 truncate">{{ (item.MediaSources || []).map(s => s.Version).join(' · ') }}</div>
      </div>
    </div>

    <div class="px-2.5 py-2 border-t border-[var(--rx-border)] bg-[var(--rx-surface-well)]">
      <button type="button" @click="emit('open-detail', item.Id)" class="rx-btn rx-btn-soft w-full min-h-[36px] lg:min-h-0 lg:h-7 text-[11px]">
        <Play class="w-3 h-3" aria-hidden="true" />选源播放
      </button>
    </div>
  </article>
</template>
