<script setup>
import { computed, ref, watch } from 'vue'
import { ArrowUp, CheckSquare, ChevronLeft, ChevronRight, Film, Folder, Heart, Search, Shuffle, Tag, X } from 'lucide-vue-next'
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
const favoriteOnly = ref(false)
const activeTag = ref('')
const activeLibrary = ref('')
const quickFilter = ref('')
const sortMode = ref('recent')
const randomSeed = ref(1)
const tagMeta = ref({ favorite_count: 0, tags: [], libraries: [] })

const batchMode = ref(false)
const selectedIds = ref([])
const batchTagInput = ref('')
const batchBusy = ref(false)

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
function toggleTag(name) {
  activeTag.value = activeTag.value === name ? '' : name
  offset.value = 0
}
function toggleLibrary(id) {
  activeLibrary.value = activeLibrary.value === id ? '' : id
  offset.value = 0
}
function setFilter(val) {
  quickFilter.value = quickFilter.value === val ? '' : val
  offset.value = 0
}
function setSort(mode) {
  if (mode === 'random' && sortMode.value === 'random') {
    randomSeed.value++
  }
  sortMode.value = mode
  offset.value = 0
}
function toggleSelect(id) {
  const idx = selectedIds.value.indexOf(id)
  if (idx === -1) selectedIds.value.push(id)
  else selectedIds.value.splice(idx, 1)
}
function selectAllVisible() {
  const visible = items.value.map(i => i.Id)
  const allPicked = visible.length && visible.every(id => selectedIds.value.includes(id))
  selectedIds.value = allPicked ? [] : visible
}

async function loadTags() {
  try {
    const res = await adminApi.listTags()
    tagMeta.value = {
      favorite_count: res.favorite_count || 0,
      tags: res.tags || [],
      libraries: res.libraries || []
    }
    if (activeLibrary.value && !tagMeta.value.libraries.some(lib => lib.id === activeLibrary.value)) {
      activeLibrary.value = ''
    }
  } catch {
    // 非阻塞
  }
}

async function handleToggleFavorite(item) {
  try {
    const res = await adminApi.toggleFavorite(item.Id)
    item.IsFavorite = res.is_favorite
    if (res.is_favorite) item.UserData = { ...(item.UserData || {}), IsFavorite: true }
    loadTags()
    if (favoriteOnly.value && !res.is_favorite) {
      randomSeed.value++
      emit('refresh')
    }
  } catch (e) {
    toast.error(e.message)
  }
}

async function runBatch(payload, message) {
  if (!selectedIds.value.length) return
  batchBusy.value = true
  try {
    await adminApi.batchUpdateWorks({ work_ids: selectedIds.value, ...payload })
    toast.success(message)
    batchTagInput.value = ''
    selectedIds.value = []
    await loadTags()
    emit('refresh')
  } catch (e) {
    toast.error(e.message)
  } finally {
    batchBusy.value = false
  }
}

