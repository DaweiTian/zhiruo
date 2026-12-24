import { ReactNode, Suspense, lazy, useEffect, useMemo, useRef, useState } from 'react'
import { Languages, Mic, Hash, Sparkles, TrendingUp } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { toast } from 'sonner'

import { VoiceWave } from '@/components/VoiceWave'
import { HotkeyKeys } from '@/components/HotkeyKeys'
import StatsOverview from '@/components/StatsOverview'
import ToolUsagePanel from '@/components/ToolUsagePanel'
import ActivityCalendar from '@/components/ActivityCalendar'
import HourHeatmap from '@/components/HourHeatmap'
import BadgeGrid from '@/components/BadgeGrid'
import {
  buildDateKey,
  computeBadges,
  computeStats,
  type HistoryItem,
  type StoredDictationStats,
} from '@/lib/stats'
import type { ActionHistoryItem, ActionHistoryKind } from '@/shared/types'
import { useStatFormatters } from '@/lib/useStatFormatters'

// recharts 体量大：拆成独立 chunk，进入视口再加载（功能方案设计 3.3）。
const InteractiveCharts = lazy(() => import('@/components/InteractiveCharts'))

function greetingKey(): string {
  const hour = new Date().getHours()
  if (hour < 6) return 'night'
  if (hour < 12) return 'morning'
  if (hour < 18) return 'afternoon'
  return 'evening'
}

/**
 * Hero 数字的计数动画：从上一次显示值缓动到最新值（首屏从 0 起）。
 * 尊重 `prefers-reduced-motion`（跳过缓动、单帧落位）；卸载/中断不产生多余渲染。
 */
function useCountUp(target: number, duration = 700): number {
  const [display, setDisplay] = useState(0)
  const displayRef = useRef(0)

  useEffect(() => {
    const from = displayRef.current
    if (from === target) return
    const reduce = window.matchMedia('(prefers-reduced-motion: reduce)').matches
    let raf = 0
    const start = performance.now()
    const tick = (now: number) => {
      const p = reduce ? 1 : Math.min(1, (now - start) / duration)
      const eased = 1 - Math.pow(1 - p, 3)
      const next = Math.round(from + (target - from) * eased)
      displayRef.current = next
      setDisplay(next)
      if (p < 1) raf = requestAnimationFrame(tick)
    }
    raf = requestAnimationFrame(tick)
    return () => {
      // 只取消帧，不动 displayRef：tick 已维护它为「当前显示值」，
      // 目标变化时新动画从此值接续，数字不跳变。
      cancelAnimationFrame(raf)
    }
  }, [target, duration])

  return display
}

/** 计数动画的叶子组件：每帧 setState 只重渲自身，不牵动整页（含 recharts 图表）。 */
function AnimatedCount({ target }: { target: number }) {
  const { formatNumber } = useStatFormatters()
  return <>{formatNumber(useCountUp(target))}</>
}

function SectionLabel({ children, aside }: { children: ReactNode; aside?: ReactNode }) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-2">
      <div className="flex items-center gap-2 text-[11px] font-semibold tracking-[0.06em] text-muted-foreground">
        <span className="h-1.5 w-1.5 rounded-full bg-primary" />
        {children}
      </div>
      {aside}
    </div>
  )
}

function MiniStat({
  icon,
  value,
  label,
  sub,
}: {
  icon: ReactNode
  value: string
  label: string
  sub?: ReactNode
}) {
  return (
    <div className="flex min-w-0 flex-col justify-center gap-1 bg-card px-4 py-3.5">
      <div className="flex items-center gap-1.5 text-[11px] font-medium text-muted-foreground">
        <span className="shrink-0 text-primary/70">{icon}</span>
        <span className="truncate">{label}</span>
      </div>
      <div className="tnum truncate font-display text-[19px] font-semibold tracking-tight text-foreground">
        {value}
      </div>
      {sub ? <div className="truncate text-[10.5px] text-muted-foreground">{sub}</div> : null}
    </div>
  )
}

function ChartsPlaceholder() {
  return (
    <div className="overflow-hidden rounded-2xl border bg-card">
      <div className="h-[360px] animate-pulse bg-muted/30" />
    </div>
  )
}

