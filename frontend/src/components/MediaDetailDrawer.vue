<script setup>
import { ref, computed, onMounted, onBeforeUnmount, nextTick } from 'vue'
import { X, Layers, Play, Loader2, RefreshCw, Lock, Unlock, Subtitles, Edit3, Heart, Plus, Tag } from 'lucide-vue-next'
import { adminApi, request } from '../api/admin'
import { useToast } from '../composables/useToast'
import { playbackTime } from '../utils/playback'

const props = defineProps({ mediaId: String, resumeSourceId: String })
const emit = defineEmits(['close', 'progress'])
const toast = useToast()
const media = ref(null)
const video = ref(null)
const active = ref(null)
const loading = ref(false)
const busyAction = ref(false)
const renumberInput = ref('')
const showRenumber = ref(false)
const conflictWork = ref(null)
const editingField = ref(null)
const editValue = ref('')
const subSearchingId = ref(null)
const subResults = ref({})
const subBindingId = ref(null)
const drawerHoverPreview = ref(false)
const customTagInput = ref('')
const existingTags = ref([])
const drawerRef = ref(null)
let prevFocusedEl = null

const fieldLabels = {
  title: '展示标题',
  original_title: '原题',
  studio: '片商',
  series: '系列',
  release: '发行日期'
}

const contentTypeLabels = {
  censored: '有码',
  uncensored: '无码',
  unidentified: '本地视频'
}

function fieldLabel(name) {
  return fieldLabels[name] || name
}

function contentTypeLabel(ct) {
  return contentTypeLabels[ct] || '未分类'
}

const primaryImage = computed(() => {
  const imgs = media.value?.Images || []
  return ['poster', 'thumb', 'preview_still'].map(k => imgs.find(i => i.kind === k)).find(Boolean) || null
})
const previewImage = computed(() => (media.value?.Images || []).find(i => i.kind === 'preview') || null)
const suggestedTags = computed(() => {
  const current = new Set((media.value?.CustomTags || []).map(t => t.toLowerCase()))
  return existingTags.value.filter(t => !current.has(t.name.toLowerCase())).slice(0, 10)
})

const subtitles = computed(() => active.value?.source.MediaStreams.filter(s => s.Type === 'Subtitle') || [])
let lastReport = 0
const controller = new AbortController()

function fileSize(bytes) {
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB']
  let index = 0
  while (bytes >= 1024 && index < units.length - 1) {
    bytes /= 1024
    index++
  }
  return bytes.toLocaleString(undefined, { maximumFractionDigits: 2 }) + ' ' + units[index]
}

async function loadDetail() {
  const [detail, tagsRes] = await Promise.all([
    adminApi.workDetail(props.mediaId, { signal: controller.signal }),
    adminApi.listTags().catch(() => ({ tags: [] }))
  ])
  media.value = detail
  existingTags.value = tagsRes.tags || []
  renumberInput.value = media.value.Number || ''
}

async function toggleFavorite() {
  if (!media.value) return
  try {
    const res = await adminApi.toggleFavorite(media.value.Id)
    media.value.IsFavorite = res.is_favorite
  } catch (e) {
    toast.error(e.message)
  }
}

async function addCustomTag(rawName = customTagInput.value) {
  const name = rawName.trim()
  if (!name || !media.value) return
  try {
    const res = await adminApi.updateCustomTags(media.value.Id, { add: name })
    media.value.CustomTags = res.tags
    customTagInput.value = ''
    adminApi.listTags().then(r => { existingTags.value = r.tags || [] }).catch(() => {})
  } catch (e) {
    toast.error(e.message)
  }
}

async function removeCustomTag(name) {
  if (!media.value) return
  try {
    const res = await adminApi.updateCustomTags(media.value.Id, { remove: name })
    media.value.CustomTags = res.tags
    adminApi.listTags().then(r => { existingTags.value = r.tags || [] }).catch(() => {})
  } catch (e) {
    toast.error(e.message)
  }
}

