import { ref, computed } from 'vue'

export const THEME_STORAGE_KEY = 'rx_amane_theme_mode'
export const ACCENT_STORAGE_KEY = 'rx_amane_accent_color'

export const DEFAULT_THEME_MODE = 'system'
export const DEFAULT_ACCENT = '#10b981' // 翡翠绿 (Emerald)

export const THEME_MODES = [
  { key: 'system', label: '跟随系统', shortLabel: '自动' },
  { key: 'dark', label: '深色模式', shortLabel: '深色' },
  { key: 'light', label: '浅色模式', shortLabel: '浅色' }
]

export const QUICK_SWATCHES = [
  { hex: '#10b981', name: '翡翠绿' },
  { hex: '#6366f1', name: '星云靛紫' },
  { hex: '#2563eb', name: '冰川钴蓝' },
  { hex: '#ea580c', name: '落日珊瑚' },
  { hex: '#db2777', name: '樱绯玫瑰' },
  { hex: '#d97706', name: '影院琥珀' }
]

function clamp(v, min, max) {
  return Math.min(max, Math.max(min, v))
}

export function normalizeThemeMode(value) {
  return value === 'dark' || value === 'light' || value === 'system'
    ? value
    : DEFAULT_THEME_MODE
}

export function normalizeHex(value) {
  if (typeof value !== 'string') return DEFAULT_ACCENT
  const trimmed = value.trim().toLowerCase()
  const hex = trimmed.startsWith('#') ? trimmed.slice(1) : trimmed
  if (/^[0-9a-f]{3}$/.test(hex)) {
    return `#${hex[0]}${hex[0]}${hex[1]}${hex[1]}${hex[2]}${hex[2]}`
  }
  if (/^[0-9a-f]{6}$/.test(hex)) {
    return `#${hex}`
  }
  return DEFAULT_ACCENT
}

export function hexToRgb(hex) {
  const safe = normalizeHex(hex).slice(1)
  return {
    r: parseInt(safe.slice(0, 2), 16),
    g: parseInt(safe.slice(2, 4), 16),
    b: parseInt(safe.slice(4, 6), 16)
  }
}

export function rgbToHex(r, g, b) {
  const toHex = (n) => clamp(Math.round(n), 0, 255).toString(16).padStart(2, '0')
  return `#${toHex(r)}${toHex(g)}${toHex(b)}`
}

export function hexToHsl(hex) {
  const { r: r255, g: g255, b: b255 } = hexToRgb(hex)
  const r = r255 / 255
  const g = g255 / 255
  const b = b255 / 255
  const max = Math.max(r, g, b)
  const min = Math.min(r, g, b)
  const l = (max + min) / 2
  let h = 0
  let s = 0
  if (max !== min) {
    const d = max - min
    s = l > 0.5 ? d / (2 - max - min) : d / (max + min)
    switch (max) {
      case r:
        h = (g - b) / d + (g < b ? 6 : 0)
        break
      case g:
        h = (b - r) / d + 2
        break
      default:
        h = (r - g) / d + 4
    }
    h *= 60
  }
  return {
    h: Math.round(h) % 360,
    s: Math.round(s * 100),
    l: Math.round(l * 100)
  }
}

export function hslToHex(h, s, l) {
  const hn = ((h % 360) + 360) % 360
  const sn = clamp(s, 0, 100) / 100
  const ln = clamp(l, 0, 100) / 100
  const c = (1 - Math.abs(2 * ln - 1)) * sn
  const x = c * (1 - Math.abs(((hn / 60) % 2) - 1))
  const m = ln - c / 2
  let r = 0
  let g = 0
  let b = 0
  if (hn < 60) [r, g, b] = [c, x, 0]
  else if (hn < 120) [r, g, b] = [x, c, 0]
  else if (hn < 180) [r, g, b] = [0, c, x]
  else if (hn < 240) [r, g, b] = [0, x, c]
  else if (hn < 300) [r, g, b] = [x, 0, c]
  else [r, g, b] = [c, 0, x]
  return rgbToHex((r + m) * 255, (g + m) * 255, (b + m) * 255)
}