/** 图表进视口再挂载：IntersectionObserver 触发 lazy chunk 加载。 */
function LazyInteractiveCharts({
  historyItems,
  dailyCombined,
  hasAnyActions,
  loading,
}: {
  historyItems: HistoryItem[]
  dailyCombined: ReturnType<typeof computeStats>['actions']['daily']
  hasAnyActions: boolean
  loading: boolean
}) {
  const hostRef = useRef<HTMLDivElement>(null)
  const [visible, setVisible] = useState(false)

  useEffect(() => {
    if (visible) return
    const el = hostRef.current
    if (!el) return
    if (typeof IntersectionObserver === 'undefined') {
      const handle = window.setTimeout(() => setVisible(true), 0)
      return () => window.clearTimeout(handle)
    }
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) {
          setVisible(true)
          observer.disconnect()
        }
      },
      { rootMargin: '240px' },
    )
    observer.observe(el)
    return () => observer.disconnect()
  }, [visible])

  return (
    <div ref={hostRef} className="min-w-0">
      {visible ? (
        <Suspense fallback={<ChartsPlaceholder />}>
          <InteractiveCharts
            historyItems={historyItems}
            dailyCombined={dailyCombined}
            hasAnyActions={hasAnyActions}
            loading={loading}
          />
        </Suspense>
      ) : (
        <ChartsPlaceholder />
      )}
    </div>
  )
}

const ACTION_KINDS_TO_FETCH: readonly ActionHistoryKind[] = ['translate', 'polish', 'explain']

