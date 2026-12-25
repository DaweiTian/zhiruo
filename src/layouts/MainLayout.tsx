import { ReactNode, useCallback, useLayoutEffect, useRef, useState } from 'react'
import {
  BookOpen,
  ChevronLeft,
  ChevronRight,
  Home,
  Languages,
  Mic,
  Settings,
  Sparkles,
  Rocket,
  Leaf,
  Briefcase,
  type LucideIcon,
} from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { cn } from '@/lib/utils'
import { useTheme, THEME_OPTIONS, type Theme } from '@/lib/useTheme'
import TitleBar from '@/components/TitleBar'
import { SegmentDisplay } from '@/components/SegmentDisplay'
import { ChangelogDialog } from '@/components/ChangelogDialog'

interface MainLayoutProps {
  children: ReactNode
  currentRoute: string
  onNavigate?: (path: string) => void
}

const THEME_ICONS: Record<Theme, LucideIcon> = {
  scifi: Rocket,
  fresh: Leaf,
  business: Briefcase,
}

const SIDEBAR_COLLAPSED_KEY = 'vk-sidebar-collapsed'

function getInitialCollapsed(): boolean {
  try {
    return localStorage.getItem(SIDEBAR_COLLAPSED_KEY) === 'true'
  } catch {
    return false
  }
}

function persistCollapsed(collapsed: boolean) {
  try {
    localStorage.setItem(SIDEBAR_COLLAPSED_KEY, String(collapsed))
  } catch {
    /* ignore */
  }
}