function handleDrawerKeydown(e) {
  if (e.key === 'Escape') {
    e.stopPropagation()
    if (editingField.value) {
      editingField.value = null
    } else if (showRenumber.value) {
      showRenumber.value = false
    } else {
      emit('close')
    }
    return
  }
  if (e.key !== 'Tab' || !drawerRef.value) return
  const focusables = Array.from(
    drawerRef.value.querySelectorAll(
      'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])'
    )
  ).filter(el => el.offsetParent !== null)
  if (!focusables.length) return
  const first = focusables[0]
  const last = focusables[focusables.length - 1]
  if (e.shiftKey) {
    if (document.activeElement === first || !drawerRef.value.contains(document.activeElement)) {
      e.preventDefault()
      last.focus()
    }
  } else if (document.activeElement === last || !drawerRef.value.contains(document.activeElement)) {
    e.preventDefault()
    first.focus()
  }
}

onMounted(async () => {
  prevFocusedEl = document.activeElement instanceof HTMLElement ? document.activeElement : null
  nextTick(() => drawerRef.value?.focus())
  try {
    await loadDetail()
    if (props.resumeSourceId) {
      const part = media.value.Parts.find(p => p.Id === props.resumeSourceId)
      if (part) await play(part)
      else toast.warn('上次播放的片源已不可用，请重新选择')
    }
  } catch (error) {
    if (controller.signal.aborted) return
    toast.error(error.message)
    emit('close')
  }
})

function report(event) {
  const player = video.value
  const playing = active.value
  if (!playing?.ready || !Number.isFinite(player?.duration)) return
  lastReport = Date.now()
  const position = Math.round(player.currentTime * 1e7)
  const duration = Math.round(player.duration * 1e7)
  if (event === 'Stopped' && playing.stoppedAt === position) return
  playing.stoppedAt = event === 'Stopped' ? position : null
  const saved = request('/Sessions/Playing/' + event, {
    ItemId: props.mediaId, MediaSourceId: playing.part.Id, PlaySessionId: playing.session,
    PositionTicks: position, RunTimeTicks: duration, IsPaused: Boolean(player.paused)
  }, { keepalive: true })
  if (event !== 'Stopped') {
    saved.catch(error => toast.error(error.message))
    return
  }
  emit('progress', saved)
  saved.then(async () => {
    if (controller.signal.aborted) return
    const part = await request('/Items/' + playing.part.Id, undefined, { signal: controller.signal })
    playing.part.UserData = part.UserData
  }, () => { playing.stoppedAt = null }).catch(error => {
    if (!controller.signal.aborted) toast.error(error.message)
  })
}

function stop() {
  report('Stopped')
  active.value = null
  video.value?.pause()
}

function resume() {
  video.value.currentTime = active.value.source.UserData.PlaybackPositionTicks / 1e7
  active.value.ready = true
  lastReport = Date.now()
}

async function play(part) {
  stop()
  loading.value = true
  try {
    const info = await request('/Items/' + props.mediaId + '/PlaybackInfo',
      { MediaSourceId: part.Id }, { signal: controller.signal })
    active.value = { source: info.MediaSources[0], part, session: info.PlaySessionId, ready: false }
    await nextTick()
    video.value.scrollIntoView({ block: 'nearest' })
    await video.value.play()
  } catch (error) {
    if (!controller.signal.aborted) toast.error(error.message)
  } finally {
    loading.value = false
  }
}

async function triggerScrape(kind) {
  busyAction.value = true
  try {
    await adminApi.triggerScrape(props.mediaId, kind)
    toast.success(kind === 'force' ? '已提交强制重刮' : '已提交重新聚合')
    setTimeout(loadDetail, 1200)
  } catch (e) {
    toast.error(e.message)
  } finally {
    busyAction.value = false
  }
}

function fieldInfo(name) {
  return (media.value?.Fields || []).find(f => f.field === name)
}

function currentFieldValue(name) {
  if (!media.value) return ''
  switch (name) {
    case 'title': return media.value.Name || ''
    case 'original_title': return media.value.OriginalTitle || ''
    case 'plot': return media.value.Overview || ''
    case 'release': return media.value.ReleaseDate || ''
    case 'studio': return media.value.Studio || ''
    case 'series': return media.value.Series || ''
    default: return ''
  }
}

