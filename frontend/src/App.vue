<script setup>
import { computed, ref, onMounted, onUnmounted, watch } from 'vue'
import { LayoutDashboard, Film, ListTodo, Settings, Activity, Users, Menu, Search, RefreshCw, LogOut } from 'lucide-vue-next'
import { adminApi, request, getAdminToken, clearAdminToken, setUnauthorizedHandler } from './api/admin'
import { useToast } from './composables/useToast'
import LoginView from './components/LoginView.vue'
import AdminSidebar from './components/layout/AdminSidebar.vue'
import MobileBottomNav from './components/layout/MobileBottomNav.vue'
import CommandPalette from './components/layout/CommandPalette.vue'
import BuildVersionBadge from './components/layout/BuildVersionBadge.vue'
import ToastContainer from './components/layout/ToastContainer.vue'
import ConfirmModal from './components/layout/ConfirmModal.vue'
import OverviewDashboard from './components/OverviewDashboard.vue'
import PosterWallTab from './components/PosterWallTab.vue'
import ActiveSessionsTab from './components/ActiveSessionsTab.vue'
import UsersAndDevicesTab from './components/UsersAndDevicesTab.vue'
import TaskCenterTab from './components/TaskCenterTab.vue'
import SettingsTab from './components/SettingsTab.vue'
import MediaDetailDrawer from './components/MediaDetailDrawer.vue'

const toast = useToast()
const currentUser = ref(null)
const authChecking = ref(true)
const authNotice = ref('')
const activeTab = ref('overview')
const mobileMenuOpen = ref(false)
const commandPaletteOpen = ref(false)
const drawerMediaId = ref(null)
const resumeSourceId = ref(null)
const refreshingOverview = ref(false)
const roots = ref([])
const recent = ref([])
const resumable = ref([])
const total = ref(0)
const activeSessionCount = ref(0)
const revision = ref(0)
let timer

const runningScanCount = computed(() => roots.value.filter(r => r.run?.status === 'running').length)

const navGroups = computed(() => [
  { title: '媒体库', items: [
    { key: 'overview', label: '数据总览', icon: LayoutDashboard, subtitle: '查看媒体库规模、同步进度、继续观看与近期入库' },
    { key: 'poster', label: '海报墙', icon: Film, badge: total.value, title: '媒体库海报墙', subtitle: '浏览封面与个人标签，选源播放或批量整理作品' }
  ] },
  { title: '同步与刮削', items: [
    {
      key: 'tasks',
      label: '任务中心',
      icon: ListTodo,
      badge: runningScanCount.value || undefined,
      badgeActive: runningScanCount.value > 0,
      subtitle: '触发小雅目录同步，查看并重试后台刮削任务'
    },
    { key: 'settings', label: '网络与刮削', icon: Settings, subtitle: '配置分站代理、自定义域名、Cookie 与刮削偏好' }
  ] },
  { title: '播放与安全', items: [
    {
      key: 'sessions',
      label: '实时会话',
      icon: Activity,
      badge: activeSessionCount.value || undefined,
      badgeActive: activeSessionCount.value > 0,
      subtitle: '监控当前活跃播放会话、播放进度与下一段预热状态'
    },
    { key: 'users', label: '用户与设备', icon: Users, subtitle: '管理用户账号与权限，管理客户端已登录设备令牌' }
  ] }
])
const currentTabMeta = computed(() => navGroups.value.flatMap(g => g.items).find(i => i.key === activeTab.value))
watch([currentTabMeta, currentUser], ([tab, user]) => {
  document.title = user ? (tab.title || tab.label) + ' | RX-Amane' : 'RX-Amane · 私人媒体库'
})

function switchTab(tab) {
  activeTab.value = tab
  mobileMenuOpen.value = false
  window.scrollTo(0, 0)
}

function reset() {
  clearTimeout(timer)
  clearAdminToken()
  currentUser.value = drawerMediaId.value = null
  commandPaletteOpen.value = mobileMenuOpen.value = false
  roots.value = []
  recent.value = []
  resumable.value = []
  resumeSourceId.value = null
  total.value = 0
  activeSessionCount.value = 0
  activeTab.value = 'overview'
}

async function fetchOverview() {
  clearTimeout(timer)
  const user = currentUser.value
  refreshingOverview.value = true
  try {
    const [directories, media, resume, sessionsRes] = await Promise.all([
      request('/api/admin/roots'), adminApi.listMedia({ limit: 8 }),
      request('/Users/' + user.Id + '/Items/Resume?Limit=8'),
      adminApi.listActiveSessions().catch(() => ({ active_sessions: [] }))
    ])
    if (user !== currentUser.value) return
    roots.value = directories
    recent.value = media.items
    resumable.value = resume.Items
    total.value = media.total
    activeSessionCount.value = (sessionsRes?.active_sessions || []).length
    revision.value++
    if (directories.some(r => r.run?.status === 'running')) timer = setTimeout(fetchOverview, 1500)
  } catch (error) {
    toast.error(error.message)
  } finally {
    refreshingOverview.value = false
  }
}

