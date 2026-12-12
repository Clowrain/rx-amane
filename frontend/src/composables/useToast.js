import { reactive } from 'vue'

export const toastState = reactive({
  items: []
})
let nextId = 1

export function useToast() {
  function push(message, type = 'success', duration = 3200) {
    const id = nextId++
    toastState.items.push({ id, message, type })
    setTimeout(() => {
      const idx = toastState.items.findIndex(t => t.id === id)
      if (idx !== -1) toastState.items.splice(idx, 1)
    }, duration)
  }

  return {
    success: (msg, dur) => push(msg, 'success', dur),
    error: (msg, dur) => push(msg, 'error', dur || 4500),
    info: (msg, dur) => push(msg, 'info', dur),
    warn: (msg, dur) => push(msg, 'warn', dur)
  }
}