export function hexToHsv(hex) {
  const { r: r255, g: g255, b: b255 } = hexToRgb(hex)
  const r = r255 / 255
  const g = g255 / 255
  const b = b255 / 255
  const max = Math.max(r, g, b)
  const min = Math.min(r, g, b)
  const d = max - min
  let h = 0
  if (d !== 0) {
    if (max === r) h = ((g - b) / d + (g < b ? 6 : 0)) * 60
    else if (max === g) h = ((b - r) / d + 2) * 60
    else h = ((r - g) / d + 4) * 60
  }
  const s = max === 0 ? 0 : (d / max) * 100
  const v = max * 100
  return { h: Math.round(h) % 360, s: Math.round(s), v: Math.round(v) }
}

export function hsvToHex(h, s, v) {
  const hn = ((h % 360) + 360) % 360
  const sn = clamp(s, 0, 100) / 100
  const vn = clamp(v, 0, 100) / 100
  const c = vn * sn
  const x = c * (1 - Math.abs(((hn / 60) % 2) - 1))
  const m = vn - c
  let r = 0
  let g = 0
  let b = 0
  if (hn < 60) [r, g, b] = [c, x, 0]
  else if (hn < 120) [r, g, b] = [x, c, 0]
  else if (hn < 180) [r, g, b] = [0, c, x]
  else if (hn < 240) [r, g, b] = [0, x, c]
  else if (hn < 300) [r, g, b] = [x, 0, c]
  else [r, g, b] = [c, 0, x]
  return rgbToHex((r + m) * 255, (g + m) * 255, (b + m) * 255)
}

function relativeLuminance(hex) {
  const { r, g, b } = hexToRgb(hex)
  const toLin = (c) => {
    const s = c / 255
    return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4)
  }
  return 0.2126 * toLin(r) + 0.7152 * toLin(g) + 0.0722 * toLin(b)
}

export function contrastRatio(hexA, hexB) {
  const la = relativeLuminance(hexA)
  const lb = relativeLuminance(hexB)
  const lighter = Math.max(la, lb)
  const darker = Math.min(la, lb)
  return (lighter + 0.05) / (darker + 0.05)
}

function ensureContrastForBg(h, s, startL, fgHex, target = 4.6) {
  const fgLum = relativeLuminance(fgHex)
  const darken = fgLum > 0.5
  let l = startL
  for (let i = 0; i < 60; i++) {
    const candidate = hslToHex(h, s, l)
    if (contrastRatio(candidate, fgHex) >= target) return candidate
    l = darken ? Math.max(12, l - 1.5) : Math.min(88, l + 1.5)
  }
  return hslToHex(h, s, l)
}

