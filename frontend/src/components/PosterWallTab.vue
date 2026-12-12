<script setup>
import { computed, ref, watch } from 'vue'
import { ArrowUp, ChevronLeft, ChevronRight, Film, Search, X } from 'lucide-vue-next'
import { adminApi } from '../api/admin'
import { useToast } from '../composables/useToast'
import PosterCard from './poster-wall/PosterCard.vue'

const props = defineProps({ revision: Number })
const emit = defineEmits(['navigate', 'refresh', 'open-detail'])
const toast = useToast()
const keyword = ref('')
const search = ref('')
const loading = ref(false)
const results = ref({ items: [], total: 0 })
const offset = ref(0)
const pageSize = 30
const total = computed(() => results.value.total)
const items = computed(() => results.value.items)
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
watch(total, count => {
  if (offset.value && offset.value >= count) offset.value = Math.max(0, totalPages.value - 1) * pageSize
})
watch([offset, search, () => props.revision], async (_, __, cleanup) => {
  loading.value = true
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
    <div class="flex flex-wrap items-center justify-between gap-3">
      <div class="text-xs rx-ink-3">
        共 <strong class="rx-ink font-mono">{{ total.toLocaleString() }}</strong> 部影视 · 悬停卡片可预览动态片段
      </div>
      <form class="flex items-center gap-2.5 flex-1 sm:flex-initial justify-end" @submit.prevent="resetAndLoad">
        <div class="relative w-full sm:w-72">
          <Search class="w-3.5 h-3.5 rx-ink-3 absolute left-3 top-1/2 -translate-y-1/2" />
          <input v-model="keyword" type="search" aria-label="搜索" placeholder="搜索番号、标题或演员…"
            class="rx-input w-full pl-8 pr-8 py-2 text-xs" @search="resetAndLoad" />
          <button v-if="keyword" type="button" @click="keyword = ''; resetAndLoad()" aria-label="清除搜索"
            class="absolute right-2.5 top-1/2 -translate-y-1/2 rx-ink-3"><X class="w-3.5 h-3.5" /></button>
        </div>
        <button class="rx-btn rx-btn-primary px-4 py-2 text-xs shrink-0"><Search class="w-3.5 h-3.5" />搜索</button>
      </form>
    </div>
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
      <div class="text-sm font-medium text-slate-200">{{ search ? '未找到匹配影视' : '暂无已入库影视' }}</div>
      <div class="text-xs text-slate-400">
        <button class="rx-primary-text hover:underline" @click="emit('navigate', 'tasks')">前往任务中心执行目录扫描</button>
      </div>
    </div>
    <div v-else class="grid grid-cols-2 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-5 2xl:grid-cols-6 gap-3 sm:gap-4">
      <PosterCard
        v-for="item in items"
        :key="item.Id"
        :item="item"
        @open-detail="emit('open-detail', $event)"
      />
    </div>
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
  </section>
</template>
