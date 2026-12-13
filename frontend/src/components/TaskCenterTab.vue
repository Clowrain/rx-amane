<script setup>
import { ref, onMounted } from 'vue'
import { Clock, Database, Zap, RefreshCw, Save, Sparkles } from 'lucide-vue-next'
import { adminApi, request } from '../api/admin'
import { useToast } from '../composables/useToast'

defineProps({ roots: Array })
const emit = defineEmits(['refresh'])
const labels = { running: '同步中', completed: '已完成', partial: '部分完成', failed: '失败', cancelled: '已取消' }
const taskLabels = { queued: '排队中', running: '刮削中', retry_wait: '等待重试', failed: '失败', succeeded: '已完成' }
const taskKindLabels = { auto: '自动刮削', force: '全量重刮', aggregate: '重新聚合' }
const contentTypeLabels = { censored: '有码', uncensored: '无码', unidentified: '本地视频' }
const siteOutcomeLabels = {
  found: '命中',
  no_match: '无匹配',
  login_required: '需登录',
  parse_error: '解析失败',
  network_error: '网络异常',
  disabled: '未启用'
}
const taskErrors = {
  network_error: '网络请求失败，请检查代理或连通性',
  login_required: '站点需要配置有效 Cookie 后重试',
  no_match: '所有启用站点均未匹配到番号资料'
}
const failures = {
  interrupted: '上次扫描因服务中断而停止，请重新同步',
  list: '无法读取小雅目录，请检查连接和账号权限',
  total_changed: '扫描期间目录条目总数发生变化，请重新同步',
  missing_content: '小雅未返回可核对的目录内容',
  page_size: '分页条目数与目录总数或每页上限不符',
  invalid_entry: '目录中有重复条目或非法文件名',
  page_limit: '目录页数超过扫描上限',
  database: '保存扫描记录失败，请检查数据库连接',
  reconciliation: '目录对账失败，请重新同步'
}
const toast = useToast()
const starting = ref(null)
const tasks = ref([])
const loadingTasks = ref(false)
const retrying = ref(null)
const rescrapingAll = ref(false)
const syncCfg = ref({ enabled: true, interval_minutes: 30, last_started_at: null })
const savingSync = ref(false)
const scanningAll = ref(false)

async function loadSyncSettings() {
  try {
    syncCfg.value = await adminApi.getSyncSettings()
  } catch {
    // 非阻塞
  }
}

async function saveSyncSettings() {
  savingSync.value = true
  try {
    syncCfg.value = await adminApi.saveSyncSettings({
      enabled: Boolean(syncCfg.value.enabled),
      interval_minutes: Number(syncCfg.value.interval_minutes) || 30
    })
    toast.success(syncCfg.value.enabled
      ? `已开启自动增量同步（每 ${syncCfg.value.interval_minutes} 分钟）`
      : '已关闭自动增量同步')
  } catch (error) {
    toast.error(error.message)
  } finally {
    savingSync.value = false
  }
}

async function scanAll() {
  scanningAll.value = true
  try {
    const res = await adminApi.scanAllRoots()
    emit('refresh')
    await loadSyncSettings()
    toast.success(res.started > 0 ? `已触发 ${res.started} 个目录增量同步` : '所有目录已在同步中')
    setTimeout(loadTasks, 1000)
  } catch (error) {
    toast.error(error.message)
  } finally {
    scanningAll.value = false
  }
}

async function loadTasks() {
  loadingTasks.value = true
  try {
    tasks.value = await adminApi.listTasks()
  } catch (error) {
    toast.error(error.message)
  } finally {
    loadingTasks.value = false
  }
}

async function scan(root) {
  starting.value = root.id
  try {
    await request('/api/admin/roots/' + root.id + '/scan', {})
    emit('refresh')
    toast.success('已提交目录扫描')
    setTimeout(loadTasks, 1000)
  } catch (error) {
    toast.error(error.message)
  } finally {
    starting.value = null
  }
}

async function retry(task) {
  retrying.value = task.id
  try {
    await adminApi.retryTask(task.id)
    toast.success('已重新入队刮削 ' + task.number)
    await loadTasks()
    emit('refresh')
  } catch (error) {
    toast.error(error.message)
  } finally {
    retrying.value = null
  }
}

async function rescrapeAll() {
  rescrapingAll.value = true
  try {
    const res = await adminApi.rescrapeAll()
    toast.success(`已入队 ${res.queued || 0} 部作品重新刮削`)
    await loadTasks()
    emit('refresh')
  } catch (error) {
    toast.error(error.message)
  } finally {
    rescrapingAll.value = false
  }
}

