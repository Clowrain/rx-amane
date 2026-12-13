const TOKEN_STORAGE_KEY = 'rx_amane_admin_token'
const DEVICE_ID_STORAGE_KEY = 'rx_amane_web_device_id'

export function getAdminToken() {
  try {
    const token = localStorage.getItem(TOKEN_STORAGE_KEY)
    if (token) return token
    const legacy = sessionStorage.getItem('token')
    if (legacy) {
      localStorage.setItem(TOKEN_STORAGE_KEY, legacy)
      sessionStorage.removeItem('token')
      return legacy
    }
    return null
  } catch {
    return null
  }
}

export function setAdminToken(token) {
  try {
    if (token) localStorage.setItem(TOKEN_STORAGE_KEY, token)
    else localStorage.removeItem(TOKEN_STORAGE_KEY)
    sessionStorage.removeItem('token')
  } catch {}
}

export function clearAdminToken() {
  try {
    localStorage.removeItem(TOKEN_STORAGE_KEY)
    sessionStorage.removeItem('token')
  } catch {}
}

function getWebDeviceId() {
  try {
    let deviceId = localStorage.getItem(DEVICE_ID_STORAGE_KEY)
    if (!deviceId) {
      deviceId = typeof crypto?.randomUUID === 'function'
        ? crypto.randomUUID()
        : `web-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`
      localStorage.setItem(DEVICE_ID_STORAGE_KEY, deviceId)
    }
    return deviceId
  } catch {
    return 'rx-amane-web'
  }
}

function buildEmbyAuthHeader() {
  return `MediaBrowser Client="RX-Amane Web", Device="Browser", DeviceId="${getWebDeviceId()}", Version="0.1.0"`
}

let onUnauthorized
export function setUnauthorizedHandler(handler) {
  onUnauthorized = handler
}

export async function request(url, body, options = {}) {
  const headers = {
    'Content-Type': 'application/json',
    'X-Emby-Authorization': buildEmbyAuthHeader()
  }
  const login = url === '/Users/AuthenticateByName'
  const token = getAdminToken()
  if (!login && token) headers['X-Emby-Token'] = token
  const response = await fetch(url, {
    ...options,
    headers,
    method: options.method || (body !== undefined ? 'POST' : 'GET'),
    body: body !== undefined ? JSON.stringify(body) : undefined
  })
  if (response.status === 401 || response.status === 403) {
    const errText = await response.text().catch(() => '')
    if (login) throw new Error(errText || '账号或密码错误，请重新输入')
    const message = errText || (response.status === 403 ? '当前账户无权访问管理控制台' : '登录已失效，请重新登录')
    if (token && token === getAdminToken()) {
      clearAdminToken()
      onUnauthorized?.(message)
    }
    throw new Error(message)
  }
  if (response.status === 409) {
    const data = await response.json().catch(() => null)
    const err = new Error(
      data?.message || (url.endsWith('/bind') ? '该版本的段号已被占用' : '目录正在扫描')
    )
    err.status = 409
    err.data = data
    throw err
  }
  if (!response.ok) {
    const text = await response.text().catch(() => '')
    throw new Error(text || '请求失败（' + response.status + '）')
  }
  if (response.status !== 204) return response.json()
}

export const adminApi = {
  async login(Username, Pw) {
    const data = await request('/Users/AuthenticateByName', { Username, Pw })
    return { token: data.AccessToken, user: data.User }
  },
  getMe: () => request('/api/admin/auth/me'),
  logout: () => request('/Sessions/Logout', {}),
  async listMedia({ keyword = '', limit = 30, offset = 0, state = 'all', favorite = false, tag = '', library = '', filter = '', sort = 'recent', seed = '0' }, options) {
    const params = { SearchTerm: keyword, Limit: limit, StartIndex: offset, State: state, Sort: sort }
    if (favorite) params.Favorite = 'true'
    if (tag) params.Tag = tag
    if (library) params.Library = library
    if (filter) params.Filter = filter
    if (sort === 'random') params.Seed = String(seed)
    const query = new URLSearchParams(params)
    const data = await request('/api/admin/works?' + query, undefined, options)
    return { items: data.Items, total: data.TotalRecordCount }
  },
  listTags: () => request('/api/admin/tags'),
  toggleFavorite: (id, favorite) => request(`/api/admin/works/${id}/favorite`, favorite === undefined ? {} : { favorite }),
  updateCustomTags: (id, payload) => request(`/api/admin/works/${id}/custom-tags`, payload),
  batchUpdateWorks: (payload) => request('/api/admin/works/batch', payload),
  imageUrl(itemId, type = 'Primary', rev = 1, format = null) {
    const token = getAdminToken() || ''
    const fmt = format ? `&format=${encodeURIComponent(format)}` : ''
    return `/Items/${itemId}/Images/${type}?rev=${rev || 1}${fmt}&api_key=${encodeURIComponent(token)}`
  },
  workDetail: (id, options) => request(`/api/admin/works/${id}`, undefined, options),
  triggerScrape: (id, kind) => request(`/api/admin/works/${id}/scrape`, { kind }),
  updateFieldLock: (id, payload) => request(`/api/admin/works/${id}/fields`, payload),
  renumberWork: (id, payload) => request(`/api/admin/works/${id}/renumber`, payload),
  listTasks: () => request('/api/admin/tasks'),
  retryTask: (id) => request(`/api/admin/tasks/${id}/retry`, {}),
  rescrapeAll: () => request('/api/admin/tasks/rescrape-all', {}),
  searchSubtitles: (fileId) => request(`/api/admin/files/${fileId}/subtitles/search`),
  bindSubtitle: (fileId, candidateId) => request(`/api/admin/files/${fileId}/subtitles/bind`, { candidate_id: candidateId }),
  getScrapingSettings: () => request('/api/admin/settings/scraping'),
  saveScrapingSettings: (cfg) => request('/api/admin/settings/scraping', cfg),
  getSyncSettings: () => request('/api/admin/settings/sync'),
  saveSyncSettings: (cfg) => request('/api/admin/settings/sync', cfg),
  scanAllRoots: () => request('/api/admin/roots/scan-all', {}),
  testScrapingSettings: (site) => request('/api/admin/settings/scraping/test', site ? { site } : {}),
  getCacheStats: () => request('/api/admin/cache/stats'),
  cleanupCache: (mode = 'orphans') => request('/api/admin/cache/cleanup', { mode }),
  listActiveSessions: () => request('/api/admin/sessions'),
  listUsersAndSessions: () => request('/api/admin/users'),
  saveUser: (payload) => request('/api/admin/users', payload),
  deleteUser: (userId) => request(`/api/admin/users/${encodeURIComponent(userId)}`, undefined, { method: 'DELETE' }),
  changePassword: (payload) => request('/api/admin/auth/password', payload),
  revokeToken: (tokenId) => request(`/api/admin/tokens/${encodeURIComponent(tokenId)}`, undefined, { method: 'DELETE' }),
  revokeDevice: (deviceId) => request('/api/admin/sessions/revoke', { device_id: deviceId }),
  revokeOtherSessions: () => request('/api/admin/sessions/revoke-others', {})
}
