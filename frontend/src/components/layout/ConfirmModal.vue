<script setup>
import { ref, watch, nextTick, onBeforeUnmount } from 'vue'
import { AlertTriangle, Info } from 'lucide-vue-next'
import { confirmState, resolveConfirm } from '../../composables/useToast'

const cancelBtnRef = ref(null)
let prevFocus = null

function handleKeydown(e) {
  if (e.key === 'Escape' && confirmState.visible) {
    e.stopPropagation()
    resolveConfirm(false)
  }
}

watch(
  () => confirmState.visible,
  (visible) => {
    if (visible) {
      prevFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null
      window.addEventListener('keydown', handleKeydown, true)
      nextTick(() => cancelBtnRef.value?.focus())
    } else {
      window.removeEventListener('keydown', handleKeydown, true)
      if (prevFocus && prevFocus.isConnected) prevFocus.focus()
      prevFocus = null
    }
  }
)

onBeforeUnmount(() => {
  window.removeEventListener('keydown', handleKeydown, true)
})
</script>

<template>
  <div
    v-if="confirmState.visible"
    role="dialog"
    aria-modal="true"
    aria-labelledby="confirm-dialog-title"
    class="rx-overlay fixed inset-0 flex items-center justify-center z-50 p-4"
    @click.self="resolveConfirm(false)"
  >
    <div class="rx-modal p-6 rounded-[20px] max-w-md w-full space-y-4">
      <div class="flex items-start gap-3.5">
        <div
          class="w-10 h-10 rounded-xl flex items-center justify-center shrink-0 border"
          :class="
            confirmState.danger
              ? 'bg-[var(--rx-danger-soft)] text-[var(--rx-danger)] border-[var(--rx-danger-border)]'
              : 'bg-[var(--rx-primary-soft)] text-[var(--rx-primary)] border-[var(--rx-primary-border)]'
          "
        >
          <AlertTriangle v-if="confirmState.danger" class="w-5 h-5" aria-hidden="true" />
          <Info v-else class="w-5 h-5" aria-hidden="true" />
        </div>
        <div class="space-y-1 min-w-0">
          <h2 id="confirm-dialog-title" class="text-base font-bold rx-ink">{{ confirmState.title }}</h2>
          <p class="text-sm rx-ink-2 leading-relaxed">{{ confirmState.message }}</p>
        </div>
      </div>
      <div class="flex justify-end gap-2.5 pt-2">
        <button
          ref="cancelBtnRef"
          type="button"
          @click="resolveConfirm(false)"
          class="rx-btn px-4 py-2 text-xs"
        >
          {{ confirmState.cancelText }}
        </button>
        <button
          type="button"
          @click="resolveConfirm(true)"
          class="rx-btn px-4 py-2 text-xs font-semibold"
          :class="confirmState.danger ? 'rx-btn-danger-solid' : 'rx-btn-primary'"
        >
          {{ confirmState.confirmText }}
        </button>
      </div>
    </div>
  </div>
</template>