async function toggleLock(name) {
  const info = fieldInfo(name)
  const locked = !(info?.locked)
  try {
    await adminApi.updateFieldLock(props.mediaId, {
      field: name,
      locked,
      value: locked ? currentFieldValue(name) : null
    })
    toast.success((locked ? '已锁定 ' : '已解锁 ') + fieldLabel(name))
    setTimeout(loadDetail, 600)
  } catch (e) {
    toast.error(e.message)
  }
}

function startEditField(name) {
  editingField.value = name
  editValue.value = currentFieldValue(name)
}

async function saveEditField() {
  if (!editingField.value) return
  try {
    await adminApi.updateFieldLock(props.mediaId, {
      field: editingField.value,
      locked: true,
      value: editValue.value
    })
    toast.success('已保存并锁定字段')
    editingField.value = null
    setTimeout(loadDetail, 600)
  } catch (e) {
    toast.error(e.message)
  }
}

async function submitRenumber(merge = false) {
  if (!renumberInput.value.trim()) return
  busyAction.value = true
  try {
    const res = await adminApi.renumberWork(props.mediaId, { number: renumberInput.value.trim(), merge })
    toast.success(res.merged ? '已合并到目标作品' : '已改号并触发重刮')
    conflictWork.value = null
    showRenumber.value = false
    if (res.merged && res.work_id) {
      emit('close')
    } else {
      setTimeout(loadDetail, 800)
    }
  } catch (e) {
    if (e.status === 409 && e.data?.conflict_work_id) {
      conflictWork.value = e.data
    } else {
      toast.error(e.message)
    }
  } finally {
    busyAction.value = false
  }
}

async function searchSubs(part) {
  subSearchingId.value = part.FileId
  try {
    const res = await adminApi.searchSubtitles(part.FileId)
    subResults.value[part.FileId] = res.candidates || []
  } catch (e) {
    toast.error(e.message)
  } finally {
    subSearchingId.value = null
  }
}

async function bindSub(part, cand) {
  subBindingId.value = cand.id
  try {
    await adminApi.bindSubtitle(part.FileId, cand.id)
    toast.success('已缓存并绑定字幕')
    await loadDetail()
  } catch (e) {
    toast.error(e.message)
  } finally {
    subBindingId.value = null
  }
}

window.addEventListener('pagehide', stop)
onBeforeUnmount(() => {
  controller.abort()
  window.removeEventListener('pagehide', stop)
  stop()
  if (prevFocusedEl && prevFocusedEl.isConnected) prevFocusedEl.focus()
})
</script>

