<script setup>
import { ref, computed, watch, nextTick, onBeforeUnmount } from 'vue'
import { Search, ArrowRight, Film, Loader2 } from 'lucide-vue-next'
import { adminApi } from '../../api/admin'

const props = defineProps({
  open: { type: Boolean, default: false },
  navGroups: { type: Array, required: true }
})

const emit = defineEmits(['close', 'switch-tab', 'open-media'])

const query = ref('')
const inputRef = ref(null)
const modalRef = ref(null)
const mediaResults = ref([])
const searchingMedia = ref(false)
const searchError = ref('')
let searchTimer = null
let searchAbortController = null
let searchSeq = 0
let previouslyFocusedEl = null

function cancelPendingSearch() {
  searchSeq += 1
  if (searchTimer) {
    clearTimeout(searchTimer)
    searchTimer = null
  }
  if (searchAbortController) {
    searchAbortController.abort()
    searchAbortController = null
  }
}

function getFocusableElements() {
  if (!modalRef.value) return []
  return Array.from(
    modalRef.value.querySelectorAll(
      'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])'
    )
  ).filter((el) => el.offsetParent !== null)
}

function handleDialogKeydown(e) {
  if (e.key === 'Escape') {
    e.stopPropagation()
    emit('close')
    return
  }
  if (e.key !== 'Tab') return
  const focusables = getFocusableElements()
  if (!focusables.length) {
    e.preventDefault()
    return
  }
  const first = focusables[0]
  const last = focusables[focusables.length - 1]
  if (e.shiftKey) {
    if (document.activeElement === first || !modalRef.value?.contains(document.activeElement)) {
      e.preventDefault()
      last.focus()
    }
  } else if (document.activeElement === last || !modalRef.value?.contains(document.activeElement)) {
    e.preventDefault()
    first.focus()
  }
}

function runMediaSearch(trimmed) {
  cancelPendingSearch()
  if (!props.open || !trimmed) {
    mediaResults.value = []
    searchError.value = ''
    searchingMedia.value = false
    return
  }
  const seq = searchSeq
  mediaResults.value = []
  searchError.value = ''
  searchingMedia.value = true
  searchTimer = setTimeout(async () => {
    const controller = new AbortController()
    searchAbortController = controller
    try {
      const res = await adminApi.listMedia(
        { keyword: trimmed, limit: 5, offset: 0 },
        { signal: controller.signal }
      )
      if (seq !== searchSeq || !props.open) return
      mediaResults.value = Array.isArray(res?.items) ? res.items : []
      searchError.value = ''
    } catch (err) {
      if (err?.name === 'AbortError' || seq !== searchSeq || !props.open) return
      mediaResults.value = []
      searchError.value = err?.message || '影视搜索失败，请稍后重试'
    } finally {
      if (seq === searchSeq && props.open) {
        searchingMedia.value = false
      }
      if (searchAbortController === controller) {
        searchAbortController = null
      }
    }
  }, 220)
}

const allPages = computed(() =>
  props.navGroups.flatMap((group) =>
    group.items.map((item) => ({
      ...item,
      groupTitle: group.title
    }))
  )
)

const filteredPages = computed(() => {
  const q = query.value.trim().toLowerCase()
  if (!q) return allPages.value
  return allPages.value.filter(
    (p) =>
      p.label.toLowerCase().includes(q) ||
      p.groupTitle.toLowerCase().includes(q) ||
      (p.subtitle || '').toLowerCase().includes(q) ||
      p.key.toLowerCase().includes(q)
  )
})

watch(
  () => props.open,
  (isOpen) => {
    if (isOpen) {
      previouslyFocusedEl = document.activeElement instanceof HTMLElement ? document.activeElement : null
      cancelPendingSearch()
      query.value = ''
      mediaResults.value = []
      searchError.value = ''
      searchingMedia.value = false
      nextTick(() => {
        inputRef.value?.focus()
      })
    } else {
      cancelPendingSearch()
      searchingMedia.value = false
      if (previouslyFocusedEl && previouslyFocusedEl.isConnected) {
        previouslyFocusedEl.focus()
      }
      previouslyFocusedEl = null
    }
  }
)

watch(query, (val) => {
  runMediaSearch(val.trim())
})

onBeforeUnmount(() => {
  cancelPendingSearch()
})

function handleSelectTab(key) {
  emit('switch-tab', key)
  emit('close')
}

function handleSelectMedia(media) {
  emit('open-media', media.Id)
  emit('close')
}
</script>

