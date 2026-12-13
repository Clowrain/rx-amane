<script setup>
import { ref, reactive, watch, nextTick, onMounted, onBeforeUnmount } from 'vue'
import {
  Users,
  UserPlus,
  User,
  ShieldCheck,
  Lock,
  Unlock,
  Pencil,
  Trash2,
  KeyRound,
  RefreshCw,
  LogOut,
  X,
  Play
} from 'lucide-vue-next'
import { adminApi } from '../api/admin'
import { useToast, useConfirm } from '../composables/useToast'

const emit = defineEmits(['revoked-self'])
const toast = useToast()
const confirmModal = useConfirm()

const activeSubTab = ref('users')
const loading = ref(false)
const users = ref([])
const tokens = ref([])

const userUsernameRef = ref(null)
const curPwInputRef = ref(null)
let prevModalFocus = null

const userModal = reactive({
  visible: false,
  id: null,
  username: '',
  password: '',
  isAdmin: false,
  passwordless: false,
  isPrimary: false,
  isSelf: false,
  hasPassword: true,
  submitting: false
})

const pwModal = reactive({
  visible: false,
  currentPassword: '',
  newPassword: '',
  confirmPassword: '',
  revokeOthers: true,
  submitting: false
})

async function loadAll() {
  loading.value = true
  try {
    const data = await adminApi.listUsersAndSessions()
    users.value = data.users || []
    tokens.value = data.tokens || []
  } catch (err) {
    toast.error('加载用户与设备失败：' + err.message)
  } finally {
    loading.value = false
  }
}

function openUserModal(u = null) {
  userModal.id = u ? u.id : null
  userModal.username = u ? u.username : ''
  userModal.password = ''
  userModal.isAdmin = u ? Boolean(u.is_admin) : false
  userModal.passwordless = u ? !u.has_password : false
  userModal.isPrimary = u ? Boolean(u.is_primary) : false
  userModal.isSelf = u ? Boolean(u.is_self) : false
  userModal.hasPassword = u ? Boolean(u.has_password) : false
  userModal.visible = true
}

watch(
  () => userModal.isAdmin,
  (isAdmin) => {
    if (isAdmin) userModal.passwordless = false
  }
)

async function submitUser() {
  const uname = userModal.username.trim()
  if (!uname) return toast.warn('用户名不能为空')
  if (!userModal.id && userModal.isAdmin && !userModal.password) {
    return toast.warn('新建管理员账号必须设置密码')
  }
  if (userModal.password && userModal.password.length < 4) {
    return toast.warn('登录密码长度至少为 4 个字符')
  }
  userModal.submitting = true
  try {
    const res = await adminApi.saveUser({
      id: userModal.id,
      username: uname,
      password: userModal.password !== '' ? userModal.password : null,
      is_admin: userModal.isAdmin,
      passwordless: !userModal.isAdmin && userModal.passwordless
    })
    toast.success(res.message || '用户配置已保存')
    userModal.visible = false
    await loadAll()
  } catch (err) {
    toast.error('保存用户失败：' + err.message)
  } finally {
    userModal.submitting = false
  }
}

async function handleDeleteUser(u) {
  if (u.is_self || u.is_primary) return
  const ok = await confirmModal({
    title: '删除用户账号',
    message: `确认删除用户「${u.username}」及其播放进度与已登录设备吗？该操作不可撤销。`,
    confirmText: '确认删除',
    danger: true
  })
  if (!ok) return
  try {
    const res = await adminApi.deleteUser(u.id)
    toast.info(res.message || '用户已删除')
    await loadAll()
  } catch (err) {
    toast.error('删除用户失败：' + err.message)
  }
}

function openPasswordModal() {
  pwModal.currentPassword = ''
  pwModal.newPassword = ''
  pwModal.confirmPassword = ''
  pwModal.revokeOthers = true
  pwModal.visible = true
}

async function submitPassword() {
  if (!pwModal.currentPassword) return toast.warn('请输入当前密码')
  if (!pwModal.newPassword || pwModal.newPassword.length < 4) {
    return toast.warn('新密码长度至少为 4 个字符')
  }
  if (pwModal.newPassword !== pwModal.confirmPassword) {
    return toast.warn('两次输入的新密码不一致')
  }
  pwModal.submitting = true
  try {
    const res = await adminApi.changePassword({
      current_password: pwModal.currentPassword,
      new_password: pwModal.newPassword,
      revoke_others: pwModal.revokeOthers
    })
    toast.success(res.message || '登录密码已更新')
    pwModal.visible = false
    await loadAll()
  } catch (err) {
    toast.error('修改密码失败：' + err.message)
  } finally {
    pwModal.submitting = false
  }
}