export default function MainLayout({ children, currentRoute, onNavigate }: MainLayoutProps) {
  const { t } = useTranslation()
  const { theme, setTheme } = useTheme()
  const [collapsed, setCollapsed] = useState(getInitialCollapsed)
  const [changelogOpen, setChangelogOpen] = useState(false)
  const scrollContainerRef = useRef<HTMLDivElement>(null)

  // 路由切换时在绘制前同步归零滚动位置，避免上一个长列表的残留 scrollTop
  // 影响新历史标签页的虚拟列表首帧位置或触发 ResizeObserver 误补偿。
  useLayoutEffect(() => {
    if (scrollContainerRef.current) {
      scrollContainerRef.current.scrollTop = 0
    }
  }, [currentRoute])

  const navigate = useCallback(
    (path: string) => {
      const normalizedCurrent = currentRoute === '' || currentRoute === '/' ? '/home' : currentRoute
      if (normalizedCurrent === path) return
      if (onNavigate) {
        onNavigate(path)
      }
      const nextHash = `#${path}`
      if (window.location.hash !== nextHash) {
        window.location.hash = path
      }
    },
    [currentRoute, onNavigate],
  )

  const toggleCollapsed = useCallback(() => {
    setCollapsed((prev) => {
      const next = !prev
      persistCollapsed(next)
      return next
    })
  }, [])

  const primaryNavItems = [
    { path: '/home', label: t('nav.home'), icon: Home },
    { path: '/settings', label: t('nav.settings'), icon: Settings },
  ]

  const historyNavItems = [
    { path: '/history', label: t('nav.history'), icon: Mic },
    { path: '/history/translate', label: t('nav.historyTranslate'), icon: Languages },
    { path: '/history/polish', label: t('nav.historyPolish'), icon: Sparkles },
    { path: '/history/explain', label: t('nav.historyExplain'), icon: BookOpen },
  ]

  const isRouteActive = (itemPath: string): boolean => {
    const normalized = currentRoute === '' || currentRoute === '/' ? '/home' : currentRoute
    if (itemPath === '/history') {
      return normalized === '/history' || normalized === '/history/voice'
    }
    return normalized === itemPath
  }

  const renderNavButton = (item: { path: string; label: string; icon: LucideIcon }) => {
    const Icon = item.icon
    const isActive = isRouteActive(item.path)
    return (
      <button
        key={item.path}
        type="button"
        onClick={() => navigate(item.path)}
        aria-label={item.label}
        title={item.label}
        aria-current={isActive ? 'page' : undefined}
        className={cn(
          'no-drag relative flex cursor-pointer items-center rounded-[10px] transition-colors',
          collapsed ? 'h-10 w-10 justify-center p-0' : 'gap-3 px-3 py-2 text-[13.5px] font-medium',
          isActive
            ? 'bg-sidebar-accent text-sidebar-accent-foreground'
            : 'text-sidebar-foreground/70 hover:bg-accent hover:text-sidebar-foreground',
        )}
      >
        {!collapsed && (
          <span
            aria-hidden="true"
            className={cn(
              'absolute -left-3.5 top-1/2 h-5 w-[3px] -translate-y-1/2 rounded-r-full bg-primary transition-[opacity,transform] duration-150',
              isActive ? 'scale-y-100 opacity-100' : 'scale-y-50 opacity-0',
            )}
          />
        )}
        <Icon className={cn('opacity-90', collapsed ? 'h-5 w-5' : 'h-[18px] w-[18px]')} />
        {!collapsed && <span className="truncate">{item.label}</span>}
      </button>
    )
  }

  return (
    <div className="flex h-screen flex-col bg-sidebar">
      {/* 自定义标题栏，覆盖整个窗口顶部 */}
      <TitleBar />

      <div className="flex flex-1 overflow-hidden">
        {/* 左侧边栏与折叠按钮容器，作为一个整体悬浮在主内容之上 */}
        {/* 几何：主内容的左 gutter（原 main pl-3）并入侧栏宽度——折叠态图标才在
            可见侧栏条带里真正居中；aside 右缘即主内容卡片左边界（分界线）。 */}
        <div className="relative z-20 flex shrink-0">
          <aside
            className={cn(
              'relative flex h-full flex-col bg-sidebar pb-4 transition-[width,padding] duration-200 ease-[cubic-bezier(0.23,1,0.32,1)]',
              collapsed ? 'w-[60px] overflow-hidden' : 'w-[232px] overflow-hidden pl-3.5 pr-3',
            )}
          >
            <div className="flex flex-1 flex-col">
              {/* 导航 */}
              <nav
                className={cn(
                  'flex flex-col pt-1',
                  collapsed ? 'items-center gap-2' : 'items-stretch gap-1',
                )}
              >
                {primaryNavItems.map(renderNavButton)}

                {/* 历史记录分组：语音识别历史 / 翻译历史 / 润色历史 / 解释说明历史 */}
                {collapsed ? (
                  <div className="my-1 h-px w-7 bg-sidebar-border/70" aria-hidden="true" />
                ) : (
                  <div className="mt-3.5 mb-0.5 px-3 text-[11px] font-semibold uppercase tracking-[0.08em] text-sidebar-foreground/45">
                    {t('nav.historyGroup')}
                  </div>
                )}

                {historyNavItems.map(renderNavButton)}
              </nav>

              <div className="flex-1" />

              {/* 版本 + 主题切换 - 折叠态隐藏 */}
              <div
                className={cn(
                  'mt-3 flex items-center justify-between gap-2 px-1 transition-opacity duration-200',
                  collapsed ? 'invisible opacity-0' : 'opacity-100',
                )}
                aria-hidden={collapsed}
              >
                <button
                  type="button"
                  onClick={() => setChangelogOpen(true)}
                  title={t('changelog.openTitle')}
                  className="vk-seg-plate no-drag cursor-pointer transition-opacity hover:opacity-90"
                  aria-label={t('changelog.openTitle')}
                >
                  <span className="vk-seg-plate-tag">V</span>
                  <SegmentDisplay value={__APP_VERSION__ ?? ''} />
                </button>
                <div className="no-drag flex shrink-0 items-center gap-0.5 rounded-full border bg-secondary p-0.5">
                  {THEME_OPTIONS.map((option) => {
                    const Icon = THEME_ICONS[option.id]
                    return (
                      <button
                        key={option.id}
                        type="button"
                        onClick={() => setTheme(option.id)}
                        title={t(option.nameKey)}
                        aria-label={t(option.nameKey)}
                        aria-pressed={theme === option.id}
                        className={cn(
                          'grid h-[22px] w-[26px] cursor-pointer place-items-center rounded-full transition-colors',
                          theme === option.id
                            ? 'bg-card text-primary shadow-sm'
                            : 'text-muted-foreground hover:text-foreground',
                        )}
                      >
                        <Icon className="h-[13px] w-[13px]" />
                      </button>
                    )
                  })}
                </div>
              </div>
            </div>

            <ChangelogDialog open={changelogOpen} onOpenChange={setChangelogOpen} />
          </aside>

          {/* 折叠/展开按钮：窄圆角竖条，吸附在侧栏与主内容的分界线（卡片左边界）上 */}
          {/* 几何：aside 右缘 = 卡片左边界（gutter 已并入侧栏），按钮半压分界线
              （translate-x-1/2），不再向内容区凸出圆形把手、不给侧栏添宽度感。 */}
          <button
            type="button"
            onClick={toggleCollapsed}
            aria-label={t(collapsed ? 'nav.expandSidebar' : 'nav.collapseSidebar')}
            title={t(collapsed ? 'nav.expandSidebar' : 'nav.collapseSidebar')}
            aria-expanded={!collapsed}
            className="no-drag absolute right-0 top-1/2 z-50 flex h-9 w-3.5 -translate-y-1/2 translate-x-1/2 cursor-pointer items-center justify-center rounded-full border border-primary/20 bg-primary text-primary-foreground shadow-md transition-transform duration-200 ease-[cubic-bezier(0.23,1,0.32,1)] hover:scale-110 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-primary/60"
          >
            {collapsed ? (
              <ChevronRight className="h-2.5 w-2.5" strokeWidth={2.5} />
            ) : (
              <ChevronLeft className="h-2.5 w-2.5" strokeWidth={2.5} />
            )}
          </button>
        </div>

        {/* 右侧内容（左 gutter 已并入侧栏，这里只留上/右/下边距；`min-w-0` 防止内部宽内容撑破窗口右缘） */}
        <main className="min-w-0 flex-1 py-3 pr-3">
          <div className="h-full overflow-hidden rounded-2xl border bg-background">
            <div ref={scrollContainerRef} className="vk-scroll h-full overflow-y-auto">
              {children}
            </div>
          </div>
        </main>
      </div>
    </div>
  )
}