<template>
  <div
    v-if="open"
    role="dialog"
    aria-modal="true"
    aria-label="全局直达搜索"
    class="rx-overlay fixed inset-0 z-50 flex items-start justify-center pt-[10vh] px-4"
    @click.self="emit('close')"
    @keydown="handleDialogKeydown"
  >
    <div
      ref="modalRef"
      class="rx-modal w-full max-w-xl rounded-[20px] overflow-hidden flex flex-col max-h-[76vh]"
    >
      <!-- Search Input -->
      <div class="flex items-center gap-3 px-4 py-3.5 border-b border-[var(--rx-border)] focus-within:border-[var(--rx-primary)] transition-colors">
        <Search class="w-4 h-4 rx-ink-3 shrink-0" aria-hidden="true" />
        <input
          ref="inputRef"
          v-model="query"
          type="text"
          aria-label="搜索影视名称或功能页面"
          placeholder="输入番号、标题或功能页面…"
          class="rx-input-frameless flex-1 bg-transparent border-0 outline-none focus-visible:outline-none text-sm rx-ink placeholder:text-[var(--rx-ink-3)]"
        />
        <Loader2 v-if="searchingMedia" class="w-4 h-4 rx-primary-text animate-spin shrink-0" aria-hidden="true" />
        <button
          type="button"
          aria-label="关闭全局搜索"
          @click="emit('close')"
          class="px-2 py-0.5 rounded-md text-[10px] font-mono font-semibold rx-well rx-ink-3 hover:text-[var(--rx-ink)] cursor-pointer"
        >
          ESC
        </button>
      </div>

      <!-- Results -->
      <div class="overflow-y-auto p-2.5 space-y-3">
        <!-- Media search matches -->
        <div v-if="mediaResults.length" class="space-y-1">
          <div class="px-2.5 text-[10px] font-bold uppercase tracking-wider rx-ink-3">
            匹配影视条目
          </div>
          <button
            v-for="item in mediaResults"
            :key="item.Id"
            type="button"
            @click="handleSelectMedia(item)"
            class="w-full flex items-center justify-between gap-3 px-3 py-2.5 rounded-xl text-left hover:bg-[var(--rx-primary-soft)] transition-colors cursor-pointer group"
          >
            <div class="flex items-center gap-2.5 min-w-0">
              <Film class="w-4 h-4 rx-primary-text shrink-0" aria-hidden="true" />
              <div class="min-w-0">
                <div class="text-xs font-semibold rx-ink truncate">
                  {{ item.Name }}
                </div>
                <div class="text-[11px] rx-ink-3 font-mono truncate">
                  {{ item.ContentType === 'unidentified' ? '本地视频' : item.Number }} · {{ item.MediaSourceCount }} 个版本
                </div>
              </div>
            </div>
            <ArrowRight class="w-3.5 h-3.5 rx-ink-3 group-hover:text-[var(--rx-primary)] shrink-0" aria-hidden="true" />
          </button>
        </div>

        <!-- Module pages -->
        <div v-if="filteredPages.length" class="space-y-1">
          <div class="px-2.5 text-[10px] font-bold uppercase tracking-wider rx-ink-3">
            功能页面直达
          </div>
          <button
            v-for="page in filteredPages"
            :key="page.key"
            type="button"
            @click="handleSelectTab(page.key)"
            class="w-full flex items-center justify-between gap-3 px-3 py-2 rounded-xl text-left hover:bg-[var(--rx-primary-soft)] transition-colors cursor-pointer group"
          >
            <div class="flex items-center gap-2.5 min-w-0">
              <component :is="page.icon" class="w-4 h-4 rx-ink-3 group-hover:text-[var(--rx-primary)] shrink-0" aria-hidden="true" />
              <span class="text-xs font-semibold rx-ink truncate">{{ page.label }}</span>
            </div>
            <span class="rx-badge text-[10px]">{{ page.groupTitle }}</span>
          </button>
        </div>

        <div aria-live="polite" class="space-y-1">
          <div v-if="searchingMedia" class="px-2.5 py-2 text-xs rx-ink-3 flex items-center gap-2">
            <Loader2 class="w-3.5 h-3.5 rx-primary-text animate-spin shrink-0" aria-hidden="true" />
            <span>正在检索「{{ query.trim() }}」相关影视条目…</span>
          </div>
          <div
            v-else-if="searchError"
            class="rx-well px-3 py-2.5 flex items-center justify-between gap-3 text-xs"
          >
            <span class="rx-danger-text truncate">影视搜索失败：{{ searchError }}</span>
            <button
              type="button"
              @click="runMediaSearch(query.trim())"
              class="rx-btn rx-btn-soft px-2.5 py-1 text-[11px] shrink-0"
            >
              重试
            </button>
          </div>
          <div
            v-else-if="!filteredPages.length && !mediaResults.length"
            class="py-8 text-center text-xs rx-ink-3"
          >
            未找到与「{{ query }}」匹配的页面或影视条目
          </div>
        </div>
      </div>
    </div>
  </div>
</template>