async function handleRevokeToken(t) {
  const ok = await confirmModal({
    title: '注销客户端设备',
    message: t.is_current
      ? `确认注销当前浏览器会话（${t.username} · ${t.client_name}）吗？执行后将立即退出管理后台。`
      : `确认注销账号「${t.username}」在「${t.client_name} · ${t.device_name}」上的登录令牌吗？该设备需要重新登录才能访问媒体库。`,
    confirmText: '确认注销',
    danger: true
  })
  if (!ok) return
  try {
    const res = await adminApi.revokeToken(t.token_id)
    toast.info(res.message || '已注销设备')
    if (res.revoked_self) {
      emit('revoked-self')
      return
    }
    await loadAll()
  } catch (err) {
    toast.error('注销设备失败：' + err.message)
  }
}

async function handleRevokeOthers() {
  const otherCount = tokens.value.filter(t => !t.is_current).length
  if (otherCount === 0) return toast.info('当前没有其他已登录设备')
  const ok = await confirmModal({
    title: '注销其他全部设备',
    message: `将吊销除当前浏览器外所有用户的 ${otherCount} 台已登录设备令牌，不影响当前浏览的管理端。是否继续？`,
    confirmText: '全部注销',
    danger: true
  })
  if (!ok) return
  try {
    const res = await adminApi.revokeOtherSessions()
    toast.success(res.message || '已注销其他设备')
    await loadAll()
  } catch (err) {
    toast.error('批量注销失败：' + err.message)
  }
}

function handleModalKeydown(e) {
  if (e.key !== 'Escape') return
  if (pwModal.visible) {
    e.stopPropagation()
    pwModal.visible = false
  } else if (userModal.visible) {
    e.stopPropagation()
    userModal.visible = false
  }
}

watch(
  () => pwModal.visible || userModal.visible,
  (anyOpen) => {
    if (anyOpen) {
      prevModalFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null
      window.addEventListener('keydown', handleModalKeydown, true)
      nextTick(() => {
        if (pwModal.visible) curPwInputRef.value?.focus()
        else if (userModal.visible) userUsernameRef.value?.focus()
      })
    } else {
      window.removeEventListener('keydown', handleModalKeydown, true)
      if (prevModalFocus && prevModalFocus.isConnected) prevModalFocus.focus()
      prevModalFocus = null
    }
  }
)

onMounted(loadAll)
onBeforeUnmount(() => {
  window.removeEventListener('keydown', handleModalKeydown, true)
})
</script>

