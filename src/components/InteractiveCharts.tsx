import * as React from 'react'
import { Area, AreaChart, Bar, BarChart, CartesianGrid, XAxis, YAxis } from 'recharts'
import { useTranslation } from 'react-i18next'
import { getLocale } from '@/shared/i18n'
import { cn } from '@/lib/utils'
import { countCharacters, type DailyCombinedPoint, type HistoryItem } from '@/lib/stats'
import { useStatFormatters } from '@/lib/useStatFormatters'

import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card'
import {
  ChartContainer,
  ChartLegend,
  ChartLegendContent,
  ChartTooltip,
  ChartTooltipContent,
  type ChartConfig,
} from '@/components/ui/chart'

export type TrendChartMode = 'actions' | 'tokens' | 'voice'

interface TrendPoint {
  label: string
  dateKey: string
  translateCalls: number
  polishCalls: number
  explainCalls: number
  actionCalls: number
  translateTokens: number
  polishTokens: number
  explainTokens: number
  totalTokens: number
  voiceCharacters: number
  voiceCalls: number
}

interface InteractiveChartsProps {
  historyItems: HistoryItem[]
  dailyCombined: Record<string, DailyCombinedPoint>
  hasAnyActions: boolean
  loading: boolean
}

const buildDateKey = (date: Date): string => {
  const year = date.getFullYear()
  const month = String(date.getMonth() + 1).padStart(2, '0')
  const day = String(date.getDate()).padStart(2, '0')
  return `${year}-${month}-${day}`
}

function buildTrendSeries(
  historyItems: HistoryItem[],
  dailyCombined: Record<string, DailyCombinedPoint>,
  rangeDays: number,
  formatLabel: (date: Date) => string,
): TrendPoint[] {
  const now = new Date()
  const endOfToday = new Date(now.getFullYear(), now.getMonth(), now.getDate(), 23, 59, 59, 999)
  const startOfRange = new Date(endOfToday)
  startOfRange.setDate(startOfRange.getDate() - (rangeDays - 1))
  startOfRange.setHours(0, 0, 0, 0)

  const fallbackVoice = new Map<string, { characters: number; calls: number }>()
  const hasDailyCombined = Object.keys(dailyCombined).length > 0
  if (!hasDailyCombined) {
    historyItems.forEach((item) => {
      if (item.source === 'selection') return
      if (item.timestamp < startOfRange.getTime() || item.timestamp > endOfToday.getTime()) {
        return
      }
      const key = buildDateKey(new Date(item.timestamp))
      const existing = fallbackVoice.get(key) ?? { characters: 0, calls: 0 }
      fallbackVoice.set(key, {
        characters: existing.characters + countCharacters(item.text),
        calls: existing.calls + 1,
      })
    })
  }

  const points: TrendPoint[] = []
  for (let offset = 0; offset < rangeDays; offset += 1) {
    const date = new Date(startOfRange)
    date.setDate(startOfRange.getDate() + offset)
    const key = buildDateKey(date)
    const combined = dailyCombined[key]
    const fallback = fallbackVoice.get(key)
    const translateCalls = combined?.translateCalls ?? 0
    const polishCalls = combined?.polishCalls ?? 0
    const explainCalls = combined?.explainCalls ?? 0
    const translateTokens = combined?.translateTokens ?? 0
    const polishTokens = combined?.polishTokens ?? 0
    const explainTokens = combined?.explainTokens ?? 0
    points.push({
      label: formatLabel(date),
      dateKey: key,
      translateCalls,
      polishCalls,
      explainCalls,
      actionCalls: translateCalls + polishCalls + explainCalls,
      translateTokens,
      polishTokens,
      explainTokens,
      totalTokens: translateTokens + polishTokens + explainTokens,
      voiceCharacters: hasDailyCombined
        ? (combined?.voiceCharacters ?? 0)
        : (fallback?.characters ?? 0),
      voiceCalls: hasDailyCombined ? (combined?.voiceCalls ?? 0) : (fallback?.calls ?? 0),
    })
  }
  return points
}

const RANGE_OPTIONS = [
  { value: '7d', days: 7 },
  { value: '30d', days: 30 },
  { value: '90d', days: 90 },
] as const