export function deriveThemeTokens(accentHex, theme = 'dark') {
  const safeHex = normalizeHex(accentHex)
  const { h, s } = hexToHsl(safeHex)
  const sUi = clamp(s, 36, 92)
  const h2 = (h + 22) % 360
  const h3 = (h + 195) % 360

  const baseRgb = hexToRgb(hslToHex(h, sUi, 52))
  const rgbStr = `${baseRgb.r}, ${baseRgb.g}, ${baseRgb.b}`
  const rgb2 = hexToRgb(hslToHex(h2, clamp(sUi, 35, 86), 54))
  const rgb3 = hexToRgb(hslToHex(h3, clamp(sUi * 0.75, 25, 76), 56))

  if (theme === 'light') {
    const primary = ensureContrastForBg(h, clamp(sUi, 48, 90), 36, '#ffffff', 4.8)
    const gradStart = ensureContrastForBg(h, clamp(sUi, 50, 90), 38, '#ffffff', 4.8)
    const gradEnd = ensureContrastForBg(h2, clamp(sUi, 50, 90), 34, '#ffffff', 4.8)
    const accent2 = ensureContrastForBg(h2, clamp(sUi, 45, 85), 36, '#ffffff', 4.6)
    const accent3 = ensureContrastForBg(h3, clamp(sUi * 0.85, 40, 82), 38, '#ffffff', 4.6)
    const canvas = hslToHex(h, clamp(sUi * 0.25, 8, 22), 96)

    return {
      '--rx-canvas': canvas,
      '--rx-mesh': [
        `radial-gradient(660px circle at 8% 0%, rgba(${rgbStr}, 0.14), transparent 52%)`,
        `radial-gradient(560px circle at 92% 8%, rgba(${rgb2.r}, ${rgb2.g}, ${rgb2.b}, 0.11), transparent 50%)`,
        `radial-gradient(520px circle at 50% 100%, rgba(${rgb3.r}, ${rgb3.g}, ${rgb3.b}, 0.08), transparent 58%)`
      ].join(', '),
      '--rx-primary': primary,
      '--rx-primary-solid': primary,
      '--rx-primary-fg': '#ffffff',
      '--rx-primary-soft': `rgba(${rgbStr}, 0.11)`,
      '--rx-primary-soft-hover': `rgba(${rgbStr}, 0.18)`,
      '--rx-primary-border': `rgba(${rgbStr}, 0.30)`,
      '--rx-primary-grad': `linear-gradient(135deg, ${gradStart} 0%, ${gradEnd} 100%)`,
      '--rx-primary-shadow': `rgba(${rgbStr}, 0.30)`,
      '--rx-accent-2': accent2,
      '--rx-accent-3': accent3,
      themeColor: canvas,
      gradStart,
      gradEnd
    }
  }

  // Dark mode
  const primary = hslToHex(h, clamp(sUi, 48, 90), 64)
  const solid = hslToHex(h, clamp(sUi, 50, 90), 46)
  // Pick white text for most hues, or deep ink for bright yellow/lime hues if white contrast would require heavy darkening
  const useDarkFg = h >= 42 && h <= 78 && sUi >= 55
  const fg = useDarkFg ? '#12140d' : '#ffffff'
  const gradStart = ensureContrastForBg(h, clamp(sUi, 52, 92), useDarkFg ? 62 : 42, fg, 4.8)
  const gradEnd = ensureContrastForBg(h2, clamp(sUi, 52, 92), useDarkFg ? 56 : 38, fg, 4.8)
  const accent2 = hslToHex(h2, clamp(sUi, 45, 88), 66)
  const accent3 = hslToHex(h3, clamp(sUi * 0.85, 40, 82), 68)
  const canvas = hslToHex(h, clamp(sUi * 0.28, 12, 26), 5)

  return {
    '--rx-canvas': canvas,
    '--rx-mesh': [
      `radial-gradient(660px circle at 10% 0%, rgba(${rgbStr}, 0.22), transparent 55%)`,
      `radial-gradient(560px circle at 92% 8%, rgba(${rgb2.r}, ${rgb2.g}, ${rgb2.b}, 0.16), transparent 52%)`,
      `radial-gradient(520px circle at 52% 100%, rgba(${rgb3.r}, ${rgb3.g}, ${rgb3.b}, 0.11), transparent 58%)`
    ].join(', '),
    '--rx-primary': primary,
    '--rx-primary-solid': solid,
    '--rx-primary-fg': fg,
    '--rx-primary-soft': `rgba(${rgbStr}, 0.17)`,
    '--rx-primary-soft-hover': `rgba(${rgbStr}, 0.26)`,
    '--rx-primary-border': `rgba(${rgbStr}, 0.40)`,
    '--rx-primary-grad': `linear-gradient(135deg, ${gradStart} 0%, ${gradEnd} 100%)`,
    '--rx-primary-shadow': `rgba(${rgbStr}, 0.42)`,
    '--rx-accent-2': accent2,
    '--rx-accent-3': accent3,
    themeColor: canvas,
    gradStart,
    gradEnd
  }
}

export function resolveEffectiveTheme(mode, systemPrefersDark = true) {
  const normalized = normalizeThemeMode(mode)
  if (normalized === 'dark' || normalized === 'light') return normalized
  return systemPrefersDark ? 'dark' : 'light'
}