<template>
  <div
    v-if="mediaId"
    role="dialog"
    aria-modal="true"
    aria-labelledby="drawer-media-title"
    class="rx-overlay fixed inset-0 z-50 flex justify-end"
    @keydown="handleDrawerKeydown"
  >
    <div @click="$emit('close')" class="flex-1"></div>
    <div ref="drawerRef" tabindex="-1" class="rx-drawer w-full max-w-3xl sm:border-l h-full flex flex-col overscroll-contain outline-none">
      <div class="px-4 sm:px-6 pt-[max(0.875rem,env(safe-area-inset-top))] pb-3.5 sm:py-4 border-b border-[var(--rx-border)] flex flex-col sm:flex-row sm:items-center justify-between gap-3 bg-[var(--rx-topbar-bg)] backdrop-blur-md shrink-0">
        <div class="flex items-center justify-between gap-2 min-w-0">
          <div class="flex flex-wrap items-center gap-2 min-w-0">
            <h2 id="drawer-media-title" class="text-base sm:text-lg font-bold rx-ink truncate">{{ media?.Name || '影视详情与版本选择' }}</h2>
            <span v-if="media" class="rx-badge-primary text-[11px] rounded-md px-2 py-0.5 font-mono">{{ media.Number }}</span>
            <span v-if="media" class="text-[11px] rounded-md px-2 py-0.5 bg-[var(--rx-surface-well)] rx-ink-3">{{ contentTypeLabel(media.ContentType) }}</span>
          </div>
          <button type="button" @click="emit('close')" aria-label="关闭详情抽屉" class="rx-icon-btn w-9 h-9 sm:hidden"><X class="w-4 h-4" aria-hidden="true" /></button>
        </div>
        <div class="flex items-center gap-2">
          <button
            v-if="media"
            @click="toggleFavorite"
            class="rx-btn px-3 py-2 text-xs"
            :class="media.IsFavorite ? 'bg-rose-600 text-white border-rose-500' : ''"
          >
            <Heart class="w-3.5 h-3.5" :class="{ 'fill-current': media.IsFavorite }" />{{ media.IsFavorite ? '已收藏' : '收藏' }}
          </button>
          <button @click="emit('close')" class="rx-btn hidden sm:inline-flex px-3 py-2 text-xs"><X class="w-4 h-4" />关闭</button>
        </div>
      </div>
      <div v-if="media" class="flex-1 overflow-y-auto overscroll-contain p-4 sm:p-6 space-y-5">
        <section v-if="active" class="space-y-2">
          <h3 class="text-sm font-semibold rx-ink">{{ active.part.Name }}</h3>
          <video ref="video" :key="active.session" class="w-full max-h-[50vh] rounded-xl bg-black" controls playsinline
            :src="active.source.DirectStreamUrl" @loadedmetadata="resume" @play="report('Progress')"
            @timeupdate="Date.now() - lastReport > 10000 && report('Progress')" @pause="report('Stopped')" @ended="report('Stopped')">
            <track v-for="sub in subtitles" :key="sub.Index" kind="subtitles" :label="sub.DisplayTitle"
              :src="sub.DeliveryUrl.replace('Stream.' + sub.Codec + '?', 'Stream.vtt?')" :default="sub.IsDefault" />
          </video>
        </section>

        <!-- 刮削元数据与字段锁操作区 -->
        <section class="rx-card p-4 space-y-3">
          <div class="flex flex-wrap items-start gap-4">
            <div
              v-if="primaryImage || previewImage"
              class="relative w-24 aspect-[2/3] rounded-xl border border-[var(--rx-border)] overflow-hidden shrink-0 bg-slate-950"
              @mouseenter="drawerHoverPreview = true"
              @mouseleave="drawerHoverPreview = false"
            >
              <img
                v-if="primaryImage"
                :src="adminApi.imageUrl(media.Id, 'Primary', primaryImage.revision)"
                :alt="media.Name"
                class="w-full h-full object-cover"
              />
              <img
                v-if="previewImage && (drawerHoverPreview || !primaryImage)"
                :src="adminApi.imageUrl(media.Id, 'Preview', previewImage.revision, 'gif')"
                :alt="media.Name + ' 预览'"
                class="w-full h-full object-cover absolute inset-0"
              />
            </div>
            <div class="flex-1 min-w-48 space-y-2 text-xs">
              <div class="flex flex-wrap gap-2">
                <button @click="triggerScrape('force')" :disabled="busyAction" class="rx-btn rx-btn-primary px-3 py-1.5 text-xs">
                  <RefreshCw class="w-3.5 h-3.5" />强制重刮
                </button>
                <button @click="triggerScrape('aggregate')" :disabled="busyAction" class="rx-btn px-3 py-1.5 text-xs">
                  仅重新聚合
                </button>
                <button @click="showRenumber = !showRenumber" class="rx-btn px-3 py-1.5 text-xs">
                  <Edit3 class="w-3.5 h-3.5" />改号
                </button>
              </div>
              <div v-if="showRenumber" class="rx-well p-3 rounded-xl space-y-2">
                <div class="flex gap-2">
                  <input v-model.trim="renumberInput" aria-label="输入新番号" class="rx-input flex-1 px-2.5 py-1.5 text-base sm:text-xs font-mono" placeholder="输入新番号" />
                  <button type="button" @click="submitRenumber(false)" :disabled="busyAction" class="rx-btn rx-btn-primary px-3 py-1.5 text-xs">确认改号</button>
                </div>
                <div v-if="conflictWork" class="text-[11px] rx-warn-text space-y-1.5">
                  <p>{{ conflictWork.message }}</p>
                  <button type="button" @click="submitRenumber(true)" class="rx-btn rx-btn-soft px-2.5 py-1 text-xs">确认合并版本</button>
                </div>
              </div>
              <div v-for="fname in ['title', 'original_title', 'studio', 'series', 'release']" :key="fname" class="flex items-center justify-between gap-2 py-1 border-b border-[var(--rx-border)]/50">
                <div class="min-w-0 flex-1">
                  <span class="rx-ink-3 mr-2">{{ fieldLabel(fname) }}:</span>
                  <span v-if="editingField !== fname" class="rx-ink break-all">
                    <template v-if="currentFieldValue(fname)">{{ currentFieldValue(fname) }}</template>
                    <span v-else class="rx-ink-3">暂无</span>
                  </span>
                  <span v-else class="inline-flex flex-wrap gap-1.5 items-center">
                    <input v-model="editValue" :aria-label="'编辑' + fieldLabel(fname)" class="rx-input px-2 py-1 text-base sm:text-xs" @keyup.enter="saveEditField" />
                    <button type="button" @click="saveEditField" class="rx-btn rx-btn-primary px-2.5 py-1 text-[11px]">保存</button>
                    <button type="button" @click="editingField = null" class="rx-btn px-2.5 py-1 text-[11px]">取消</button>
                  </span>
                </div>
                <div class="flex items-center gap-1.5 shrink-0">
                  <span v-if="fieldInfo(fname)?.sources?.length" class="text-[10px] font-mono rx-ink-3">{{ fieldInfo(fname).sources.join(', ') }}</span>
                  <button type="button" @click="startEditField(fname)" :aria-label="'编辑' + fieldLabel(fname)" :title="'编辑并锁定' + fieldLabel(fname)" class="rx-icon-btn w-8 h-8">
                    <Edit3 class="w-3.5 h-3.5" aria-hidden="true" />
                  </button>
                  <button type="button" @click="toggleLock(fname)" :aria-label="(fieldInfo(fname)?.locked ? '解锁' : '锁定') + fieldLabel(fname)" :aria-pressed="Boolean(fieldInfo(fname)?.locked)" :title="fieldInfo(fname)?.locked ? '已锁定，点击解锁' : '点击锁定'" class="rx-icon-btn w-8 h-8">
                    <Lock v-if="fieldInfo(fname)?.locked" class="w-3.5 h-3.5 rx-primary-text" aria-hidden="true" />
                    <Unlock v-else class="w-3.5 h-3.5 rx-ink-3" aria-hidden="true" />
                  </button>
                </div>
              </div>
              <div v-if="media.Overview" class="pt-1 text-xs rx-ink-2 leading-relaxed whitespace-pre-line">{{ media.Overview }}</div>
              <div v-if="media.Actors?.length" class="flex flex-wrap gap-1.5 pt-1">
                <span v-for="a in media.Actors" :key="a.name" class="px-2 py-0.5 rounded-md text-[11px] bg-[var(--rx-surface-well)] rx-ink-2">{{ a.name }}</span>
              </div>
              <div v-if="media.Tags?.length" class="flex flex-wrap gap-1.5 pt-1">
                <span v-for="t in media.Tags" :key="t" class="px-2 py-0.5 rounded-md text-[10px] border border-[var(--rx-border)] rx-ink-3">{{ t }}</span>
              </div>
              <div class="pt-2 mt-2 border-t border-[var(--rx-border)]/70 space-y-2">
                <div class="flex items-center gap-1.5 text-[11px] font-semibold rx-ink-2">
                  <Tag class="w-3.5 h-3.5 rx-primary-text" />个人标签（不随刮削覆盖）
                </div>
                <div class="flex flex-wrap gap-1.5">
                  <span
                    v-for="tag in (media.CustomTags || [])"
                    :key="tag"
                    class="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-[11px] bg-[var(--rx-primary-soft)] text-[var(--rx-primary)] border border-[var(--rx-primary-border)]"
                  >
                    <span>#{{ tag }}</span>
                    <button type="button" @click="removeCustomTag(tag)" aria-label="移除标签" class="hover:text-rose-400 cursor-pointer"><X class="w-3 h-3" /></button>
                  </span>
                </div>
                <div class="flex gap-1.5">
                  <input
                    v-model.trim="customTagInput"
                    aria-label="添加个人标签"
                    placeholder="添加个人标签，回车保存…"
                    class="rx-input px-2.5 py-1.5 text-base sm:text-xs flex-1 max-w-60"
                    @keyup.enter="addCustomTag()"
                  />
                  <button type="button" @click="addCustomTag()" :disabled="!customTagInput" class="rx-btn rx-btn-soft px-2.5 py-1 text-xs">
                    <Plus class="w-3.5 h-3.5" />添加
                  </button>
                </div>
                <div v-if="suggestedTags.length" class="flex flex-wrap items-center gap-1 text-[10px] rx-ink-3">
                  <span>快速添加:</span>
                  <button
                    v-for="t in suggestedTags"
                    :key="t.id"
                    type="button"
                    @click="addCustomTag(t.name)"
                    class="px-1.5 py-0.5 rounded bg-[var(--rx-surface-well)] border border-[var(--rx-border)] hover:border-[var(--rx-primary-border)] rx-ink-2 cursor-pointer"
                  >
                    + {{ t.name }}
                  </button>
                </div>
              </div>
            </div>
          </div>
        </section>

        <h3 class="flex items-center gap-2 text-sm font-bold rx-ink">
          <Layers class="w-4 h-4 rx-primary-text" />版本与分段
          <Loader2 v-if="loading" class="animate-spin w-4 h-4" />
        </h3>
        <article v-for="part in media.Parts" :key="part.Id" class="rx-card p-4 space-y-3">
          <div class="flex items-center justify-between gap-3 flex-wrap">
            <div class="space-y-1">
              <h4 class="text-sm font-semibold rx-ink">{{ part.Name }}</h4>
              <p class="text-xs font-mono rx-ink-3">
                {{ part.Container.toUpperCase() }}
                <span v-if="part.Definition"> · {{ part.Definition }}</span>
                <span v-if="part.Size"> · {{ fileSize(part.Size) }}</span>
                · {{ part.Subtitles?.length || 0 }} 条外挂字幕
                <span v-if="part.UserData.Played"> · 已看</span>
              </p>
            </div>
            <div class="flex items-center gap-2">
              <button @click="searchSubs(part)" :disabled="subSearchingId === part.FileId" class="rx-btn px-3 py-2 text-xs">
                <Subtitles class="w-3.5 h-3.5" />{{ subSearchingId === part.FileId ? '检索中…' : '搜索在线字幕' }}
              </button>
              <button @click="play(part)" :disabled="loading || active?.part.Id === part.Id" class="rx-btn rx-btn-primary px-3 py-2 text-xs">
                <Play class="w-3.5 h-3.5" />{{ active?.part.Id === part.Id ? '当前片源' : part.UserData.PlaybackPositionTicks ? '续播 ' + playbackTime(part.UserData.PlaybackPositionTicks) : '播放' }}
              </button>
            </div>
          </div>
          <div v-if="part.Subtitles?.length" class="flex flex-wrap gap-1.5 text-[11px]">
            <span v-for="s in part.Subtitles" :key="s.id" class="px-2 py-0.5 rounded-md bg-[var(--rx-surface-well)] border border-[var(--rx-border)] rx-ink-2">
              [{{ s.source }}] {{ s.language }} · {{ s.format }}
            </span>
          </div>
          <div v-if="subResults[part.FileId]" class="rx-well p-3 rounded-xl space-y-2 text-xs">
            <div v-if="!subResults[part.FileId].length" class="rx-ink-3">未找到匹配的在线中文字幕</div>
            <div v-for="cand in subResults[part.FileId]" :key="cand.id" class="flex items-center justify-between gap-2 py-1 border-b border-[var(--rx-border)]/50 last:border-0">
              <div class="min-w-0">
                <span class="font-mono rx-primary-text mr-1.5">[{{ cand.source }}]</span>
                <span class="rx-ink truncate">{{ cand.title }}</span>
                <span class="rx-ink-3 ml-1.5">{{ cand.language }} · {{ cand.format }}<template v-if="cand.part"> · 第{{ cand.part }}段</template><template v-if="cand.duration_diff_sec !== null"> · 时长差 {{ cand.duration_diff_sec }}s</template></span>
              </div>
              <button @click="bindSub(part, cand)" :disabled="subBindingId === cand.id" class="rx-btn rx-btn-soft px-2.5 py-1 text-[11px] shrink-0">绑定</button>
            </div>
          </div>
          <p class="rx-well p-2.5 font-mono break-all text-[11px] rx-ink-2">{{ part.Path }}</p>
        </article>
      </div>
      <Loader2 v-else class="m-auto w-6 h-6 rx-primary-text animate-spin" />
    </div>
  </div>
</template>
