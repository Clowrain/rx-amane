<script setup>
import { ref, onMounted } from 'vue'
import { Link2, X } from 'lucide-vue-next'
import { request } from '../../api/admin'
import { useToast } from '../../composables/useToast'

const props = defineProps({ file: Object })
const emit = defineEmits(['close', 'bound'])
const number = ref(props.file?.candidates?.[0] || '')
const version = ref(props.file?.definition || '默认')
const part = ref(props.file?.detected_part || 1)
const expectedParts = ref('')
const input = ref(null)
const busy = ref(false)
const error = ref('')
const toast = useToast()
onMounted(() => input.value.focus())

async function bind() {
  busy.value = true
  error.value = ''
  try {
    await request('/api/admin/files/' + props.file.id + '/bind', {
      number: number.value, version: version.value, part: part.value, expected_parts: expectedParts.value || null
    })
    toast.success('已绑定 ' + number.value)
    emit('bound')
    emit('close')
  } catch (e) {
    error.value = e.message
  } finally {
    busy.value = false
  }
}
</script>
<template>
  <div class="rx-overlay fixed inset-0 flex items-center justify-center z-50 p-4" role="dialog" aria-modal="true"
    aria-labelledby="bind-modal-title" @click.self="emit('close')" @keydown.esc="emit('close')">
    <div class="rx-modal rounded-2xl w-full max-w-xl max-h-[92dvh] overflow-y-auto">
      <div class="px-5 py-4 border-b border-[var(--rx-border)] flex items-start justify-between gap-3">
        <div class="min-w-0">
          <h3 id="bind-modal-title" class="text-base font-bold rx-ink flex items-center gap-2">
            <Link2 class="w-4 h-4 rx-primary-text" />手动绑定作品
          </h3>
          <p class="text-xs font-mono rx-ink-3 break-all mt-1">{{ file.path }}</p>
          <p v-if="file.reason" class="text-xs rx-warn-text mt-1">待确认原因：{{ file.reason }}</p>
          <div v-if="file.candidates?.length" class="flex flex-wrap gap-1.5 mt-2">
            <button
              v-for="cand in file.candidates"
              :key="cand"
              type="button"
              @click="number = cand"
              class="px-2 py-0.5 rounded-md text-[11px] font-mono bg-[var(--rx-surface-well)] border border-[var(--rx-border)] hover:border-[var(--rx-primary-border)]"
            >
              候选：{{ cand }}
            </button>
          </div>
        </div>
        <button aria-label="关闭绑定弹窗" @click="emit('close')" class="rx-icon-btn shrink-0 w-9 h-9"><X class="w-4 h-4" /></button>
      </div>
      <form @submit.prevent="bind" class="p-5 space-y-4 text-xs rx-ink-2">
        <div class="grid grid-cols-2 gap-4">
          <label>番号<input ref="input" v-model.trim="number" required class="rx-input w-full mt-1.5 p-2.5 text-sm" placeholder="ABC-123" /></label>
          <label>版本名<input v-model.trim="version" required class="rx-input w-full mt-1.5 p-2.5 text-sm" placeholder="如 4K" /></label>
          <label>段号<input v-model.number="part" type="number" min="1" required class="rx-input w-full mt-1.5 p-2.5 text-sm" /></label>
          <label>总段数<input v-model.number="expectedParts" type="number" :min="part" placeholder="可选" class="rx-input w-full mt-1.5 p-2.5 text-sm" /></label>
        </div>
        <p class="rx-ink-3">同一版本的分段使用相同版本名，段号从 1 开始。</p>
        <p v-if="error" role="alert" class="rx-danger-text">{{ error }}</p>
        <div class="flex justify-end gap-2">
          <button type="button" @click="emit('close')" class="rx-btn px-4 py-2">取消</button>
          <button :disabled="busy || !number || !version" class="rx-btn rx-btn-primary px-4 py-2">确认绑定</button>
        </div>
      </form>
    </div>
  </div>
</template>
