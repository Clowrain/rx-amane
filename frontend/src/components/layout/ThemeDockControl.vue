<script setup>
import { ref, computed, watch, onMounted, onBeforeUnmount } from 'vue'
import { Monitor, Moon, Sun, RotateCcw } from 'lucide-vue-next'
import {
  useTheme,
  hexToHsv,
  hsvToHex,
  hslToHex,
  normalizeHex
} from '../../composables/useTheme'

const props = defineProps({
  /** 'top' opens popover above the bar (sidebar bottom-left); 'bottom' opens below (login top-right) */
  placement: { type: String, default: 'top' },
  /** Compact mode hides the text label next to the orb (for login page corner) */
  compact: { type: Boolean, default: false }
})

const {
  themeMode,
  themeModes,
  accentColor,
  quickSwatches,
  defaultAccent,
  setThemeMode,
  previewAccentColor,
  setAccentColor,
  resetAccentColor
} = useTheme()

const open = ref(false)
const rootRef = ref(null)
const triggerRef = ref(null)
const padRef = ref(null)
const hueRef = ref(null)

const initialHsv = hexToHsv(accentColor.value)
const hue = ref(initialHsv.h)
const sat = ref(initialHsv.s)
const val = ref(initialHsv.v)
const hexDraft = ref(accentColor.value.toUpperCase())
let dragging = false

watch(accentColor, (nextHex) => {
  hexDraft.value = nextHex.toUpperCase()
  if (dragging) return
  const next = hexToHsv(nextHex)
  if (next.s > 0 && next.v > 0) hue.value = next.h
  sat.value = next.s
  val.value = next.v
})

const pureHueHex = computed(() => hslToHex(hue.value, 100, 50))
const isDefault = computed(() => normalizeHex(accentColor.value) === defaultAccent)

function applyFromHsv(commit = false) {
  const nextHex = hsvToHex(hue.value, sat.value, val.value)
  if (commit) {
    setAccentColor(nextHex)
  } else {
    previewAccentColor(nextHex)
  }
}

function updatePadFromEvent(e, commit = false) {
  const rect = padRef.value?.getBoundingClientRect()
  if (!rect || rect.width <= 0 || rect.height <= 0) return
  const x = Math.min(1, Math.max(0, (e.clientX - rect.left) / rect.width))
  const y = Math.min(1, Math.max(0, (e.clientY - rect.top) / rect.height))
  sat.value = Math.round(x * 100)
  val.value = Math.round((1 - y) * 100)
  applyFromHsv(commit)
}

function onPadPointerDown(e) {
  dragging = true
  padRef.value?.setPointerCapture?.(e.pointerId)
  updatePadFromEvent(e, false)
}

function onPadPointerMove(e) {
  if (!dragging || !(e.buttons & 1)) return
  updatePadFromEvent(e, false)
}

function onPadPointerUp(e) {
  if (!dragging) return
  updatePadFromEvent(e, true)
  dragging = false
  padRef.value?.releasePointerCapture?.(e.pointerId)
}

function updateHueFromEvent(e, commit = false) {
  const rect = hueRef.value?.getBoundingClientRect()
  if (!rect || rect.width <= 0) return
  const x = Math.min(1, Math.max(0, (e.clientX - rect.left) / rect.width))
  hue.value = Math.round(x * 359)
  // Ensure vivid preview if user drags hue from grayscale
  if (sat.value < 20) sat.value = 78
  if (val.value < 25) val.value = 75
  applyFromHsv(commit)
}

function onHuePointerDown(e) {
  dragging = true
  hueRef.value?.setPointerCapture?.(e.pointerId)
  updateHueFromEvent(e, false)
}

function onHuePointerMove(e) {
  if (!dragging || !(e.buttons & 1)) return
  updateHueFromEvent(e, false)
}

function onHuePointerUp(e) {
  if (!dragging) return
  updateHueFromEvent(e, true)
  dragging = false
  hueRef.value?.releasePointerCapture?.(e.pointerId)
}

function handleHexInput(e) {
  const raw = e.target.value.trim()
  hexDraft.value = raw.toUpperCase()
  if (/^#?[0-9a-fA-F]{6}$/.test(raw)) {
    setAccentColor(raw)
  }
}

function handleHexBlur() {
  hexDraft.value = accentColor.value.toUpperCase()
}

function closePopover(restoreFocus = false) {
  if (!open.value) return
  open.value = false
  if (restoreFocus) {
    triggerRef.value?.focus?.()
  }
}

function handleDocumentPointerDown(e) {
  if (!open.value) return
  if (rootRef.value && !rootRef.value.contains(e.target)) {
    closePopover(false)
  }
}

function handleDocumentKeydown(e) {
  if (open.value && e.key === 'Escape') {
    e.stopPropagation()
    closePopover(true)
  }
}

onMounted(() => {
  document.addEventListener('pointerdown', handleDocumentPointerDown)
  document.addEventListener('keydown', handleDocumentKeydown)
})

onBeforeUnmount(() => {
  document.removeEventListener('pointerdown', handleDocumentPointerDown)
  document.removeEventListener('keydown', handleDocumentKeydown)
})
</script>