function readStorage(key) {
  try {
    if (typeof localStorage !== 'undefined') {
      return localStorage.getItem(key)
    }
  } catch {
    // 忽略隐私模式下 localStorage 异常
  }
  return null
}

function writeStorage(key, value) {
  try {
    if (typeof localStorage !== 'undefined') {
      localStorage.setItem(key, value)
    }
  } catch {
    // 忽略隐私模式下 localStorage 异常
  }
}

function getSystemPrefersDark() {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
    return true
  }
  return window.matchMedia('(prefers-color-scheme: dark)').matches
}

const themeMode = ref(normalizeThemeMode(readStorage(THEME_STORAGE_KEY)))
const accentColor = ref(normalizeHex(readStorage(ACCENT_STORAGE_KEY)))
const systemDark = ref(getSystemPrefersDark())

const resolvedTheme = computed(() => resolveEffectiveTheme(themeMode.value, systemDark.value))

let mediaQueryBound = false

export function applyThemeToDocument(theme = resolvedTheme.value, hex = accentColor.value) {
  if (typeof document === 'undefined') return
  const root = document.documentElement
  const safeTheme = theme === 'light' ? 'light' : 'dark'
  const safeHex = normalizeHex(hex)
  const tokens = deriveThemeTokens(safeHex, safeTheme)

  root.dataset.theme = safeTheme
  root.dataset.accent = safeHex
  root.classList.toggle('dark', safeTheme === 'dark')
  root.style.colorScheme = safeTheme

  for (const [key, value] of Object.entries(tokens)) {
    if (key.startsWith('--rx-')) {
      root.style.setProperty(key, value)
    }
  }

  const colorSchemeMeta = document.querySelector('meta[name="color-scheme"]')
  if (colorSchemeMeta) {
    colorSchemeMeta.setAttribute('content', safeTheme)
  }
  const themeColorMeta = document.querySelector('meta[name="theme-color"]')
  if (themeColorMeta) {
    themeColorMeta.setAttribute('content', tokens.themeColor)
  }
}

function ensureSystemListener() {
  if (mediaQueryBound || typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
    return
  }
  mediaQueryBound = true
  const mql = window.matchMedia('(prefers-color-scheme: dark)')
  const handleChange = (e) => {
    systemDark.value = e.matches
    applyThemeToDocument(resolvedTheme.value, accentColor.value)
  }
  if (typeof mql.addEventListener === 'function') {
    mql.addEventListener('change', handleChange)
  } else if (typeof mql.addListener === 'function') {
    mql.addListener(handleChange)
  }
}

export function setThemeMode(nextMode) {
  const normalized = normalizeThemeMode(nextMode)
  themeMode.value = normalized
  writeStorage(THEME_STORAGE_KEY, normalized)
  applyThemeToDocument(resolvedTheme.value, accentColor.value)
}

export function toggleLightDark() {
  setThemeMode(resolvedTheme.value === 'dark' ? 'light' : 'dark')
}

/** 实时拖动预览（不频繁写入 localStorage） */
export function previewAccentColor(nextHex) {
  const normalized = normalizeHex(nextHex)
  accentColor.value = normalized
  applyThemeToDocument(resolvedTheme.value, normalized)
}

/** 确认并持久化主题色 */
export function setAccentColor(nextHex) {
  const normalized = normalizeHex(nextHex)
  accentColor.value = normalized
  writeStorage(ACCENT_STORAGE_KEY, normalized)
  applyThemeToDocument(resolvedTheme.value, normalized)
}

export function resetAccentColor() {
  setAccentColor(DEFAULT_ACCENT)
}

export function initTheme() {
  ensureSystemListener()
  applyThemeToDocument(resolvedTheme.value, accentColor.value)
}

export function useTheme() {
  ensureSystemListener()
  return {
    themeMode,
    accentColor,
    resolvedTheme,
    themeModes: THEME_MODES,
    quickSwatches: QUICK_SWATCHES,
    defaultAccent: DEFAULT_ACCENT,
    setThemeMode,
    toggleLightDark,
    previewAccentColor,
    setAccentColor,
    resetAccentColor,
    initTheme
  }
}
