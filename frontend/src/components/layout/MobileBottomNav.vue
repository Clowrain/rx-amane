<script setup>
import { computed } from 'vue'
import { LayoutDashboard, Film, ListTodo, SlidersHorizontal, Menu } from 'lucide-vue-next'

const props = defineProps({
  activeTab: { type: String, required: true },
  menuOpen: { type: Boolean, default: false }
})

const emit = defineEmits(['switch-tab', 'open-menu'])

const shortcuts = [
  { key: 'overview', label: '总览', icon: LayoutDashboard },
  { key: 'poster', label: '海报', icon: Film },
  { key: 'tasks', label: '任务', icon: ListTodo },
  { key: 'sync', label: "待确认", icon: SlidersHorizontal }
]

const shortcutKeys = new Set(shortcuts.map((s) => s.key))
const isMoreActive = computed(() => props.menuOpen || !shortcutKeys.has(props.activeTab))
</script>

<template>
  <!-- 方案 A: MP-V3 4+1 分离式悬浮液态玻璃导航 -->
  <nav
    aria-label="移动端快捷导航"
    class="lg:hidden fixed bottom-0 inset-x-0 z-30 px-3 pt-2 pb-[max(0.75rem,env(safe-area-inset-bottom))] pointer-events-none"
  >
    <div class="max-w-md mx-auto flex items-center gap-2.5 pointer-events-auto">
      <!-- 左侧 4 栏悬浮胶囊 -->
      <div class="rx-mobile-capsule flex-1 grid grid-cols-4 gap-1 p-1.5 rounded-full">
        <button
          v-for="item in shortcuts"
          :key="item.key"
          type="button"
          @click="emit('switch-tab', item.key)"
          :aria-current="activeTab === item.key && !menuOpen ? 'page' : undefined"
          class="rx-mobile-tab cursor-pointer active:scale-95"
          :class="{ 'rx-mobile-tab-active': activeTab === item.key && !menuOpen }"
        >
          <component
            :is="item.icon"
            class="w-[18px] h-[18px] shrink-0"
            :stroke-width="activeTab === item.key && !menuOpen ? 2.2 : 1.85"
            aria-hidden="true"
          />
          <span class="truncate max-w-full leading-none">{{ item.label }}</span>
        </button>
      </div>

      <!-- 右侧独立 +1 圆形菜单按钮 -->
      <button
        type="button"
        @click="emit('open-menu')"
        :aria-expanded="menuOpen"
        aria-label="展开更多菜单"
        class="rx-mobile-capsule w-[54px] h-[54px] rounded-full flex items-center justify-center shrink-0 cursor-pointer active:scale-95 transition-colors"
        :class="isMoreActive ? 'text-[var(--rx-primary)] border-[var(--rx-primary-border)]' : 'rx-ink'"
      >
        <Menu class="w-5 h-5" :stroke-width="isMoreActive ? 2.2 : 1.9" aria-hidden="true" />
      </button>
    </div>
  </nav>
</template>