function openDetail(id, sourceId = null) {
  resumeSourceId.value = sourceId
  drawerMediaId.value = id
}

async function refreshProgress(saved) {
  const user = currentUser.value
  if (!user) return
  try {
    await saved
    if (user !== currentUser.value) return
    revision.value++
    const resume = await request('/Users/' + user.Id + '/Items/Resume?Limit=8')
    if (user === currentUser.value) resumable.value = resume.Items
  } catch (error) {
    toast.error(error.message)
  }
}

function handleLoggedIn(user) {
  if (user?.Policy && !user.Policy.IsAdministrator) {
    clearAdminToken()
    currentUser.value = null
    authNotice.value = '无权访问：仅系统管理员权限角色可登录管理后台'
    return
  }
  currentUser.value = user
  authNotice.value = ''
  fetchOverview()
}

async function verifySession() {
  authChecking.value = true
  const token = getAdminToken()
  if (!token) {
    currentUser.value = null
    authChecking.value = false
    return
  }
  try {
    const res = await adminApi.getMe()
    if (!res?.user) {
      clearAdminToken()
      currentUser.value = null
      return
    }
    if (!res.user.is_administrator) {
      clearAdminToken()
      currentUser.value = null
      authNotice.value = '无权访问：仅系统管理员权限角色可登录管理后台'
      return
    }
    handleLoggedIn({
      Id: res.user.id,
      Name: res.user.username,
      is_administrator: res.user.is_administrator
    })
  } catch (error) {
    clearAdminToken()
    currentUser.value = null
    if (error?.message) authNotice.value = error.message
  } finally {
    authChecking.value = false
  }
}

async function handleLogout() {
  try {
    await adminApi.logout()
  } catch {
    // 无论后端是否已过期，均确保本地清理登录状态
  } finally {
    reset()
  }
}

function handleGlobalKeydown(event) {
  if (!currentUser.value) return
  if (event.key === 'Escape') {
    if (commandPaletteOpen.value) commandPaletteOpen.value = false
    else if (drawerMediaId.value) drawerMediaId.value = null
    else mobileMenuOpen.value = false
  } else if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k' && !document.querySelector('[role=dialog]')) {
    event.preventDefault()
    commandPaletteOpen.value = true
  }
}

onMounted(() => {
  window.addEventListener('keydown', handleGlobalKeydown)
  setUnauthorizedHandler((msg) => {
    reset()
    authNotice.value = msg || '登录已失效，请重新登录'
  })
  verifySession()
})
onUnmounted(() => {
  clearTimeout(timer)
  window.removeEventListener('keydown', handleGlobalKeydown)
})
</script>