watch(total, count => {
  if (offset.value && offset.value >= count) offset.value = Math.max(0, totalPages.value - 1) * pageSize
})
watch(
  [offset, search, favoriteOnly, activeTag, activeLibrary, quickFilter, sortMode, randomSeed, () => props.revision],
  async (_, __, cleanup) => {
    loading.value = true
    const controller = new AbortController()
    cleanup(() => controller.abort())
    loadTags()
    try {
      results.value = await adminApi.listMedia(
        {
          keyword: search.value,
          offset: offset.value,
          limit: pageSize,
          favorite: favoriteOnly.value,
          tag: activeTag.value,
          library: activeLibrary.value,
          filter: quickFilter.value,
          sort: sortMode.value,
          seed: randomSeed.value
        },
        { signal: controller.signal }
      )
    } catch (error) {
      if (!controller.signal.aborted) toast.error(error.message)
    } finally {
      if (!controller.signal.aborted) loading.value = false
    }
  },
  { immediate: true }
)
</script>
<template>
  <section class="space-y-4">
    <!-- 顶部筛选、排序与搜索栏 -->
    <div class="rx-card p-3.5 sm:p-4 space-y-3">
      <div class="flex flex-wrap items-center justify-between gap-3">
        <div class="flex flex-wrap items-center gap-1.5">
          <button
            type="button"
            @click="favoriteOnly = false; quickFilter = ''; activeTag = ''; activeLibrary = ''; offset = 0"
            class="rx-btn px-3 py-1.5 text-xs"
            :class="!favoriteOnly && !quickFilter && !activeTag && !activeLibrary ? 'rx-btn-primary' : ''"
          >
            全部
          </button>
          <button
            type="button"
            @click="favoriteOnly = !favoriteOnly; offset = 0"
            class="rx-btn px-3 py-1.5 text-xs"
            :class="favoriteOnly ? 'bg-rose-600 text-white border-rose-500' : ''"
          >
            <Heart class="w-3.5 h-3.5" :class="{ 'fill-current': favoriteOnly }" />
            <span>我的收藏</span>
            <span v-if="tagMeta.favorite_count" class="font-mono opacity-80">{{ tagMeta.favorite_count }}</span>
          </button>
          <button
            type="button"
            @click="setFilter('unplayed')"
            class="rx-btn px-3 py-1.5 text-xs"
            :class="quickFilter === 'unplayed' ? 'rx-btn-primary' : ''"
          >
            未看
          </button>
          <button
            type="button"
            @click="setFilter('unidentified')"
            class="rx-btn px-3 py-1.5 text-xs"
            :class="quickFilter === 'unidentified' ? 'rx-btn-primary' : ''"
          >
            本地视频
          </button>
          <button
            type="button"
            @click="setFilter('preview')"
            class="rx-btn px-3 py-1.5 text-xs"
            :class="quickFilter === 'preview' ? 'rx-btn-primary' : ''"
          >
            GIF 预览
          </button>
        </div>

        <form class="flex items-center gap-2 flex-1 sm:flex-initial justify-end" @submit.prevent="resetAndLoad">
          <div class="relative w-full sm:w-64">
            <Search class="w-3.5 h-3.5 rx-ink-3 absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none" aria-hidden="true" />
            <input v-model="keyword" type="search" aria-label="搜索" placeholder="搜索番号、标题、演员或标签…"
              class="rx-input w-full pl-8 pr-9 py-1.5 text-base sm:text-xs" @search="resetAndLoad" />
            <button v-if="keyword" type="button" @click="keyword = ''; resetAndLoad()" aria-label="清除搜索"
              class="absolute right-1 top-1/2 -translate-y-1/2 w-7 h-7 flex items-center justify-center rounded-md rx-ink-3 hover:text-[var(--rx-ink)] cursor-pointer"><X class="w-3.5 h-3.5" aria-hidden="true" /></button>
          </div>
          <button type="submit" class="rx-btn rx-btn-primary px-3.5 py-1.5 text-xs shrink-0"><Search class="w-3.5 h-3.5" aria-hidden="true" />搜索</button>
        </form>
      </div>

      <!-- 一级子目录媒体库筛选栏 -->
      <div v-if="tagMeta.libraries?.length" class="flex flex-wrap items-center gap-1.5 pt-2 border-t border-[var(--rx-border)]/70">
        <span class="text-[11px] rx-ink-3 inline-flex items-center gap-1 mr-1"><Folder class="w-3 h-3" />媒体库:</span>
        <button
          type="button"
          @click="activeLibrary = ''; offset = 0"
          class="px-2.5 py-1 rounded-lg text-[11px] border transition-colors cursor-pointer"
          :class="!activeLibrary
            ? 'bg-[var(--rx-primary)] text-white border-[var(--rx-primary)]'
            : 'bg-[var(--rx-surface-well)] rx-ink-2 border-[var(--rx-border)] hover:border-[var(--rx-primary-border)]'"
        >
          全部目录
        </button>
        <button
          v-for="lib in tagMeta.libraries"
          :key="lib.id"
          type="button"
          @click="toggleLibrary(lib.id)"
          class="px-2.5 py-1 rounded-lg text-[11px] border transition-colors cursor-pointer inline-flex items-center gap-1"
          :class="activeLibrary === lib.id
            ? 'bg-[var(--rx-primary)] text-white border-[var(--rx-primary)]'
            : 'bg-[var(--rx-surface-well)] rx-ink-2 border-[var(--rx-border)] hover:border-[var(--rx-primary-border)]'"
        >
          <span>{{ lib.name }}</span>
          <span class="font-mono text-[10px] opacity-75">{{ lib.count }}</span>
        </button>
      </div>

      <!-- 自定义个人标签栏 + 排序与批量整理 -->
      <div class="flex flex-wrap items-center justify-between gap-2 pt-2 border-t border-[var(--rx-border)]/70">
        <div class="flex flex-wrap items-center gap-1.5 min-w-0">
          <span class="text-[11px] rx-ink-3 inline-flex items-center gap-1 mr-1"><Tag class="w-3 h-3" />我的标签:</span>
          <span v-if="!tagMeta.tags.length" class="text-[11px] rx-ink-3">暂无标签（可在详情抽屉或批量整理添加）</span>
          <button
            v-for="t in tagMeta.tags"
            :key="t.id"
            type="button"
            @click="toggleTag(t.name)"
            class="px-2.5 py-1 rounded-lg text-[11px] border transition-colors cursor-pointer inline-flex items-center gap-1"
            :class="activeTag === t.name
              ? 'bg-[var(--rx-primary)] text-white border-[var(--rx-primary)]'
              : 'bg-[var(--rx-surface-well)] rx-ink-2 border-[var(--rx-border)] hover:border-[var(--rx-primary-border)]'"
          >
            <span>#{{ t.name }}</span>
            <span class="font-mono text-[10px] opacity-75">{{ t.count }}</span>
          </button>
        </div>

        <div class="flex flex-wrap items-center gap-1.5 shrink-0">
          <select
            :value="sortMode"
            @change="setSort($event.target.value)"
            aria-label="排序方式"
            class="rx-input px-2.5 py-1 text-xs"
          >
            <option value="recent">最近入库</option>
            <option value="favorite">收藏优先</option>
            <option value="played">最近观看</option>
            <option value="random">随机漫游</option>
          </select>
          <button
            v-if="sortMode === 'random'"
            type="button"
            @click="randomSeed++"
            class="rx-btn px-2.5 py-1 text-xs"
            title="重新洗牌"
          >
            <Shuffle class="w-3.5 h-3.5" />换一批
          </button>
          <button
            type="button"
            @click="batchMode = !batchMode; selectedIds = []"
            class="rx-btn px-2.5 py-1 text-xs"
            :class="batchMode ? 'rx-btn-primary' : ''"
          >
            <CheckSquare class="w-3.5 h-3.5" />{{ batchMode ? '退出整理' : '批量整理' }}
          </button>
        </div>
      </div>

      <!-- 批量打标与收藏工具条 -->
      <div v-if="batchMode" class="rx-well p-3 rounded-xl flex flex-wrap items-center justify-between gap-2 text-xs">
        <div class="flex items-center gap-2">
          <button type="button" @click="selectAllVisible" class="rx-btn px-2.5 py-1 text-xs">全选本页</button>
          <span class="rx-ink-2">已选 <strong class="font-mono rx-primary-text">{{ selectedIds.length }}</strong> 项</span>
        </div>
        <div class="flex flex-wrap items-center gap-2">
          <input
            v-model.trim="batchTagInput"
            aria-label="批量标签名称"
            placeholder="输入标签名…"
            class="rx-input px-2.5 py-1 text-base sm:text-xs w-36"
            @keyup.enter="batchTagInput && runBatch({ add_tag: batchTagInput }, '已批量添加标签')"
          />
          <button
            type="button"
            :disabled="batchBusy || !selectedIds.length || !batchTagInput"
            @click="runBatch({ add_tag: batchTagInput }, '已批量添加标签')"
            class="rx-btn rx-btn-primary px-2.5 py-1 text-xs"
          >
            批量加标签
          </button>
          <button
            type="button"
            :disabled="batchBusy || !selectedIds.length || !batchTagInput"
            @click="runBatch({ remove_tag: batchTagInput }, '已批量移除标签')"
            class="rx-btn px-2.5 py-1 text-xs"
          >
            移除标签
          </button>
          <button
            type="button"
            :disabled="batchBusy || !selectedIds.length"
            @click="runBatch({ favorite: true }, '已批量加入收藏')"
            class="rx-btn px-2.5 py-1 text-xs"
          >
            <Heart class="w-3 h-3 text-rose-400" />批量收藏
          </button>
          <button
            type="button"
            :disabled="batchBusy || !selectedIds.length"
            @click="runBatch({ favorite: false }, '已取消收藏')"
            class="rx-btn px-2.5 py-1 text-xs"
          >
            取消收藏
          </button>
        </div>
      </div>
    </div>

    <div v-if="loading" class="grid grid-cols-2 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-5 2xl:grid-cols-6 gap-3 sm:gap-4">
      <div
        v-for="n in 12"
        :key="n"
        class="rx-skeleton rounded-2xl h-72 sm:h-80"
      ></div>
    </div>
    <div v-else-if="items.length === 0" class="rx-card text-center py-16 space-y-2.5">
      <div class="w-12 h-12 rounded-2xl bg-[var(--rx-surface-well)] border border-[var(--rx-border)] flex items-center justify-center mx-auto rx-ink-3">
        <Film class="w-6 h-6" :stroke-width="1.75" aria-hidden="true" />
      </div>
      <div class="text-sm font-medium rx-ink">{{ search || favoriteOnly || activeTag || quickFilter ? '当前筛选条件下没有影视' : '暂无已入库影视' }}</div>
      <div class="text-xs rx-ink-3">
        <button type="button" v-if="search || favoriteOnly || activeTag || quickFilter" class="rx-primary-text hover:underline cursor-pointer" @click="keyword = ''; search = ''; favoriteOnly = false; activeTag = ''; quickFilter = ''; offset = 0">清除筛选条件</button>
        <button type="button" v-else class="rx-primary-text hover:underline cursor-pointer" @click="emit('navigate', 'tasks')">前往任务中心执行目录同步</button>
      </div>
    </div>
    <div v-else class="grid grid-cols-2 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-5 2xl:grid-cols-6 gap-3 sm:gap-4">
      <PosterCard
        v-for="item in items"
        :key="item.Id"
        :item="item"
        :selectable="batchMode"
        :selected="selectedIds.includes(item.Id)"
        @open-detail="emit('open-detail', $event)"
        @toggle-favorite="handleToggleFavorite"
        @toggle-select="toggleSelect"
        @select-tag="toggleTag"
      />
    </div>
    <div
      v-if="!loading && total > 0"
      class="rx-card px-4 py-3 flex flex-wrap items-center justify-between gap-3 tabular-nums"
    >
      <span class="text-xs rx-ink-3">
        共 <strong class="rx-ink font-mono">{{ total.toLocaleString() }}</strong> 项 · 第
        <strong class="rx-primary-text font-mono">{{ currentPage }}</strong> / {{ totalPages }} 页
      </span>
      <div class="flex items-center gap-2">
        <button
          type="button"
          @click="scrollToTop"
          class="rx-btn px-2.5 py-1.5 text-xs"
        >
          <ArrowUp class="w-3.5 h-3.5" aria-hidden="true" />
          <span>返回顶部</span>
        </button>
        <button
          type="button"
          @click="changePage(-1)"
          :disabled="offset === 0"
          class="rx-btn px-2.5 py-1.5 text-xs"
        >
          <ChevronLeft class="w-3.5 h-3.5" aria-hidden="true" />
          <span>上一页</span>
        </button>
        <button
          type="button"
          @click="changePage(1)"
          :disabled="offset + pageSize >= total"
          class="rx-btn px-2.5 py-1.5 text-xs"
        >
          <span>下一页</span>
          <ChevronRight class="w-3.5 h-3.5" aria-hidden="true" />
        </button>
      </div>
    </div>
  </section>
</template>
