<script setup>
import { computed, ref, watch } from 'vue'
import { ArrowUp, CheckCircle2, ChevronLeft, ChevronRight, Film, FolderGit2, Link2, Search, X } from 'lucide-vue-next'
import { adminApi } from '../api/admin'
import { useToast } from '../composables/useToast'
import PosterCard from './poster-wall/PosterCard.vue'
import BindModal from './poster-wall/BindModal.vue'

const props = defineProps({ staging: Boolean, pending: Array, revision: Number })
const emit = defineEmits(['navigate', 'refresh', 'open-detail'])
const toast = useToast()
const keyword = ref('')
const search = ref('')
const loading = ref(false)
const selected = ref(null)
const results = ref({ items: [], total: 0 })
const offset = ref(0)
const pageSize = 30
const matches = computed(() => props.pending.filter(file => file.path.toLowerCase().includes(search.value.toLowerCase())))
const total = computed(() => props.staging ? matches.value.length : results.value.total)
const items = computed(() => props.staging ? matches.value.slice(offset.value, offset.value + pageSize) : results.value.items)
const currentPage = computed(() => offset.value / pageSize + 1)
const totalPages = computed(() => Math.ceil(total.value / pageSize))

function scrollToTop() { window.scrollTo({ top: 0, behavior: 'smooth' }) }
function changePage(direction) {
  offset.value += direction * pageSize
  scrollToTop()
}
function resetAndLoad() {
  search.value = keyword.value.trim()
  offset.value = 0
}
watch(() => props.staging, () => {
  keyword.value = ''
  resetAndLoad()
})
watch(total, count => {
  if (offset.value && offset.value >= count) offset.value = Math.max(0, totalPages.value - 1) * pageSize
})
watch([offset, search, () => props.staging, () => props.revision], async (_, __, cleanup) => {
  loading.value = !props.staging
  if (props.staging) return
  const controller = new AbortController()
  cleanup(() => controller.abort())
  try {
    results.value = await adminApi.listMedia({ keyword: search.value, offset: offset.value, limit: pageSize }, { signal: controller.signal })
  } catch (error) {
    if (!controller.signal.aborted) toast.error(error.message)
  } finally {
    if (!controller.signal.aborted) loading.value = false
  }
}, { immediate: true })
</script>
<template>
  <section class="space-y-5">
    <!-- 顶部主视图切换：正式作品库 vs 中间表工作台 -->
    <div class="flex flex-wrap items-center justify-between gap-3">
      <div class="w-full sm:w-auto grid grid-cols-2 sm:inline-flex items-center gap-1.5 bg-slate-950/90 p-1.5 rounded-2xl border border-slate-800">
        <button
          type="button"
          @click="emit('navigate', 'poster')"
          class="cursor-pointer min-h-[40px] lg:min-h-0 px-3 sm:px-4 py-2 rounded-xl text-xs font-semibold transition-colors flex items-center justify-center gap-2"
          :class="
            !staging
              ? 'bg-emerald-600 text-white shadow-sm'
              : 'text-slate-400 hover:text-slate-200 hover:bg-slate-900'
          "
        >
          <CheckCircle2 class="w-4 h-4 shrink-0" aria-hidden="true" />
          <span class="truncate">正式作品库</span>
        </button>
        <button
          type="button"
          @click="emit('navigate', 'sync')"
          class="cursor-pointer min-h-[40px] lg:min-h-0 px-3 sm:px-4 py-2 rounded-xl text-xs font-semibold transition-colors flex items-center justify-center gap-2"
          :class="
            staging
              ? 'bg-indigo-600 text-white rx-on-dark shadow-sm'
              : 'text-slate-400 hover:text-slate-200 hover:bg-slate-900'
          "
        >
          <FolderGit2 class="w-4 h-4 shrink-0" aria-hidden="true" />
          <span class="truncate">待确认文件</span>
        </button>
      </div>
      <form class="flex items-center gap-2.5 flex-1 sm:flex-initial justify-end" @submit.prevent="resetAndLoad">
        <div class="relative w-full sm:w-72">
          <Search class="w-3.5 h-3.5 rx-ink-3 absolute left-3 top-1/2 -translate-y-1/2" />
          <input v-model="keyword" type="search" aria-label="搜索" :placeholder="staging ? '搜索文件名或路径…' : '搜索番号或标题…'"
            class="rx-input w-full pl-8 pr-8 py-2 text-xs" @search="resetAndLoad" />
          <button v-if="keyword" type="button" @click="keyword = ''; resetAndLoad()" aria-label="清除搜索"
            class="absolute right-2.5 top-1/2 -translate-y-1/2 rx-ink-3"><X class="w-3.5 h-3.5" /></button>
        </div>
        <button class="rx-btn rx-btn-primary px-4 py-2 text-xs shrink-0"><Search class="w-3.5 h-3.5" />搜索</button>
      </form>
    </div>
    <template v-if="!staging">
      <div v-if="loading" class="grid grid-cols-2 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-5 2xl:grid-cols-6 gap-3 sm:gap-4">
        <div
          v-for="n in 12"
          :key="n"
          class="card rounded-2xl overflow-hidden animate-pulse h-72 sm:h-80 bg-slate-900/50"
        ></div>
      </div>
      <div v-else-if="items.length === 0" class="card rounded-2xl text-center py-16 space-y-2.5">
        <div class="w-12 h-12 rounded-2xl bg-slate-900 border border-slate-800 flex items-center justify-center mx-auto text-slate-400">
          <Film class="w-6 h-6" :stroke-width="1.75" aria-hidden="true" />
        </div>
        <div class="text-sm font-medium text-slate-200">未找到已入库的正式作品</div>
        <div class="text-xs text-slate-400">可切换到「待确认文件」绑定番号、版本和分段</div>
      </div>
      <div v-else class="grid grid-cols-2 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-5 2xl:grid-cols-6 gap-3 sm:gap-4">
        <PosterCard
          v-for="item in items"
          :key="item.Id"
          :item="item"
          @open-detail="emit('open-detail', $event)"
        />
      </div>
    </template>
    <div v-else-if="items.length" class="space-y-3">
      <article v-for="file in items" :key="file.id" class="card rounded-2xl p-4 flex flex-wrap items-center gap-3">
        <FolderGit2 class="w-5 h-5 rx-primary-text shrink-0" />
        <div class="flex-1 min-w-32 space-y-1">
          <h3 class="text-sm font-semibold rx-ink break-all">{{ file.path.split('/').pop() }}</h3>
          <p class="font-mono text-xs rx-ink-3 break-all">{{ file.path }}</p>
          <div class="flex flex-wrap items-center gap-1.5 text-[11px]">
            <span v-if="file.reason" class="px-2 py-0.5 rounded-md bg-amber-500/15 text-amber-300 border border-amber-500/30">{{ file.reason }}</span>
            <span v-for="c in (file.candidates || [])" :key="c" class="px-2 py-0.5 rounded-md font-mono bg-[var(--rx-surface-well)] rx-ink-2 border border-[var(--rx-border)]">候选 {{ c }}</span>
            <span v-if="file.definition" class="px-2 py-0.5 rounded-md bg-[var(--rx-surface-well)] rx-ink-3">{{ file.definition }}</span>
            <span v-if="file.detected_part" class="px-2 py-0.5 rounded-md bg-[var(--rx-surface-well)] rx-ink-3">第 {{ file.detected_part }} 段</span>
          </div>
        </div>
        <button class="rx-btn rx-btn-soft px-3 py-2 text-xs" @click="selected = file"><Link2 class="w-3.5 h-3.5" />手动绑定</button>
      </article>
    </div>
    <div v-else class="card rounded-2xl py-16 text-center text-sm rx-ink-3">
      {{ search ? '未找到匹配的文件' : '暂无待确认文件' }}
      <button class="rx-primary-text ml-2" @click="emit('navigate', 'tasks')">前往任务中心</button>
    </div>
    <!-- 底部分页条（长列表无需滚回顶部即可翻页） -->
    <div
      v-if="!loading && total > 0"
      class="card rounded-2xl px-4 py-3 flex flex-wrap items-center justify-between gap-3 tabular-nums"
    >
      <span class="text-xs text-slate-400">
        共 <strong class="text-white font-mono">{{ total.toLocaleString() }}</strong> 项 · 第
        <strong class="text-emerald-400 font-mono">{{ currentPage }}</strong> / {{ totalPages }} 页
      </span>
      <div class="flex items-center gap-2">
        <button
          type="button"
          @click="scrollToTop"
          class="cursor-pointer bg-slate-900 hover:bg-slate-800 border border-slate-700/80 px-2.5 py-1 rounded-lg text-xs text-slate-300 transition-colors flex items-center gap-1"
        >
          <ArrowUp class="w-3.5 h-3.5" aria-hidden="true" />
          <span>返回顶部</span>
        </button>
        <button
          type="button"
          @click="changePage(-1)"
          :disabled="offset === 0"
          class="cursor-pointer bg-slate-900 hover:bg-slate-800 border border-slate-700/80 disabled:opacity-35 disabled:cursor-not-allowed px-2.5 py-1 rounded-lg text-xs transition-colors flex items-center gap-1"
        >
          <ChevronLeft class="w-3.5 h-3.5" aria-hidden="true" />
          <span>上一页</span>
        </button>
        <button
          type="button"
          @click="changePage(1)"
          :disabled="offset + pageSize >= total"
          class="cursor-pointer bg-slate-900 hover:bg-slate-800 border border-slate-700/80 disabled:opacity-35 disabled:cursor-not-allowed px-2.5 py-1 rounded-lg text-xs transition-colors flex items-center gap-1"
        >
          <span>下一页</span>
          <ChevronRight class="w-3.5 h-3.5" aria-hidden="true" />
        </button>
      </div>
    </div>
    <BindModal v-if="selected" :file="selected" @close="selected = null" @bound="emit('refresh')" />
  </section>
</template>
