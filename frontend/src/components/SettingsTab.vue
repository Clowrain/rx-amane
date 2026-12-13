<script setup>
import { ref, onMounted } from 'vue'
import { Globe, Save, Activity } from 'lucide-vue-next'
import { adminApi } from '../api/admin'
import { useToast } from '../composables/useToast'

const toast = useToast()
const loading = ref(true)
const saving = ref(false)
const testing = ref(false)
const form = ref(null)
const cookies = ref({})
const testResults = ref([])

const statusLabels = {
  ok: '连通正常',
  login_required: '需要登录/Cookie',
  blocked: '访问受限',
  timeout: '连接超时',
  network_error: '网络异常',
  disabled: '已禁用'
}

function statusLabel(status) {
  return statusLabels[status] || status
}
const siteLabels = {
  dmm: 'DMM / FANZA',
  javdb: 'JavDB',
  javbus: 'JavBus',
  official: '厂牌官网',
  jav321: 'Jav321',
  airav: 'AirAV',
  xunlei: '迅雷字幕',
  subtitlecat: 'SubtitleCat'
}

async function load() {
  loading.value = true
  try {
    form.value = await adminApi.getScrapingSettings()
    cookies.value = {}
  } catch (e) {
    toast.error(e.message)
  } finally {
    loading.value = false
  }
}

async function save() {
  saving.value = true
  try {
    const payload = JSON.parse(JSON.stringify(form.value))
    for (const [site, cfg] of Object.entries(payload.sites || {})) {
      if (cookies.value[site] !== undefined) {
        cfg.cookie = cookies.value[site]
      } else {
        delete cfg.cookie
      }
      delete cfg.has_cookie
    }
    form.value = await adminApi.saveScrapingSettings(payload)
    cookies.value = {}
    toast.success('已保存网络与刮削设置（仅对新任务生效）')
  } catch (e) {
    toast.error(e.message)
  } finally {
    saving.value = false
  }
}

async function runTest(site = null) {
  testing.value = true
  try {
    const res = await adminApi.testScrapingSettings(site)
    testResults.value = res.results || []
  } catch (e) {
    toast.error(e.message)
  } finally {
    testing.value = false
  }
}

onMounted(load)
</script>

