import i18n from 'i18next'
import { initReactI18next } from 'react-i18next'
import { DEFAULT_LANGUAGE, resolveLanguage, resources } from '@/shared/i18n'
import type { LanguageSnapshot } from '@/shared/types'

export const initI18n = async (): Promise<void> => {
  let snapshot: LanguageSnapshot | null = null

  try {
    snapshot = await window.electronAPI?.getAppLanguage?.()
  } catch (error) {
    console.warn('[i18n] Failed to load language snapshot, using default.', error)
  }

  const systemLanguage = typeof navigator !== 'undefined' ? navigator.language : DEFAULT_LANGUAGE
  // 优先用 Rust 回的 resolved（已解析过）；"system" 或旧形状快照则就地按
  // navigator.language 解析——此前只读 `snapshot.resolved`，而 Rust 回的是
  // `{language, source}`，设置页选的语言永远不生效（0.19 审计发现）。
  const setting = snapshot?.setting ?? 'system'
  const resolvedLanguage =
    snapshot?.resolved && snapshot.resolved !== 'system'
      ? snapshot.resolved
      : (resolveLanguage(setting, systemLanguage) ?? DEFAULT_LANGUAGE)

  await i18n.use(initReactI18next).init({
    resources,
    lng: resolvedLanguage,
    fallbackLng: DEFAULT_LANGUAGE,
    interpolation: {
      escapeValue: false,
    },
  })

  if (typeof document !== 'undefined') {
    document.documentElement.lang = resolvedLanguage
  }
}

export default i18n
