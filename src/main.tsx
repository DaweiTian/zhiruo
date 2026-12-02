import React from 'react'
import ReactDOM from 'react-dom/client'
import { SessionNotifications } from '@/components/SessionNotifications'
import { Toaster } from '@/components/ui/sonner'
import { initRendererLogger } from '@/lib/logger'
import { initThemeStore } from '@/lib/useTheme'
import { installTauriApi, tauriApi } from '@/lib/tauri-api'
import App from './App.tsx'
import i18n, { initI18n } from './i18n'
import { resolveLanguage } from '@/shared/i18n'
import './index.css'

installTauriApi()
initRendererLogger()
// 所有窗口（main/overlay/session/hub/background）共用本入口，统一应用主题与强调色
initThemeStore()

const root = ReactDOM.createRoot(document.getElementById('root')!)

initI18n()
  .catch((error) => {
    console.error('[i18n] Failed to initialize, falling back to defaults.', error)
  })
  .finally(() => {
    root.render(
      <React.StrictMode>
        <App />
        <SessionNotifications />
        <Toaster />
      </React.StrictMode>,
    )

    tauriApi.onAppLanguageChanged((snapshot) => {
      const systemLanguage = typeof navigator !== 'undefined' ? navigator.language : undefined
      // 始终以 `setting` 为准本地解析：`resolved` 可能是广播前的旧值
      // （0.20 审计 high——优先信 resolved 导致切语言不生效）。只有
      // setting 仍是 "system" 时才由 resolveLanguage 借 navigator 落定。
      const resolved = resolveLanguage(snapshot?.setting ?? 'system', systemLanguage)
      void i18n.changeLanguage(resolved).catch(() => {})
      document.documentElement.lang = resolved
      // 语种落定后回推 Rust：托盘菜单措辞跟着界面语言走。
      void tauriApi.reportResolvedLanguage(resolved).catch(() => {})
    })

    // 首次解析也要上报（否则托盘只有下次语言变更才会本地化）。
    void tauriApi.reportResolvedLanguage(i18n.resolvedLanguage || i18n.language).catch(() => {})
  })