<template>
  <div ref="rootRef" class="relative">
    <!-- 单行紧凑外观栏：左侧取色盘触发球 + 右侧自动/深色/浅色三态切换 -->
    <div class="flex items-center justify-between gap-2">
      <button
        ref="triggerRef"
        type="button"
        @click="open = !open"
        :aria-expanded="open"
        aria-haspopup="dialog"
        aria-label="打开主题取色盘"
        title="拖动取色盘实时预览主题色"
        class="inline-flex items-center gap-2 rounded-full border border-[var(--rx-border)] bg-[var(--rx-surface-well)] hover:border-[var(--rx-primary-border)] hover:bg-[var(--rx-hover-wash)] transition-colors cursor-pointer shrink-0"
        :class="compact ? 'p-1.5' : 'pl-1.5 pr-2.5 py-1'"
      >
        <span
          class="w-5 h-5 rounded-full block shrink-0 ring-1 ring-white/25 shadow-sm"
          :style="{ background: 'var(--rx-primary-grad)' }"
        ></span>
        <span v-if="!compact" class="text-[11px] font-semibold rx-ink-2 truncate">主题色</span>
      </button>

      <div
        class="rx-tabs p-0.5 rounded-full gap-0.5 shrink-0"
        role="group"
        aria-label="切换明暗外观模式"
      >
        <button
          v-for="m in themeModes"
          :key="m.key"
          type="button"
          :aria-pressed="themeMode === m.key"
          :aria-label="m.label"
          :title="m.label"
          @click="setThemeMode(m.key)"
          class="rx-tab inline-flex items-center justify-center w-7 h-7 p-0 rounded-full shrink-0"
          :class="themeMode === m.key ? 'rx-tab-active' : 'text-[var(--rx-ink-2)]'"
        >
          <Monitor v-if="m.key === 'system'" class="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
          <Moon v-else-if="m.key === 'dark'" class="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
          <Sun v-else class="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
        </button>
      </div>
    </div>

    <!-- 悬浮液态玻璃取色盘弹层 -->
    <div
      v-if="open"
      role="dialog"
      aria-label="自由主题取色盘"
      class="rx-modal absolute z-50 w-[236px] rounded-[18px] p-3 space-y-2.5"
      :class="placement === 'bottom' ? 'right-0 top-full mt-2' : 'left-0 bottom-full mb-2.5'"
    >
      <div class="flex items-center justify-between gap-2">
        <span class="text-[11px] font-bold rx-ink">自由取色 · 实时预览</span>
        <button
          v-if="!isDefault"
          type="button"
          @click="resetAccentColor"
          class="inline-flex items-center gap-1 text-[10.5px] font-semibold rx-primary-text hover:underline cursor-pointer"
          title="恢复默认翡翠绿"
        >
          <RotateCcw class="w-3 h-3" aria-hidden="true" />
          <span>翡翠绿</span>
        </button>
        <span v-else class="text-[10px] font-mono rx-primary-text font-semibold">默认翡翠绿</span>
      </div>

      <!-- 2D 饱和度 / 明度可拖动色板 -->
      <div
        ref="padRef"
        class="relative h-28 w-full rounded-xl overflow-hidden cursor-crosshair select-none touch-none border border-[var(--rx-border-strong)]"
        :style="{ backgroundColor: pureHueHex }"
        @pointerdown="onPadPointerDown"
        @pointermove="onPadPointerMove"
        @pointerup="onPadPointerUp"
        @pointercancel="onPadPointerUp"
      >
        <div class="absolute inset-0 bg-gradient-to-r from-white to-transparent pointer-events-none"></div>
        <div class="absolute inset-0 bg-gradient-to-t from-black to-transparent pointer-events-none"></div>
        <span
          class="absolute w-3.5 h-3.5 -translate-x-1/2 -translate-y-1/2 rounded-full border-2 border-white shadow-[0_1px_4px_rgba(0,0,0,0.6)] pointer-events-none"
          :style="{
            left: `${sat}%`,
            top: `${100 - val}%`,
            backgroundColor: accentColor
          }"
        ></span>
      </div>

      <!-- 全色谱色相拖动条 -->
      <div
        ref="hueRef"
        class="relative h-3 w-full rounded-full cursor-ew-resize select-none touch-none border border-[var(--rx-border)]"
        style="background: linear-gradient(90deg, #ff0000 0%, #ffff00 17%, #00ff00 33%, #00ffff 50%, #0000ff 67%, #ff00ff 83%, #ff0000 100%);"
        @pointerdown="onHuePointerDown"
        @pointermove="onHuePointerMove"
        @pointerup="onHuePointerUp"
        @pointercancel="onHuePointerUp"
      >
        <span
          class="absolute top-1/2 w-4 h-4 -translate-x-1/2 -translate-y-1/2 rounded-full border-2 border-white shadow-[0_1px_4px_rgba(0,0,0,0.55)] pointer-events-none"
          :style="{
            left: `${(hue / 359) * 100}%`,
            backgroundColor: pureHueHex
          }"
        ></span>
      </div>

      <!-- 快捷预设点 + HEX 色值输入 -->
      <div class="flex items-center justify-between gap-2 pt-0.5">
        <div class="flex items-center gap-1" role="group" aria-label="快捷推荐色">
          <button
            v-for="sw in quickSwatches"
            :key="sw.hex"
            type="button"
            @click="setAccentColor(sw.hex)"
            :title="sw.name"
            :aria-label="`选择${sw.name}`"
            class="w-4 h-4 rounded-full border transition-transform cursor-pointer hover:scale-115"
            :class="
              accentColor.toLowerCase() === sw.hex
                ? 'border-[var(--rx-ink)] scale-110'
                : 'border-white/25'
            "
            :style="{ backgroundColor: sw.hex }"
          ></button>
        </div>

        <input
          type="text"
          :value="hexDraft"
          @input="handleHexInput"
          @blur="handleHexBlur"
          maxlength="7"
          aria-label="十六进制主题色值"
          class="rx-input w-[74px] px-2 py-0.5 text-[11px] font-mono text-center uppercase"
        />
      </div>
    </div>
  </div>
</template>