<template>
  <section class="space-y-5">
    <!-- 二级 Tab 切换 -->
    <div class="rx-card p-3 flex flex-wrap items-center justify-between gap-3">
      <div role="tablist" aria-label="用户与设备管理" class="rx-tabs">
        <button
          type="button"
          role="tab"
          :aria-selected="activeSubTab === 'users'"
          @click="activeSubTab = 'users'"
          class="rx-tab inline-flex items-center gap-1.5"
          :class="{ 'rx-tab-active': activeSubTab === 'users' }"
        >
          <Users class="w-3.5 h-3.5" aria-hidden="true" />
          <span>用户账号（{{ users.length }}）</span>
        </button>
        <button
          type="button"
          role="tab"
          :aria-selected="activeSubTab === 'devices'"
          @click="activeSubTab = 'devices'"
          class="rx-tab inline-flex items-center gap-1.5"
          :class="{ 'rx-tab-active': activeSubTab === 'devices' }"
        >
          <KeyRound class="w-3.5 h-3.5" aria-hidden="true" />
          <span>已登录设备（{{ tokens.length }}）</span>
        </button>
      </div>

      <button
        type="button"
        @click="loadAll"
        :disabled="loading"
        class="rx-btn px-3 py-1.5 text-xs"
      >
        <RefreshCw class="w-3.5 h-3.5" :class="{ 'animate-spin': loading }" aria-hidden="true" />
        <span>刷新</span>
      </button>
    </div>

    <!-- 1. 多用户账号与角色权限 -->
    <div v-if="activeSubTab === 'users'" class="rx-card overflow-hidden">
      <div class="px-5 py-4 border-b border-[var(--rx-border)] flex flex-wrap gap-3 items-center justify-between">
        <div>
          <h2 id="users-table-heading" class="text-sm sm:text-base font-bold rx-ink flex items-center gap-2">
            <Users class="w-4 h-4 rx-primary-text" aria-hidden="true" />
            <span>用户账号与权限管理</span>
          </h2>
          <p class="text-xs rx-ink-3 mt-0.5">
            每个账号保留独立的播放进度与续播记录；仅「系统管理员」可登录本后台，未登录请求访问 <code>/Users/Public</code> 固定返回空列表。
          </p>
        </div>
        <button
          type="button"
          @click="openUserModal()"
          class="rx-btn rx-btn-primary px-4 py-2 text-xs"
        >
          <UserPlus class="w-3.5 h-3.5" aria-hidden="true" />
          <span>创建新用户</span>
        </button>
      </div>

      <div tabindex="0" role="region" aria-labelledby="users-table-heading" class="overflow-x-auto">
        <table class="w-full text-sm text-left">
          <thead class="text-xs rx-ink-3 border-b border-[var(--rx-border)] bg-[var(--rx-surface-well)]">
            <tr>
              <th scope="col" class="px-5 py-3 font-semibold whitespace-nowrap">账号名称</th>
              <th scope="col" class="px-4 py-3 font-semibold whitespace-nowrap">角色权限</th>
              <th scope="col" class="px-4 py-3 font-semibold whitespace-nowrap">认证策略</th>
              <th scope="col" class="px-4 py-3 font-semibold whitespace-nowrap">播放进度</th>
              <th scope="col" class="px-4 py-3 font-semibold whitespace-nowrap">活跃设备</th>
              <th scope="col" class="px-5 py-3 font-semibold whitespace-nowrap text-right">操作</th>
            </tr>
          </thead>
          <tbody class="divide-y divide-[var(--rx-border)]">
            <tr v-for="u in users" :key="u.id" class="hover:bg-[var(--rx-hover-wash)] transition-colors">
              <td class="px-5 py-3.5 whitespace-nowrap">
                <div class="flex items-center gap-3">
                  <div class="w-8 h-8 rounded-lg bg-[var(--rx-primary-soft)] border border-[var(--rx-primary-border)] flex items-center justify-center text-xs font-bold rx-primary-text uppercase shrink-0">
                    {{ u.username.slice(0, 2) }}
                  </div>
                  <div>
                    <div class="flex items-center gap-1.5">
                      <span class="font-semibold rx-ink text-sm">{{ u.username }}</span>
                      <span v-if="u.is_primary" class="rx-badge text-[10px]">主账号</span>
                      <span v-if="u.is_self" class="rx-badge rx-badge-primary text-[10px]">当前登录</span>
                    </div>
                    <div class="text-[11px] rx-ink-3 font-mono">ID: {{ u.id }}</div>
                  </div>
                </div>
              </td>
              <td class="px-4 py-3.5 whitespace-nowrap">
                <span v-if="u.is_admin" class="rx-badge rx-badge-primary">
                  <ShieldCheck class="w-3 h-3" aria-hidden="true" />
                  <span>系统管理员</span>
                </span>
                <span v-else class="rx-badge">
                  <User class="w-3 h-3" aria-hidden="true" />
                  <span>普通成员</span>
                </span>
              </td>
              <td class="px-4 py-3.5 text-xs whitespace-nowrap">
                <span v-if="u.has_password" class="rx-primary-text inline-flex items-center gap-1.5 font-medium">
                  <Lock class="w-3.5 h-3.5" aria-hidden="true" />
                  <span>密码保护</span>
                </span>
                <span v-else class="rx-warn-text inline-flex items-center gap-1.5 font-medium">
                  <Unlock class="w-3.5 h-3.5" aria-hidden="true" />
                  <span>免密快捷登录</span>
                </span>
              </td>
              <td class="px-4 py-3.5 text-xs font-mono rx-ink-2 tabular-nums whitespace-nowrap">
                {{ u.history_count }} 条进度
              </td>
              <td class="px-4 py-3.5 text-xs font-mono rx-ink tabular-nums whitespace-nowrap">
                {{ u.active_device_count }} 台
              </td>
              <td class="px-5 py-3.5 text-right whitespace-nowrap">
                <div class="inline-flex items-center gap-2">
                  <button
                    v-if="u.is_self"
                    type="button"
                    @click="openPasswordModal"
                    class="rx-btn rx-btn-soft px-2.5 py-1 text-xs"
                  >
                    <Lock class="w-3 h-3" aria-hidden="true" />
                    <span>改密</span>
                  </button>
                  <button
                    type="button"
                    @click="openUserModal(u)"
                    :aria-label="`编辑账号 ${u.username}`"
                    class="rx-btn px-2.5 py-1 text-xs"
                  >
                    <Pencil class="w-3 h-3" aria-hidden="true" />
                    <span>编辑</span>
                  </button>
                  <button
                    v-if="!u.is_self && !u.is_primary"
                    type="button"
                    @click="handleDeleteUser(u)"
                    :aria-label="`删除账号 ${u.username}`"
                    class="rx-btn rx-btn-danger px-2.5 py-1 text-xs"
                  >
                    <Trash2 class="w-3 h-3" aria-hidden="true" />
                    <span>删除</span>
                  </button>
                </div>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>

    <!-- 2. 所有用户的已登录客户端设备令牌 -->
    <div v-else class="rx-card overflow-hidden">
      <div class="px-5 py-4 border-b border-[var(--rx-border)] flex flex-wrap gap-3 items-center justify-between">
        <div>
          <h2 id="tokens-table-heading" class="text-sm sm:text-base font-bold rx-ink flex items-center gap-2">
            <KeyRound class="w-4 h-4 rx-primary-text" aria-hidden="true" />
            <span>已登录客户端设备</span>
          </h2>
          <p class="text-xs rx-ink-3 mt-0.5">
            管理全部用户账号在浏览器与 VidHub、Infuse、SenPlayer 等客户端登录的设备令牌，同账号同设备重登自动轮换旧令牌。
          </p>
        </div>
        <button
          v-if="tokens.some(t => !t.is_current)"
          type="button"
          @click="handleRevokeOthers"
          class="rx-btn rx-btn-danger px-3.5 py-2 text-xs"
        >
          <LogOut class="w-3.5 h-3.5" aria-hidden="true" />
          <span>注销其他全部设备</span>
        </button>
      </div>

      <div tabindex="0" role="region" aria-labelledby="tokens-table-heading" class="overflow-x-auto">
        <table class="w-full text-sm text-left">
          <thead class="text-xs rx-ink-3 border-b border-[var(--rx-border)] bg-[var(--rx-surface-well)]">
            <tr>
              <th scope="col" class="px-5 py-3 font-semibold whitespace-nowrap">所属账号</th>
              <th scope="col" class="px-4 py-3 font-semibold whitespace-nowrap">客户端 / 设备</th>
              <th scope="col" class="px-4 py-3 font-semibold whitespace-nowrap">DeviceId</th>
              <th scope="col" class="px-4 py-3 font-semibold whitespace-nowrap">最近活动时间</th>
              <th scope="col" class="px-4 py-3 font-semibold whitespace-nowrap">凭证摘要</th>
              <th scope="col" class="px-5 py-3 font-semibold whitespace-nowrap text-right">操作</th>
            </tr>
          </thead>
          <tbody class="divide-y divide-[var(--rx-border)]">
            <tr v-if="tokens.length === 0">
              <td colspan="6" class="px-5 py-8 text-center text-xs rx-ink-3">
                暂无已登录的客户端设备
              </td>
            </tr>
            <tr v-for="t in tokens" :key="t.token_id" class="hover:bg-[var(--rx-hover-wash)] transition-colors tabular-nums">
              <td class="px-5 py-3 whitespace-nowrap">
                <div class="flex items-center gap-1.5">
                  <span class="font-semibold rx-ink text-xs sm:text-sm">{{ t.username }}</span>
                  <span class="rx-badge text-[10px]" :class="t.user_is_admin ? 'rx-badge-primary' : ''">
                    {{ t.user_is_admin ? '管理员' : '成员' }}
                  </span>
                </div>
              </td>
              <td class="px-4 py-3 whitespace-nowrap">
                <div class="flex flex-wrap items-center gap-1.5">
                  <span class="font-medium rx-ink text-xs sm:text-sm">{{ t.client_name }}</span>
                  <span v-if="t.device_name" class="text-xs rx-ink-3">· {{ t.device_name }}</span>
                  <span v-if="t.is_current" class="rx-badge rx-badge-primary text-[10px]">当前设备</span>
                  <span v-if="t.is_playing" class="rx-badge rx-badge-live text-[10px]" :title="t.playing_title || ''">
                    <Play class="w-2.5 h-2.5 fill-current" aria-hidden="true" />
                    <span>播放中</span>
                  </span>
                </div>
              </td>
              <td class="px-4 py-3 text-xs rx-ink-3 font-mono whitespace-nowrap max-w-[160px] truncate" :title="t.device_id">
                {{ t.device_id }}
              </td>
              <td class="px-4 py-3 text-xs rx-ink-3 font-mono whitespace-nowrap">
                {{ new Date(t.last_used_at).toLocaleString() }}
              </td>
              <td class="px-4 py-3 text-xs rx-ink-3 font-mono whitespace-nowrap">
                {{ t.token_preview }}
              </td>
              <td class="px-5 py-3 text-right whitespace-nowrap">
                <button
                  type="button"
                  @click="handleRevokeToken(t)"
                  :aria-label="`注销设备 ${t.username} (${t.client_name})`"
                  class="rx-btn rx-btn-danger px-2.5 py-1 text-xs"
                >
                  注销设备
                </button>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>

    <!-- 创建 / 编辑用户弹窗 -->
    <div
      v-if="userModal.visible"
      role="dialog"
      aria-modal="true"
      aria-labelledby="user-modal-title"
      class="rx-overlay fixed inset-0 flex items-center justify-center z-50 p-4"
      @click.self="userModal.visible = false"
    >
      <div class="rx-modal p-6 rounded-[20px] max-w-md w-full space-y-4">
        <div class="flex items-center justify-between border-b border-[var(--rx-border)] pb-3">
          <h3 id="user-modal-title" class="text-base font-bold rx-ink flex items-center gap-2">
            <UserPlus class="w-4 h-4 rx-primary-text" aria-hidden="true" />
            <span>{{ userModal.id ? '编辑用户账号与权限' : '创建新用户账号' }}</span>
          </h3>
          <button
            type="button"
            aria-label="关闭用户弹窗"
            @click="userModal.visible = false"
            class="rx-icon-btn w-8 h-8"
          >
            <X class="w-4 h-4" aria-hidden="true" />
          </button>
        </div>

        <form class="space-y-3.5 text-xs" @submit.prevent="submitUser">
          <div>
            <label for="user-form-username" class="block rx-ink-2 mb-1.5">登录用户名</label>
            <input
              ref="userUsernameRef"
              id="user-form-username"
              v-model="userModal.username"
              type="text"
              autocomplete="username"
              :disabled="userModal.isPrimary"
              placeholder="例如：appletv 或 mobile"
              class="rx-input w-full px-3.5 py-2 text-base sm:text-sm disabled:opacity-60"
            />
            <p v-if="userModal.isPrimary" class="text-[11px] rx-ink-3 mt-1">
              初始主账号用户名由部署环境变量 <code>RX_AMANE_OWNER</code> 校验，不可更改。
            </p>
          </div>

          <div>
            <label for="user-form-password" class="block rx-ink-2 mb-1.5">
              {{
                userModal.id
                  ? '重置密码（留空表示保持原有密码不变）'
                  : userModal.isAdmin
                    ? '登录密码（管理员必填，至少 4 位）'
                    : '登录密码（留空表示允许免密快捷登录）'
              }}
            </label>
            <input
              id="user-form-password"
              v-model="userModal.password"
              type="password"
              autocomplete="new-password"
              :disabled="!userModal.isAdmin && userModal.passwordless"
              :placeholder="userModal.id ? '不修改请留空…' : '输入登录密码…'"
              class="rx-input w-full px-3.5 py-2 text-base sm:text-sm disabled:opacity-50"
            />
          </div>

          <label class="flex items-center gap-2 pt-1 cursor-pointer rx-ink">
            <input
              v-model="userModal.isAdmin"
              type="checkbox"
              :disabled="userModal.isSelf || userModal.isPrimary"
              class="rounded"
            />
            <span>授予系统管理员权限（可登录本后台与管理设备）</span>
          </label>

          <label
            v-if="!userModal.isAdmin"
            class="flex items-center gap-2 cursor-pointer rx-ink-2"
          >
            <input
              v-model="userModal.passwordless"
              type="checkbox"
              @change="userModal.passwordless && (userModal.password = '')"
              class="rounded"
            />
            <span>设为免密快捷登录（仅建议在受信任内网使用）</span>
          </label>

          <div class="flex justify-end gap-2.5 pt-3 border-t border-[var(--rx-border)]">
            <button
              type="button"
              @click="userModal.visible = false"
              class="rx-btn px-4 py-2 text-xs"
            >
              取消
            </button>
            <button
              type="submit"
              :disabled="userModal.submitting"
              class="rx-btn rx-btn-primary px-5 py-2 text-xs"
            >
              {{ userModal.submitting ? '保存中…' : '保存账号' }}
            </button>
          </div>
        </form>
      </div>
    </div>

    <!-- 当前账号修改密码弹窗（需校验旧密码） -->
    <div
      v-if="pwModal.visible"
      role="dialog"
      aria-modal="true"
      aria-labelledby="owner-password-title"
      class="rx-overlay fixed inset-0 flex items-center justify-center z-50 p-4"
      @click.self="pwModal.visible = false"
    >
      <div class="rx-modal p-6 rounded-[20px] max-w-md w-full space-y-4">
        <div class="flex items-center justify-between border-b border-[var(--rx-border)] pb-3">
          <h3 id="owner-password-title" class="text-base font-bold rx-ink flex items-center gap-2">
            <Lock class="w-4 h-4 rx-primary-text" aria-hidden="true" />
            <span>修改当前账号密码</span>
          </h3>
          <button
            type="button"
            aria-label="关闭密码弹窗"
            @click="pwModal.visible = false"
            class="rx-icon-btn w-8 h-8"
          >
            <X class="w-4 h-4" aria-hidden="true" />
          </button>
        </div>

        <form class="space-y-3.5 text-xs" @submit.prevent="submitPassword">
          <div>
            <label for="owner-cur-pw" class="block rx-ink-2 mb-1.5">当前密码</label>
            <input
              ref="curPwInputRef"
              id="owner-cur-pw"
              v-model="pwModal.currentPassword"
              type="password"
              autocomplete="current-password"
              placeholder="输入当前登录密码"
              class="rx-input w-full px-3.5 py-2 text-base sm:text-sm"
            />
          </div>
          <div>
            <label for="owner-new-pw" class="block rx-ink-2 mb-1.5">新密码（至少 4 位）</label>
            <input
              id="owner-new-pw"
              v-model="pwModal.newPassword"
              type="password"
              autocomplete="new-password"
              placeholder="输入新密码"
              class="rx-input w-full px-3.5 py-2 text-base sm:text-sm"
            />
          </div>
          <div>
            <label for="owner-confirm-pw" class="block rx-ink-2 mb-1.5">确认新密码</label>
            <input
              id="owner-confirm-pw"
              v-model="pwModal.confirmPassword"
              type="password"
              autocomplete="new-password"
              placeholder="再次输入新密码"
              class="rx-input w-full px-3.5 py-2 text-base sm:text-sm"
            />
          </div>
          <label class="flex items-center gap-2 pt-1 cursor-pointer rx-ink-2">
            <input v-model="pwModal.revokeOthers" type="checkbox" class="rounded" />
            <span>修改成功后同时注销其他已登录设备（推荐）</span>
          </label>

          <div class="flex justify-end gap-2.5 pt-3 border-t border-[var(--rx-border)]">
            <button
              type="button"
              @click="pwModal.visible = false"
              class="rx-btn px-4 py-2 text-xs"
            >
              取消
            </button>
            <button
              type="submit"
              :disabled="pwModal.submitting"
              class="rx-btn rx-btn-primary px-5 py-2 text-xs"
            >
              {{ pwModal.submitting ? '保存中…' : '确认修改' }}
            </button>
          </div>
        </form>
      </div>
    </div>
  </section>
</template>