export default function HomePage() {
  const { t } = useTranslation()
  const { formatNumber, formatTokens, formatDuration, formatDurationPrecise } = useStatFormatters()
  const [pttKey, setPttKey] = useState('')
  const [historyItems, setHistoryItems] = useState<HistoryItem[]>([])
  const [actionHistoryItems, setActionHistoryItems] = useState<ActionHistoryItem[]>([])
  const [storedStats, setStoredStats] = useState<StoredDictationStats | null>(null)
  const [loading, setLoading] = useState(true)

  useEffect(() => {
    window.electronAPI
      .getConfig()
      .then((config) => setPttKey(config?.hotkey?.pttKey ?? ''))
      .catch((error) => {
        console.error('Failed to load config:', error)
        toast.error(t('notification.errorFallback'), { id: 'home-config-load' })
      })
  }, [t])

  useEffect(() => {
    let active = true
    // 请求序守卫：并发 reload（转写 / 工具动作事件触发）时旧响应不得覆盖新数据
    let requestSeq = 0
    let refreshTimer = 0
    const loadData = async (showLoading = true) => {
      const seq = ++requestSeq
      try {
        if (showLoading) setLoading(true)
        // 并行拉取语音识别历史、累计统计与三类 AI 动作历史（各自容错，单接口异常不拖垮其余统计）。
        const [data, stored, ...actionLists] = await Promise.all([
          window.electronAPI.getHistory().catch((error) => {
            console.error('Failed to load history:', error)
            if (active && seq === requestSeq) {
              toast.error(t('history.loadFailed'), { id: 'home-history-load' })
            }
            return null
          }),
          window.electronAPI.getStats().catch((error) => {
            console.error('Failed to load stored stats:', error)
            return null
          }),
          ...ACTION_KINDS_TO_FETCH.map((kind) =>
            window.electronAPI.getActionHistory
              ? window.electronAPI.getActionHistory(kind).catch(() => [])
              : Promise.resolve([]),
          ),
        ])
        if (active && seq === requestSeq) {
          if (data) setHistoryItems(data)
          if (stored) setStoredStats(stored)
          setActionHistoryItems(actionLists.flat())
        }
      } catch (error) {
        console.error('Failed to load home data:', error)
        toast.error(t('history.loadFailed'), { id: 'home-history-load' })
      } finally {
        if (active && showLoading && seq === requestSeq) setLoading(false)
      }
    }
    const scheduleSilentRefresh = () => {
      window.clearTimeout(refreshTimer)
      refreshTimer = window.setTimeout(() => {
        void loadData(false)
      }, 100)
    }
    void loadData()
    const unsubTranscription = window.electronAPI.onTranscription(() => {
      scheduleSilentRefresh()
    })
    const unsubHistory = window.electronAPI.onHistoryUpdated?.(() => {
      scheduleSilentRefresh()
    })
    const unsubActionHistory = window.electronAPI.onActionHistoryUpdated?.(() => {
      scheduleSilentRefresh()
    })
    const unsubStats = window.electronAPI.onStatsUpdated?.(() => {
      scheduleSilentRefresh()
    })
    const unsubConfig = window.electronAPI.onConfigUpdated?.((nextConfig) => {
      setPttKey(nextConfig?.hotkey?.pttKey ?? '')
      scheduleSilentRefresh()
    })
    return () => {
      active = false
      window.clearTimeout(refreshTimer)
      unsubTranscription()
      unsubHistory?.()
      unsubActionHistory?.()
      unsubStats?.()
      unsubConfig?.()
    }
  }, [t])

  const stats = useMemo(
    () => computeStats(historyItems, storedStats, 7, actionHistoryItems),
    [historyItems, storedStats, actionHistoryItems],
  )
  const badges = useMemo(() => computeBadges(stats), [stats])
  const deltaPercent =
    stats.recentDeltaPercent === null
      ? null
      : Math.max(-999, Math.min(999, stats.recentDeltaPercent))
  const isMac = window.electronAPI.platform === 'darwin'
  const effectivePtt = pttKey || (isMac ? 'Alt' : 'Control+Shift+Space')
  const hasAnyActions = stats.actions.totalCalls > 0
  const todayKey = buildDateKey(new Date())
  const todayActionPoint = stats.actions.daily[todayKey]
  const todayDurationLabel =
    stats.todayDuration > 0 ? formatDurationPrecise(stats.todayDuration) : formatDuration(0)

  return (
    <div className="mx-auto min-w-0 max-w-[980px] px-5 py-7 lg:px-6">
      {/* 页头 */}
      <header className="vk-rise">
        <span className="inline-flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-[0.14em] text-primary">
          <Mic className="h-3 w-3" />
          {t('home.eyebrow')}
        </span>
        <h1 className="mt-2 font-display text-[28px] font-bold tracking-tight text-foreground">
          {t(`home.greeting.${greetingKey()}`)}
        </h1>
        <p className="mt-1.5 flex items-center gap-2 text-[13px] text-muted-foreground">
          {t('home.subtitle')}
          {loading && <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-primary" />}
        </p>
      </header>

      {/* 语音控制台 */}
      <section className="vk-rise relative mt-6 overflow-hidden rounded-2xl border bg-card shadow-xs">
        <div className="pointer-events-none absolute -top-20 right-[8%] h-52 w-80 rounded-full bg-[radial-gradient(closest-side,color-mix(in_oklch,var(--primary)_16%,transparent),transparent)]" />
        <div className="relative flex flex-wrap items-center gap-x-5 gap-y-4 px-5 py-5 lg:px-6">
          <div className="relative grid h-12 w-12 shrink-0 place-items-center rounded-full border border-primary/30 bg-primary/10 text-primary">
            <Mic className="h-5 w-5" />
          </div>
          <div className="min-w-[150px] flex-1">
            <div className="flex items-center gap-1.5 text-[11px] font-medium text-primary">
              <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-primary" />
              {t('home.hero.standby')}
            </div>
            <h2 className="mt-1 text-[15px] font-semibold text-foreground">
              {t('home.hero.holdToTalk')}
            </h2>
            <p className="mt-0.5 text-xs leading-relaxed text-muted-foreground">
              {t('home.hero.holdHint')}
            </p>
          </div>
          <div className="ml-auto flex w-full flex-wrap items-center gap-x-4 gap-y-3 sm:w-auto">
            <div className="shrink-0 rounded-xl border bg-secondary/50 px-3 py-2.5">
              <HotkeyKeys value={effectivePtt} />
            </div>
            <div className="h-9 w-[150px] shrink-0 text-primary/70">
              <VoiceWave bars={30} active level={0.6} />
            </div>
          </div>
        </div>
      </section>

      {/* 今日 */}
      <div className="vk-rise mt-7" style={{ animationDelay: '60ms' }}>
        <SectionLabel>{t('home.section.today')}</SectionLabel>
        <div className="mt-3 overflow-hidden rounded-2xl border bg-border/60">
          <div className="grid gap-px md:grid-cols-[1.05fr_1.75fr]">
            {/* 英雄数字：今日字数 */}
            <div className="flex flex-col justify-center bg-card px-5 py-6">
              <div className="flex items-center gap-2 text-[11px] font-semibold text-muted-foreground">
                {t('home.stats.todayCharacters')}
                <span className="h-px w-8 rounded-full bg-primary/70" />
              </div>
              <div className="mt-2 flex items-baseline gap-2">
                <span className="tnum font-display text-[42px] font-bold leading-none tracking-tight text-foreground sm:text-[50px]">
                  <AnimatedCount target={stats.todayCharacters} />
                </span>
                <span className="text-[16px] font-semibold text-muted-foreground">
                  {t('home.charUnit')}
                </span>
              </div>
            </div>
            {/* 今日次级指标：2×2 网格（录音 / 工具调用 / Token / 近 7 天周环比） */}
            <div className="grid grid-cols-2 gap-px bg-border/60">
              <MiniStat
                icon={<Hash className="h-3 w-3" />}
                value={`${formatNumber(stats.todaySessions)} ${t('home.stats.totalCalls')}`}
                label={t('home.stats.todaySessions')}
                sub={todayDurationLabel}
              />
              <MiniStat
                icon={<Languages className="h-3 w-3" />}
                value={`${formatNumber(stats.actions.todayCalls)} ${t('home.stats.totalCalls')}`}
                label={t('home.stats.todayToolCalls')}
                sub={t('home.stats.todayToolBreakdown', {
                  translate: formatNumber(todayActionPoint?.translateCalls ?? 0),
                  polish: formatNumber(todayActionPoint?.polishCalls ?? 0),
                  explain: formatNumber(todayActionPoint?.explainCalls ?? 0),
                })}
              />
              <MiniStat
                icon={<Sparkles className="h-3 w-3" />}
                value={formatTokens(stats.actions.todayTokens)}
                label={t('home.stats.todayTokens')}
                sub={t('home.stats.todayHubTokensSub', {
                  tokens: formatTokens(stats.actions.todayHubTokens),
                })}
              />
              <MiniStat
                icon={<TrendingUp className="h-3 w-3" />}
                value={formatNumber(stats.recentCharacters)}
                label={t('home.recent7')}
                sub={
                  deltaPercent === null
                    ? undefined
                    : deltaPercent > 0
                      ? t('home.stats.weekDelta.up', { percent: deltaPercent })
                      : deltaPercent < 0
                        ? t('home.stats.weekDelta.down', { percent: Math.abs(deltaPercent) })
                        : t('home.stats.weekDelta.flat')
                }
              />
            </div>
          </div>
        </div>
      </div>

      {/* AI 工具箱与 Hub 用量 */}
      <div className="vk-rise mt-7" style={{ animationDelay: '110ms' }}>
        <SectionLabel
          aside={
            stats.actions.totalTokens > 0 ? (
              <span className="tnum text-[11px] text-muted-foreground">
                {t('home.tools.allTokensNote', {
                  tokens: formatTokens(stats.actions.totalTokens),
                })}
              </span>
            ) : undefined
          }
        >
          {t('home.section.tools')}
        </SectionLabel>
        <div className="mt-3">
          <ToolUsagePanel actions={stats.actions} />
        </div>
      </div>

      {/* 累计 */}
      <div className="vk-rise mt-7" style={{ animationDelay: '150ms' }}>
        <SectionLabel>{t('home.section.total')}</SectionLabel>
        <div className="mt-3">
          <StatsOverview stats={stats} />
        </div>
      </div>

      {/* 活跃日历 + 活跃时段 + 成就 */}
      <div className="vk-rise mt-7" style={{ animationDelay: '185ms' }}>
        <ActivityCalendar
          dailyCharacters={stats.dailyCharacters}
          dailyCombined={stats.actions.daily}
        />
      </div>
      <div className="vk-rise mt-7" style={{ animationDelay: '215ms' }}>
        <HourHeatmap hourly={stats.hourly} hourlyCalls={stats.actions.hourlyCalls} />
      </div>
      <div className="vk-rise mt-7" style={{ animationDelay: '245ms' }}>
        <BadgeGrid badges={badges} />
      </div>

      {/* 使用趋势 */}
      <div className="vk-rise mt-7 pb-2" style={{ animationDelay: '275ms' }}>
        <LazyInteractiveCharts
          historyItems={historyItems}
          dailyCombined={stats.actions.daily}
          hasAnyActions={hasAnyActions}
          loading={loading}
        />
      </div>
    </div>
  )
}