<template>
  <section v-if="form" class="space-y-5">
    <div class="rx-card p-5 space-y-4">
      <div class="flex flex-wrap items-center justify-between gap-3">
        <h2 class="text-sm font-bold rx-ink flex items-center gap-2">
          <Globe class="w-4 h-4 rx-primary-text" />全局代理与刮削策略（不影响小雅 AList 直连）
        </h2>
        <div class="flex gap-2">
          <button @click="runTest()" :disabled="testing" class="rx-btn px-3 py-2 text-xs">
            <Activity class="w-3.5 h-3.5" />{{ testing ? '检测中…' : '检测全站连通' }}
          </button>
          <button @click="save" :disabled="saving" class="rx-btn rx-btn-primary px-4 py-2 text-xs">
            <Save class="w-3.5 h-3.5" />保存配置
          </button>
        </div>
      </div>
      <div class="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-3 text-xs rx-ink-2">
        <label>全局代理 (HTTP/SOCKS5/SOCKS5H)
          <input v-model.trim="form.global_proxy" placeholder="http://127.0.0.1:7890" class="rx-input w-full mt-1 p-2 font-mono text-base sm:text-xs" />
        </label>
        <label>超时（秒）
          <input v-model.number="form.timeout_sec" type="number" min="3" max="120" class="rx-input w-full mt-1 p-2 text-base sm:text-xs" />
        </label>
        <label>最大重试次数
          <input v-model.number="form.max_retries" type="number" min="0" max="5" class="rx-input w-full mt-1 p-2 text-base sm:text-xs" />
        </label>
        <label>默认限速（请求/秒）
          <input v-model.number="form.default_rate_limit" type="number" step="0.5" min="0.5" max="100" class="rx-input w-full mt-1 p-2 text-base sm:text-xs" />
        </label>
      </div>
      <div class="flex flex-wrap gap-x-6 gap-y-2">
        <label class="inline-flex items-center gap-2 text-xs rx-ink-2 cursor-pointer">
          <input v-model="form.chinese_preference" type="checkbox" />
          启用中文展示标题偏好（优先 JavDB / AirAV，仍保留日文原题）
        </label>
        <label class="inline-flex items-center gap-2 text-xs rx-ink-2 cursor-pointer">
          <input v-model="form.auto_preview_gif" type="checkbox" />
          首次播放后自动后台抽取片段生成预览 GIF（串行队列，保护 NAS 性能）
        </label>
      </div>
    </div>

    <div v-if="testResults.length" class="rx-card p-4 space-y-2">
      <h3 class="text-xs font-bold rx-ink">连通性检测结果</h3>
      <div class="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-2 text-xs">
        <div v-for="r in testResults" :key="r.site" class="rx-well p-2.5 rounded-xl flex items-center justify-between gap-2" :title="r.message || ''">
          <span class="font-semibold rx-ink">{{ siteLabels[r.site] || r.site }}</span>
          <span class="text-[11px] font-medium" :class="r.status === 'ok' ? 'text-emerald-400' : 'rx-warn-text'">
            {{ statusLabel(r.status) }}<template v-if="r.http_status && r.status !== 'ok'"> ({{ r.http_status }})</template>
          </span>
        </div>
      </div>
    </div>

    <div class="grid grid-cols-1 lg:grid-cols-2 gap-4">
      <fieldset v-for="(cfg, site) in form.sites" :key="site" class="rx-card p-4 space-y-3 text-xs">
        <legend class="sr-only">{{ siteLabels[site] || site }} 站点网络配置</legend>
        <div class="flex items-center justify-between gap-2">
          <span class="text-sm font-bold rx-ink">{{ siteLabels[site] || site }}</span>
          <div class="flex items-center gap-3">
            <label class="inline-flex items-center gap-1.5 rx-ink-2 cursor-pointer">
              <input v-model="cfg.enabled" type="checkbox" :aria-label="`启用 ${siteLabels[site] || site}`" />启用
            </label>
            <label class="inline-flex items-center gap-1.5 rx-ink-2 cursor-pointer">
              <input v-model="cfg.use_proxy" type="checkbox" :aria-label="`${siteLabels[site] || site} 使用代理`" />走代理
            </label>
            <button type="button" @click="runTest(site)" :aria-label="`检测 ${siteLabels[site] || site} 连通性`" class="rx-btn px-2.5 py-1 text-[11px]">测速</button>
          </div>
        </div>
        <div class="grid grid-cols-1 sm:grid-cols-2 gap-2.5 rx-ink-2">
          <label>分站代理（留空用全局）
            <input v-model.trim="cfg.proxy" :disabled="!cfg.use_proxy" :aria-label="`${siteLabels[site] || site} 分站代理`" placeholder="socks5h://..." class="rx-input w-full mt-1 p-2 font-mono text-base sm:text-xs" />
          </label>
          <label>自定义域名
            <input v-model.trim="cfg.base_url" :aria-label="`${siteLabels[site] || site} 自定义域名`" placeholder="https://..." class="rx-input w-full mt-1 p-2 font-mono text-base sm:text-xs" />
          </label>
          <label>Cookie（{{ cfg.has_cookie ? '已配置，留空保持不变' : '未配置' }}）
            <input v-model="cookies[site]" type="password" autocomplete="off" :aria-label="`${siteLabels[site] || site} Cookie`" placeholder="留空不变，空格清除" class="rx-input w-full mt-1 p-2 font-mono text-base sm:text-xs" />
          </label>
          <label>限速（请求/秒）
            <input v-model.number="cfg.rate_limit" type="number" step="0.5" min="0.1" :aria-label="`${siteLabels[site] || site} 限速`" placeholder="默认" class="rx-input w-full mt-1 p-2 text-base sm:text-xs" />
          </label>
        </div>
      </fieldset>
    </div>
  </section>
</template>
