export const getAdminToken = () => sessionStorage.getItem('token')
export const setAdminToken = token => sessionStorage.setItem('token', token)
export const clearAdminToken = () => sessionStorage.removeItem('token')

let onUnauthorized
export function setUnauthorizedHandler(handler) {
  onUnauthorized = handler
}

export async function request(url, body, options = {}) {
  const headers = { 'Content-Type': 'application/json' }
  const login = url === '/Users/AuthenticateByName'
  const token = getAdminToken()
  if (!login && token) headers['X-Emby-Token'] = token
  const response = await fetch(url, {
    ...options,
    headers,
    method: body !== undefined ? 'POST' : 'GET',
    body: body !== undefined ? JSON.stringify(body) : undefined
  })
  if (response.status === 401) {
    if (login) throw new Error('账号或密码错误，请重新输入')
    if (token === getAdminToken()) onUnauthorized()
    throw new Error('登录已失效，请重新登录')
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
  async listMedia({ keyword = '', limit = 30, offset = 0, state = 'all', favorite = false, tag = '', filter = '', sort = 'recent', seed = '0' }, options) {
    const params = { SearchTerm: keyword, Limit: limit, StartIndex: offset, State: state, Sort: sort }
    if (favorite) params.Favorite = 'true'
    if (tag) params.Tag = tag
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
  testScrapingSettings: (site) => request('/api/admin/settings/scraping/test', site ? { site } : {})
}