const MODE_OPTIONS: readonly TrendChartMode[] = ['actions', 'tokens', 'voice']

function compactAxisNumber(value: number): string {
  if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(1).replace(/\.0$/, '')}M`
  if (value >= 1_000) return `${(value / 1_000).toFixed(1).replace(/\.0$/, '')}k`
  return String(Math.round(value))
}

export default function InteractiveCharts({
  historyItems,
  dailyCombined,
  hasAnyActions,
  loading,
}: InteractiveChartsProps) {
  const { t, i18n } = useTranslation()
  const { formatNumber, formatTokens } = useStatFormatters()
  const [mode, setMode] = React.useState<TrendChartMode>(() =>
    hasAnyActions ? 'actions' : 'voice',
  )
  const [timeRange, setTimeRange] = React.useState<'7d' | '30d' | '90d'>('7d')
  const [hiddenSeries, setHiddenSeries] = React.useState<Record<string, boolean>>({})

  // 首次挂载后若用户首次产生工具调用且仍停留在初始默认态，保持尊重手动选择；
  // 这里不做强行跳切，避免打扰正在看「识别字数」的用户。
  const locale = getLocale(i18n.language)
  const days = timeRange === '90d' ? 90 : timeRange === '30d' ? 30 : 7

  const dayFormatter = React.useMemo(
    () => new Intl.DateTimeFormat(locale, { month: 'short', day: 'numeric' }),
    [locale],
  )

  const series = React.useMemo(
    () => buildTrendSeries(historyItems, dailyCombined, days, (date) => dayFormatter.format(date)),
    [historyItems, dailyCombined, days, dayFormatter],
  )

  const periodTotals = React.useMemo(() => {
    let translateCalls = 0
    let polishCalls = 0
    let explainCalls = 0
    let actionCalls = 0
    let totalTokens = 0
    let hubTokens = 0
    let voiceCharacters = 0
    let voiceCalls = 0
    for (const pt of series) {
      translateCalls += pt.translateCalls
      polishCalls += pt.polishCalls
      explainCalls += pt.explainCalls
      actionCalls += pt.actionCalls
      totalTokens += pt.totalTokens
      voiceCharacters += pt.voiceCharacters
      voiceCalls += pt.voiceCalls
    }
    // 计算当前窗口内 Hub Token（直接累加 dailyCombined 保证口径一致）
    const now = new Date()
    const endOfToday = new Date(now.getFullYear(), now.getMonth(), now.getDate(), 23, 59, 59, 999)
    const startOfRange = new Date(endOfToday)
    startOfRange.setDate(startOfRange.getDate() - (days - 1))
    for (let offset = 0; offset < days; offset += 1) {
      const d = new Date(startOfRange)
      d.setDate(startOfRange.getDate() + offset)
      const entry = dailyCombined[buildDateKey(d)]
      if (entry) hubTokens += entry.hubTokens
    }
    return {
      translateCalls,
      polishCalls,
      explainCalls,
      actionCalls,
      totalTokens,
      hubTokens,
      voiceCharacters,
      voiceCalls,
    }
  }, [series, dailyCombined, days])

  const chartConfig = React.useMemo<ChartConfig>(
    () => ({
      translateCalls: {
        label: t('home.chart.seriesTranslate'),
        color: 'var(--tool-translate)',
      },
      polishCalls: {
        label: t('home.chart.seriesPolish'),
        color: 'var(--tool-polish)',
      },
      explainCalls: {
        label: t('home.chart.seriesExplain'),
        color: 'var(--tool-explain)',
      },
      translateTokens: {
        label: t('home.chart.seriesTranslate'),
        color: 'var(--tool-translate)',
      },
      polishTokens: {
        label: t('home.chart.seriesPolish'),
        color: 'var(--tool-polish)',
      },
      explainTokens: {
        label: t('home.chart.seriesExplain'),
        color: 'var(--tool-explain)',
      },
      voiceCharacters: {
        label: t('home.chart.seriesLabel'),
        color: 'var(--chart-1)',
      },
    }),
    [t],
  )

  const modeDescription =
    mode === 'actions'
      ? t('home.chart.descriptionActions')
      : mode === 'tokens'
        ? t('home.chart.descriptionTokens')
        : t('home.chart.descriptionVoice')

  const summaryText =
    mode === 'actions'
      ? t('home.chart.summaryActions', {
          actions: formatNumber(periodTotals.actionCalls),
          translate: formatNumber(periodTotals.translateCalls),
          polish: formatNumber(periodTotals.polishCalls),
          explain: formatNumber(periodTotals.explainCalls),
          voice: formatNumber(periodTotals.voiceCalls),
        })
      : mode === 'tokens'
        ? t('home.chart.summaryTokens', {
            tokens: formatTokens(periodTotals.totalTokens),
            hubTokens: formatTokens(periodTotals.hubTokens),
          })
        : t('home.chart.summaryVoice', {
            chars: formatNumber(periodTotals.voiceCharacters),
            sessions: formatNumber(periodTotals.voiceCalls),
          })

  const isEmpty = ((): boolean => {
    if (loading) return false
    if (mode === 'actions') return periodTotals.actionCalls === 0
    if (mode === 'tokens') return periodTotals.totalTokens === 0
    return periodTotals.voiceCharacters === 0
  })()

  const toggleSeries = React.useCallback((key: string) => {
    setHiddenSeries((prev) => ({ ...prev, [key]: !prev[key] }))
  }, [])

  // 计算每日堆叠柱的最顶层系列，确保单柱与堆叠柱顶部均有自然圆角收口。
  const topStackPerDay = React.useMemo(() => {
    const visibleKeys: Array<{
      key: 'translateCalls' | 'polishCalls' | 'explainCalls'
      field: keyof TrendPoint
    }> = []
    if (!hiddenSeries.translateCalls)
      visibleKeys.push({ key: 'translateCalls', field: 'translateCalls' })
    if (!hiddenSeries.polishCalls) visibleKeys.push({ key: 'polishCalls', field: 'polishCalls' })
    if (!hiddenSeries.explainCalls) visibleKeys.push({ key: 'explainCalls', field: 'explainCalls' })
    const byDate = new Map<string, string>()
    for (const pt of series) {
      for (let i = visibleKeys.length - 1; i >= 0; i -= 1) {
        const entry = visibleKeys[i]
        if (Number(pt[entry.field]) > 0) {
          byDate.set(pt.dateKey, entry.key)
          break
        }
      }
    }
    return byDate
  }, [series, hiddenSeries])

  const activeConfig: ChartConfig =
    mode === 'actions'
      ? {
          translateCalls: chartConfig.translateCalls,
          polishCalls: chartConfig.polishCalls,
          explainCalls: chartConfig.explainCalls,
        }
      : mode === 'tokens'
        ? {
            translateTokens: chartConfig.translateTokens,
            polishTokens: chartConfig.polishTokens,
            explainTokens: chartConfig.explainTokens,
          }
        : { voiceCharacters: chartConfig.voiceCharacters }

  const formatTooltipLabel = (value: unknown): string => {
    const key = String(value ?? '')
    if (/^\d{4}-\d{2}-\d{2}$/.test(key)) {
      const parsed = new Date(`${key}T00:00:00`)
      if (!Number.isNaN(parsed.getTime())) {
        return parsed.toLocaleDateString(locale, { month: 'short', day: 'numeric' })
      }
    }
    return key
  }

  return (
    <Card className="min-w-0 gap-0 overflow-hidden pt-0">
      <CardHeader className="flex flex-col gap-3 border-b py-4 sm:flex-row sm:items-center sm:justify-between">
        <div className="min-w-0 flex-1">
          <CardTitle className="flex items-center gap-2 text-[15px]">
            {t('home.chart.title')}
            {loading && (
              <span className="text-xs font-normal text-muted-foreground">
                {t('common.loading')}
              </span>
            )}
          </CardTitle>
          <CardDescription className="mt-0.5 text-xs">{modeDescription}</CardDescription>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {/* 指标维度切换：工具次数 / Token 消耗 / 识别字数 */}
          <div
            role="group"
            aria-label={t('home.chart.modeSelectAriaLabel')}
            className="inline-flex rounded-lg border bg-secondary/70 p-0.5"
          >
            {MODE_OPTIONS.map((option) => (
              <button
                key={option}
                type="button"
                aria-pressed={mode === option}
                onClick={() => {
                  setMode(option)
                  setHiddenSeries({})
                }}
                className={cn(
                  'cursor-pointer rounded-md px-2.5 py-1 text-xs font-semibold transition-colors',
                  mode === option
                    ? 'bg-card text-primary shadow-xs'
                    : 'text-muted-foreground hover:text-foreground',
                )}
              >
                {t(
                  option === 'actions'
                    ? 'home.chart.modeActions'
                    : option === 'tokens'
                      ? 'home.chart.modeTokens'
                      : 'home.chart.modeVoice',
                )}
              </button>
            ))}
          </div>

          {/* 时间范围切换：7 天 / 30 天 / 90 天 */}
          <div
            role="group"
            aria-label={t('home.chart.rangeSelectAriaLabel')}
            className="inline-flex rounded-lg border bg-secondary/70 p-0.5"
          >
            {RANGE_OPTIONS.map((option) => (
              <button
                key={option.value}
                type="button"
                aria-pressed={timeRange === option.value}
                onClick={() => setTimeRange(option.value)}
                className={cn(
                  'cursor-pointer rounded-md px-2.5 py-1 text-xs font-semibold transition-colors',
                  timeRange === option.value
                    ? 'bg-card text-foreground shadow-xs'
                    : 'text-muted-foreground hover:text-foreground',
                )}
              >
                {t('home.chart.days', { count: option.days })}
              </button>
            ))}
          </div>
        </div>
      </CardHeader>

      <CardContent className="px-4 pb-5 pt-3 sm:px-6">
        {/* 周期汇总摘要条 */}
        <div className="mb-2 flex flex-wrap items-center justify-between gap-2 rounded-lg bg-secondary/45 px-3 py-1.5 text-[11.5px] text-muted-foreground">
          <span className="tnum truncate">{summaryText}</span>
          {mode !== 'voice' && !isEmpty && (
            <span className="text-[10.5px] text-muted-foreground/75">
              {t('home.chart.days', { count: days })}
            </span>
          )}
        </div>

        {isEmpty ? (
          <div className="flex h-[238px] flex-col items-center justify-center rounded-xl border border-dashed bg-muted/15 px-6 text-center">
            <p className="text-sm font-medium text-foreground">
              {t(
                mode === 'actions'
                  ? 'home.chart.emptyActionsTitle'
                  : mode === 'tokens'
                    ? 'home.chart.emptyTokensTitle'
                    : 'home.chart.emptyVoiceTitle',
              )}
            </p>
            <p className="mt-1 max-w-[360px] text-xs leading-relaxed text-muted-foreground">
              {t(
                mode === 'actions'
                  ? 'home.chart.emptyActionsDesc'
                  : mode === 'tokens'
                    ? 'home.chart.emptyTokensDesc'
                    : 'home.chart.emptyVoiceDesc',
              )}
            </p>
          </div>
        ) : (
          <ChartContainer config={activeConfig} className="aspect-auto h-[245px] w-full min-w-0">
            {mode === 'actions' ? (
              <BarChart data={series} margin={{ top: 8, right: 8, left: -12, bottom: 0 }}>
                <CartesianGrid vertical={false} strokeDasharray="3 4" />
                <XAxis
                  dataKey="label"
                  tickLine={false}
                  axisLine={false}
                  tickMargin={8}
                  minTickGap={24}
                />
                <YAxis
                  allowDecimals={false}
                  tickLine={false}
                  axisLine={false}
                  tickMargin={6}
                  width={36}
                  tickFormatter={compactAxisNumber}
                />
                <ChartTooltip
                  cursor={{ opacity: 0.25 }}
                  content={
                    <ChartTooltipContent labelFormatter={formatTooltipLabel} indicator="dot" />
                  }
                />
                <ChartLegend
                  content={
                    <ChartLegendContent hiddenSeries={hiddenSeries} onItemClick={toggleSeries} />
                  }
                />
                {!hiddenSeries.translateCalls && (
                  <Bar
                    dataKey="translateCalls"
                    stackId="tools"
                    fill="var(--color-translateCalls)"
                    shape={(props: unknown) => {
                      const p = props as {
                        x?: number
                        y?: number
                        width?: number
                        height?: number
                        fill?: string
                        payload?: TrendPoint
                      }
                      const { x = 0, y = 0, width = 0, height = 0, fill, payload } = p
                      if (height <= 0 || width <= 0) return <g />
                      const isTop = payload
                        ? topStackPerDay.get(payload.dateKey) === 'translateCalls'
                        : false
                      if (!isTop) {
                        return <rect x={x} y={y} width={width} height={height} fill={fill} />
                      }
                      const r = Math.min(4, width / 2, height)
                      return (
                        <path
                          d={`M${x},${y + height} L${x},${y + r} Q${x},${y} ${x + r},${y} L${x + width - r},${y} Q${x + width},${y} ${x + width},${y + r} L${x + width},${y + height} Z`}
                          fill={fill}
                        />
                      )
                    }}
                    maxBarSize={28}
                  />
                )}
                {!hiddenSeries.polishCalls && (
                  <Bar
                    dataKey="polishCalls"
                    stackId="tools"
                    fill="var(--color-polishCalls)"
                    shape={(props: unknown) => {
                      const p = props as {
                        x?: number
                        y?: number
                        width?: number
                        height?: number
                        fill?: string
                        payload?: TrendPoint
                      }
                      const { x = 0, y = 0, width = 0, height = 0, fill, payload } = p
                      if (height <= 0 || width <= 0) return <g />
                      const isTop = payload
                        ? topStackPerDay.get(payload.dateKey) === 'polishCalls'
                        : false
                      if (!isTop) {
                        return <rect x={x} y={y} width={width} height={height} fill={fill} />
                      }
                      const r = Math.min(4, width / 2, height)
                      return (
                        <path
                          d={`M${x},${y + height} L${x},${y + r} Q${x},${y} ${x + r},${y} L${x + width - r},${y} Q${x + width},${y} ${x + width},${y + r} L${x + width},${y + height} Z`}
                          fill={fill}
                        />
                      )
                    }}
                    maxBarSize={28}
                  />
                )}
                {!hiddenSeries.explainCalls && (
                  <Bar
                    dataKey="explainCalls"
                    stackId="tools"
                    fill="var(--color-explainCalls)"
                    shape={(props: unknown) => {
                      const p = props as {
                        x?: number
                        y?: number
                        width?: number
                        height?: number
                        fill?: string
                        payload?: TrendPoint
                      }
                      const { x = 0, y = 0, width = 0, height = 0, fill, payload } = p
                      if (height <= 0 || width <= 0) return <g />
                      const isTop = payload
                        ? topStackPerDay.get(payload.dateKey) === 'explainCalls'
                        : false
                      if (!isTop) {
                        return <rect x={x} y={y} width={width} height={height} fill={fill} />
                      }
                      const r = Math.min(4, width / 2, height)
                      return (
                        <path
                          d={`M${x},${y + height} L${x},${y + r} Q${x},${y} ${x + r},${y} L${x + width - r},${y} Q${x + width},${y} ${x + width},${y + r} L${x + width},${y + height} Z`}
                          fill={fill}
                        />
                      )
                    }}
                    maxBarSize={28}
                  />
                )}
              </BarChart>
            ) : mode === 'tokens' ? (
              <AreaChart data={series} margin={{ top: 8, right: 8, left: -8, bottom: 0 }}>
                <defs>
                  <linearGradient id="fillTranslateTokens" x1="0" y1="0" x2="0" y2="1">
                    <stop offset="5%" stopColor="var(--color-translateTokens)" stopOpacity={0.28} />
                    <stop
                      offset="95%"
                      stopColor="var(--color-translateTokens)"
                      stopOpacity={0.02}
                    />
                  </linearGradient>
                  <linearGradient id="fillPolishTokens" x1="0" y1="0" x2="0" y2="1">
                    <stop offset="5%" stopColor="var(--color-polishTokens)" stopOpacity={0.28} />
                    <stop offset="95%" stopColor="var(--color-polishTokens)" stopOpacity={0.02} />
                  </linearGradient>
                  <linearGradient id="fillExplainTokens" x1="0" y1="0" x2="0" y2="1">
                    <stop offset="5%" stopColor="var(--color-explainTokens)" stopOpacity={0.28} />
                    <stop offset="95%" stopColor="var(--color-explainTokens)" stopOpacity={0.02} />
                  </linearGradient>
                </defs>
                <CartesianGrid vertical={false} strokeDasharray="3 4" />
                <XAxis
                  dataKey="label"
                  tickLine={false}
                  axisLine={false}
                  tickMargin={8}
                  minTickGap={24}
                />
                <YAxis
                  allowDecimals={false}
                  tickLine={false}
                  axisLine={false}
                  tickMargin={6}
                  width={44}
                  tickFormatter={compactAxisNumber}
                />
                <ChartTooltip
                  cursor={{ strokeDasharray: '3 3' }}
                  content={
                    <ChartTooltipContent labelFormatter={formatTooltipLabel} indicator="dot" />
                  }
                />
                <ChartLegend
                  content={
                    <ChartLegendContent hiddenSeries={hiddenSeries} onItemClick={toggleSeries} />
                  }
                />
                {!hiddenSeries.translateTokens && (
                  <Area
                    dataKey="translateTokens"
                    type="monotone"
                    fill="url(#fillTranslateTokens)"
                    stroke="var(--color-translateTokens)"
                    strokeWidth={2}
                    dot={days <= 7 ? { r: 3, strokeWidth: 0 } : false}
                    activeDot={{ r: 4 }}
                  />
                )}
                {!hiddenSeries.polishTokens && (
                  <Area
                    dataKey="polishTokens"
                    type="monotone"
                    fill="url(#fillPolishTokens)"
                    stroke="var(--color-polishTokens)"
                    strokeWidth={2}
                    dot={days <= 7 ? { r: 3, strokeWidth: 0 } : false}
                    activeDot={{ r: 4 }}
                  />
                )}
                {!hiddenSeries.explainTokens && (
                  <Area
                    dataKey="explainTokens"
                    type="monotone"
                    fill="url(#fillExplainTokens)"
                    stroke="var(--color-explainTokens)"
                    strokeWidth={2}
                    dot={days <= 7 ? { r: 3, strokeWidth: 0 } : false}
                    activeDot={{ r: 4 }}
                  />
                )}
              </AreaChart>
            ) : (
              <AreaChart data={series} margin={{ top: 8, right: 8, left: -8, bottom: 0 }}>
                <defs>
                  <linearGradient id="fillVoiceCharacters" x1="0" y1="0" x2="0" y2="1">
                    <stop offset="0%" stopColor="var(--color-voiceCharacters)" stopOpacity={0.34} />
                    <stop
                      offset="95%"
                      stopColor="var(--color-voiceCharacters)"
                      stopOpacity={0.02}
                    />
                  </linearGradient>
                </defs>
                <CartesianGrid vertical={false} strokeDasharray="3 4" />
                <XAxis
                  dataKey="label"
                  tickLine={false}
                  axisLine={false}
                  tickMargin={8}
                  minTickGap={24}
                />
                <YAxis
                  allowDecimals={false}
                  tickLine={false}
                  axisLine={false}
                  tickMargin={6}
                  width={44}
                  tickFormatter={compactAxisNumber}
                />
                <ChartTooltip
                  cursor={false}
                  content={
                    <ChartTooltipContent labelFormatter={formatTooltipLabel} indicator="dot" />
                  }
                />
                <ChartLegend content={<ChartLegendContent />} />
                <Area
                  dataKey="voiceCharacters"
                  type="monotone"
                  fill="url(#fillVoiceCharacters)"
                  stroke="var(--color-voiceCharacters)"
                  strokeWidth={2.5}
                  dot={days <= 7 ? { r: 3, strokeWidth: 0 } : false}
                  activeDot={{ r: 4 }}
                />
              </AreaChart>
            )}
          </ChartContainer>
        )}
      </CardContent>
    </Card>
  )
}