<template>
  <!-- 1. 鉴权检查中 -->
  <div v-if="authChecking" class="min-h-dvh flex items-center justify-center">
    <div class="rx-card px-8 py-6 flex flex-col items-center gap-3">
      <div
        class="w-9 h-9 rounded-xl border-2 animate-spin"
        style="border-color: var(--rx-primary-soft); border-top-color: var(--rx-primary)"
      ></div>
      <p class="text-xs rx-ink-3">正在校验管理后台会话…</p>
    </div>
  </div>

  <!-- 2. 未登录或非系统管理员 -->
  <LoginView
    v-else-if="!currentUser"
    :notice="authNotice"
    @logged-in="handleLoggedIn"
  />

  <!-- 3. 已登录系统管理员 · 方案 A 悬浮液态玻璃壳层 -->
  <div v-else class="min-h-dvh flex lg:p-3 lg:gap-3">
    <a href="#main-workspace" class="skip-link visually-hidden">跳转到主工作区</a>

    <AdminSidebar
      :nav-groups="navGroups"
      :active-tab="activeTab"
      :mobile-open="mobileMenuOpen"
      :current-user="currentUser"
      @switch-tab="switchTab"
      @close="mobileMenuOpen = false"
      @logout="handleLogout"
    />

    <!-- 右侧主工作区 -->
    <div class="flex-1 flex flex-col min-w-0 lg:gap-3">
      <!-- 悬浮液态玻璃顶栏 -->
      <header class="rx-topbar rounded-none lg:rounded-[18px] border-x-0 border-t-0 lg:border px-4 sm:px-5 lg:px-5 pt-[max(0.75rem,env(safe-area-inset-top))] pb-3 lg:py-3 flex items-center justify-between gap-3 sticky top-0 lg:top-3 z-20">
        <div class="flex items-center gap-3 min-w-0">
          <button
            type="button"
            @click="mobileMenuOpen = true"
            class="lg:hidden rx-icon-btn w-10 h-10 -ml-1 shrink-0 active:scale-95"
            aria-label="打开导航菜单"
          >
            <Menu class="w-5 h-5" aria-hidden="true" />
          </button>
          <div class="min-w-0">
            <h1 id="main-workspace" tabindex="-1" class="text-[15px] sm:text-base font-extrabold rx-ink tracking-tight outline-none truncate">
              {{ currentTabMeta.title || currentTabMeta.label }}
            </h1>
            <p class="hidden xl:block text-[11px] rx-ink-3 mt-0.5 truncate max-w-[360px]">
              {{ currentTabMeta.subtitle }}
            </p>
          </div>
        </div>

        <!-- ⌘K 全局直达触发胶囊（加宽参考 MoviePilot v3 顶栏搜索条） -->
        <button
          type="button"
          @click="commandPaletteOpen = true"
          class="hidden md:inline-flex flex-1 max-w-[460px] xl:max-w-[540px] items-center justify-between gap-4 px-4 py-2 rounded-full bg-[var(--rx-surface-well)] border border-[var(--rx-border)] hover:border-[var(--rx-primary-border)] hover:bg-[var(--rx-hover-wash)] rx-ink-3 hover:text-[var(--rx-ink-2)] text-xs cursor-pointer transition-colors"
        >
          <span class="flex items-center gap-2.5 truncate">
            <Search class="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
            <span class="truncate">搜索番号、标题或功能页面…</span>
          </span>
          <span class="px-2 py-0.5 rounded-full text-[10px] font-mono font-semibold bg-[var(--rx-surface-solid)] border border-[var(--rx-border)] rx-ink-3 shrink-0">
            ⌘K
          </span>
        </button>

        <div class="flex items-center gap-1.5 sm:gap-2 shrink-0">
          <button
            type="button"
            @click="commandPaletteOpen = true"
            class="md:hidden rx-icon-btn w-9 h-9"
            aria-label="全局直达搜索"
          >
            <Search class="w-4 h-4" aria-hidden="true" />
          </button>

          <button
            type="button"
            @click="fetchOverview"
            class="rx-icon-btn w-9 h-9"
            aria-label="刷新数据"
            title="刷新数据"
          >
            <RefreshCw class="w-4 h-4" :class="{ 'animate-spin rx-primary-text': refreshingOverview }" aria-hidden="true" />
          </button>

          <!-- 右上角管理员身份胶囊 + 退出 -->
          <div
            v-if="currentUser"
            class="hidden lg:inline-flex items-center gap-1 pl-1.5 pr-1 py-1 rounded-full bg-[var(--rx-surface-well)] border border-[var(--rx-border)]"
          >
            <div class="inline-flex items-center gap-2 pr-1.5"
            >
              <span class="rx-brand-icon w-6 h-6 rounded-full flex items-center justify-center text-[10px] font-bold shrink-0">
                {{ currentUser.Name.slice(0, 1).toUpperCase() }}
              </span>
              <span class="text-xs font-semibold rx-ink max-w-[96px] truncate">
                {{ currentUser.Name }}
              </span>
            </div>
            <button
              type="button"
              @click="handleLogout"
              class="rx-icon-btn w-7 h-7 hover:text-[var(--rx-danger)] hover:border-[var(--rx-danger-border)]"
              aria-label="退出登录"
              title="退出登录"
            >
              <LogOut class="w-3.5 h-3.5" aria-hidden="true" />
            </button>
          </div>
        </div>
      </header>
      <main class="flex-1 px-4 py-4 sm:px-6 lg:px-0.5 lg:py-0.5 pb-[calc(6rem+env(safe-area-inset-bottom))] lg:pb-2 max-w-[1600px] w-full mx-auto min-w-0">
        <OverviewDashboard v-if="activeTab === 'overview'" :roots="roots"
          :recent-media="recent" :resumable="resumable" :total="total" :loading="refreshingOverview"
          @navigate="switchTab" @open-detail="openDetail" />
        <ActiveSessionsTab v-else-if="activeTab === 'sessions'" @open-detail="openDetail" />
        <TaskCenterTab v-else-if="activeTab === 'tasks'" :roots="roots" @refresh="fetchOverview" />
        <UsersAndDevicesTab v-else-if="activeTab === 'users'" @revoked-self="reset(); authNotice = '当前设备会话已注销，请重新登录'" />
        <SettingsTab v-else-if="activeTab === 'settings'" />
        <PosterWallTab v-else :revision="revision"
          @navigate="switchTab" @refresh="fetchOverview" @open-detail="openDetail" />
      </main>
      <footer class="hidden lg:block px-2 py-2">
        <div class="flex items-center justify-between text-xs rx-ink-3">
          <span>RX-Amane · 私人媒体库</span>
          <BuildVersionBadge variant="footer" />
        </div>
      </footer>
    </div>

    <MobileBottomNav
      :active-tab="activeTab"
      :menu-open="mobileMenuOpen"
      @switch-tab="switchTab"
      @open-menu="mobileMenuOpen = true"
    />
    <CommandPalette
      :open="commandPaletteOpen"
      :nav-groups="navGroups"
      @close="commandPaletteOpen = false"
      @switch-tab="switchTab"
      @open-media="openDetail"
    />
    <MediaDetailDrawer v-if="drawerMediaId" :media-id="drawerMediaId" :resume-source-id="resumeSourceId"
      @progress="refreshProgress" @close="drawerMediaId = null; fetchOverview()" />
    <ConfirmModal />
    <ToastContainer />
  </div>
</template>
