<script setup>
import { CheckCircle2, XCircle, AlertTriangle, Info } from 'lucide-vue-next'
import { toastState } from '../../composables/useToast'
</script>

<template>
  <div
    role="status"
    aria-live="polite"
    class="fixed top-5 right-5 z-50 space-y-2.5 max-w-sm w-[calc(100vw-2.5rem)] sm:w-full pointer-events-none"
  >
    <div
      v-for="t in toastState.items"
      :key="t.id"
      class="rx-modal pointer-events-auto flex items-start gap-3 px-4 py-3 rounded-[14px] border-l-[3px] text-xs sm:text-sm transition-all"
      :style="{
        borderLeftColor:
          t.type === 'success'
            ? 'var(--rx-primary)'
            : t.type === 'error'
              ? 'var(--rx-danger)'
              : t.type === 'warn'
                ? 'var(--rx-warn)'
                : 'var(--rx-accent-2)'
      }"
    >
      <CheckCircle2 v-if="t.type === 'success'" class="w-4 h-4 rx-primary-text shrink-0 mt-0.5" aria-hidden="true" />
      <XCircle v-else-if="t.type === 'error'" class="w-4 h-4 rx-danger-text shrink-0 mt-0.5" aria-hidden="true" />
      <AlertTriangle v-else-if="t.type === 'warn'" class="w-4 h-4 rx-warn-text shrink-0 mt-0.5" aria-hidden="true" />
      <Info v-else class="w-4 h-4 rx-accent-2-text shrink-0 mt-0.5" aria-hidden="true" />
      <div class="flex-1 leading-snug break-all rx-ink">{{ t.message }}</div>
    </div>
  </div>
</template>