onMounted(() => {
  loadTasks()
  loadSyncSettings()
})
</script>
<template>
  <div class="space-y-6">
    <section class="rx-card p-5 space-y-3">
      <div class="flex flex-wrap items-center justify-between gap-3">
        <div class="space-y-0.5">
          <h2 class="text-sm font-bold rx-ink flex items-center gap-2">
            <Clock class="w-4 h-4 rx-primary-text" aria-hidden="true" />自动增量同步
          </h2>
          <p class="text-[11px] rx-ink-3">
            按一级子目录自动划分媒体库；文件在 115 网盘内跨目录移动或删除后，增量扫描会自动迁移或下架对应媒体库内容。
            <template v-if="syncCfg.last_started_at">
              · 最近同步：{{ new Date(syncCfg.last_started_at).toLocaleString() }}
            </template>
          </p>
        </div>
        <div class="flex flex-wrap items-center gap-2">
          <button type="button" class="rx-btn px-3 py-1.5 text-xs" @click="scanAll" :disabled="scanningAll">
            <Zap class="w-3.5 h-3.5" />{{ scanningAll ? '同步中…' : '立即全部增量同步' }}
          </button>
          <button type="button" class="rx-btn rx-btn-primary px-3.5 py-1.5 text-xs" @click="saveSyncSettings" :disabled="savingSync">
            <Save class="w-3.5 h-3.5" />{{ savingSync ? '保存中…' : '保存定时配置' }}
          </button>
        </div>
      </div>
      <div class="flex flex-wrap items-center gap-4 text-xs rx-ink-2 pt-1">
        <label class="inline-flex items-center gap-2 cursor-pointer">
          <input v-model="syncCfg.enabled" type="checkbox" />
          <span>启用后台自动增量同步</span>
        </label>
        <label class="inline-flex items-center gap-2">
          <span>同步周期（分钟，5-1440）</span>
          <select v-model.number="syncCfg.interval_minutes" :disabled="!syncCfg.enabled" class="rx-input px-2.5 py-1 text-xs">
            <option :value="15">15 分钟</option>
            <option :value="30">30 分钟</option>
            <option :value="60">1 小时</option>
            <option :value="120">2 小时</option>
            <option :value="360">6 小时</option>
            <option :value="720">12 小时</option>
            <option :value="1440">24 小时</option>
          </select>
        </label>
      </div>
    </section>

    <section class="grid grid-cols-1 xl:grid-cols-2 gap-4">
      <div v-for="root in roots" :key="root.id" class="rx-card p-5 flex flex-col justify-between gap-4">
        <div class="space-y-3">
          <div class="flex items-center justify-between gap-2">
            <h2 class="text-sm font-bold rx-ink flex items-center gap-2 min-w-0">
              <Database class="w-4 h-4 text-sky-400 shrink-0" aria-hidden="true" />目录同步
            </h2>
            <span class="px-2 py-0.5 text-[11px] rounded-full rx-badge-primary">{{ labels[root.run?.status] || '未同步' }}</span>
          </div>
          <p class="text-xs rx-ink-2 font-mono break-all">{{ root.path }}</p>
          <p v-if="root.run" class="text-[11px] rx-ink-3 tabular-nums">
            {{ new Date(root.run.started_at).toLocaleString() }} · 已扫描 {{ root.run.scanned_count }} 个视频
            <span v-if="root.run.failure_kind" class="rx-danger-text"> · {{ failures[root.run.failure_kind] }}</span>
          </p>
        </div>
        <div class="flex flex-wrap gap-2 pt-1">
          <button class="rx-btn rx-btn-primary px-4 py-2 text-xs" @click="scan(root)" :disabled="starting === root.id || root.run?.status === 'running'">
            <Zap class="w-3.5 h-3.5" />{{ root.run?.status === 'running' ? '同步中…' : '立即增量同步' }}
          </button>
        </div>
      </div>
    </section>

    <section class="rx-card p-5 space-y-4">
      <div class="flex items-center justify-between gap-2">
        <h2 class="text-sm font-bold rx-ink flex items-center gap-2">
          <Sparkles class="w-4 h-4 rx-primary-text" />刮削任务队列
        </h2>
        <div class="flex items-center gap-2">
          <button class="rx-btn px-3 py-1.5 text-xs" @click="rescrapeAll" :disabled="rescrapingAll">
            <Sparkles class="w-3.5 h-3.5" />{{ rescrapingAll ? '提交中…' : '全部重新刮削' }}
          </button>
          <button class="rx-btn px-3 py-1.5 text-xs" @click="loadTasks" :disabled="loadingTasks">
            <RefreshCw class="w-3.5 h-3.5" :class="{ 'animate-spin': loadingTasks }" />刷新队列
          </button>
        </div>
      </div>
      <div v-if="!tasks.length" class="rx-well rounded-xl text-xs rx-ink-3 py-8 px-4 text-center space-y-1">
        <p class="font-medium rx-ink-2">暂无刮削任务</p>
        <p>在上方触发目录同步后，系统会自动为新增作品创建后台刮削任务。</p>
      </div>
      <div v-else class="space-y-2.5">
        <article v-for="t in tasks" :key="t.id" class="rx-well p-3.5 rounded-xl flex flex-wrap items-center justify-between gap-3">
          <div class="space-y-1 min-w-0 flex-1">
            <div class="flex flex-wrap items-center gap-2">
              <span class="font-mono text-xs font-bold rx-ink">{{ t.number }}</span>
              <span class="text-[11px] rx-ink-3">{{ contentTypeLabels[t.content_type] || '未分类' }} · {{ taskKindLabels[t.kind] || t.kind }}</span>
              <span class="px-2 py-0.5 rounded-full text-[10px] font-semibold rx-badge-primary">{{ taskLabels[t.status] || t.status }}</span>
              <span v-if="t.error_kind" class="text-[11px] rx-danger-text">{{ taskErrors[t.error_kind] || t.error_kind }}</span>
            </div>
            <p class="text-xs rx-ink-2 truncate">{{ t.title }}</p>
            <div v-if="t.results && Object.keys(t.results).length" class="flex flex-wrap gap-1.5 text-[10px]">
              <span v-for="(val, site) in t.results" :key="site" class="px-1.5 py-0.5 rounded bg-[var(--rx-surface-solid)] border border-[var(--rx-border)] font-mono rx-ink-3">
                {{ site }}: {{ siteOutcomeLabels[typeof val === 'string' ? val : val.kind] || (typeof val === 'string' ? val : val.kind) }}
              </span>
            </div>
          </div>
          <button v-if="t.status !== 'running' && t.status !== 'queued'" @click="retry(t)" :disabled="retrying === t.id" class="rx-btn rx-btn-soft px-3 py-1.5 text-xs shrink-0">
            <RefreshCw class="w-3.5 h-3.5" />重试
          </button>
        </article>
      </div>
    </section>
  </div>
</template>
