import { useCallback, useEffect, useState } from 'react'
import { getCurrentWindow } from '@tauri-apps/api/window'
import MainLayout from './layouts/MainLayout'
import HomePage from './pages/HomePage'
import SettingsPage from './pages/SettingsPage'
import HistoryPage from './pages/HistoryPage'
import ActionHistoryPage from './pages/ActionHistoryPage'
import { AudioRecorder } from './components/AudioRecorder'
import { HUD } from './components/HUD'
import { SessionHUD } from './components/SessionHUD'
import { Hub } from './components/Hub'
import { ResultPopup } from './components/ResultPopup'
import { Picker } from './components/Picker'
import { normalizeMainRoute } from './lib/history-utils'
import { resolveWindowKind, type WindowKind } from './shared/window-kind'

function readWindowKind(): WindowKind {
  let label: string | null = null
  try {
    label = getCurrentWindow().label
  } catch {
    // Not running inside Tauri (browser preview): hash decides.
  }
  return resolveWindowKind(label, window.location.hash.slice(1))
}

function App() {
  const [windowKind] = useState<WindowKind>(() => readWindowKind())
  const [currentRoute, setCurrentRoute] = useState(() =>
    normalizeMainRoute(window.location.hash.slice(1)),
  )

  useEffect(() => {
    const handleHashChange = () => {
      setCurrentRoute(normalizeMainRoute(window.location.hash.slice(1)))
    }
    window.addEventListener('hashchange', handleHashChange)
    return () => window.removeEventListener('hashchange', handleHashChange)
  }, [])

  const handleNavigate = useCallback((path: string) => {
    setCurrentRoute(normalizeMainRoute(path))
  }, [])

  if (windowKind === 'background') {
    return <AudioRecorder />
  }

  // Standby capsule: draggable / dockable idle + latched launcher (overlay window).
  if (windowKind === 'overlay') {
    return <HUD />
  }

  // Session capsule: fixed bottom-center recording / processing / result
  // visuals (session window, shown & positioned by Rust per session start).
  if (windowKind === 'session') {
    return <SessionHUD />
  }

  // Selection quick-action hub: radial menu around the resident capsule
  // (hub window, shown & positioned by Rust on capsule right-click / side button).
  if (windowKind === 'hub') {
    return <Hub />
  }

  // Independent selection result popup: translate / polish / explain results
  // (result window — never auto-closes on blur or outside click).
  if (windowKind === 'result') {
    return <ResultPopup />
  }

  // Quick-insert picker: snippets / recent-clipboard panel (picker window,
  // toggled by the mouse side buttons and positioned next to the pointer).
  if (windowKind === 'picker') {
    return <Picker />
  }

  const getPage = () => {
    switch (currentRoute) {
      case '/settings':
        return <SettingsPage />
      case '/history':
        return <HistoryPage />
      case '/history/translate':
        return <ActionHistoryPage kind="translate" />
      case '/history/polish':
        return <ActionHistoryPage kind="polish" />
      case '/history/explain':
        return <ActionHistoryPage kind="explain" />
      default:
        return <HomePage />
    }
  }

  return (
    <MainLayout currentRoute={currentRoute} onNavigate={handleNavigate}>
      {getPage()}
    </MainLayout>
  )
}

export default App
