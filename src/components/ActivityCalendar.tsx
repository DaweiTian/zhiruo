/**
 * GitHub 式活跃日历：近 53 周 × 周一..周日 的双维度热力网格（支持「识别字数 / 工具次数」切换）。
 *
 * 数据源来自 `computeStats`：听写维度取 `dailyCharacters`（stored 权威、历史回退），
 * 工具维度取 `actions.daily` 中每日翻译/润色/解释说明总调用次数与 Token 消耗。
 * 删史不缩水。列 = 周（左旧右新，右端是本周），行 = 周一..周日；今天之后的格子留空。
 */
import { useEffect, useMemo, useState } from 'react'
import type { DailyCombinedPoint, DictationStats } from '@/lib/stats'
import { useStatFormatters } from '@/lib/useStatFormatters'
import { cn } from '@/lib/utils'

type CalendarMetric = 'voice' | 'tools'

interface ActivityCalendarProps {
  /** 本地日键 `YYYY-MM-DD` -> 当日听写字符数 */
  dailyCharacters: DictationStats['dailyCharacters']
  /** 本地日键 `YYYY-MM-DD` -> 语音与 AI 工具每日合并数据 */
  dailyCombined: Record<string, DailyCombinedPoint>
}

/** 显示跨度：本周 + 前 52 周 = 53 列（GitHub 贡献条同宽）。 */
const WEEK_COLUMNS = 53

/** 五档色阶（与 `HourHeatmap.heatClass` 同口径，Tailwind 静态类名）。 */
function heatClass(value: number, max: number): string {
  if (max <= 0 || value <= 0) return 'bg-muted/60'
  const ratio = value / max
  if (ratio <= 0.25) return 'bg-primary/15'
  if (ratio <= 0.5) return 'bg-primary/30'
  if (ratio <= 0.75) return 'bg-primary/50'
  return 'bg-primary/80'
}

interface DayCell {
  /** 本地日键；未来格为 null（不渲染实心格） */
  key: string | null
  value: number
  tokens: number
  isFuture: boolean
}

interface WeekColumn {
  id: string
  monthLabel: string
  days: DayCell[]
}

function buildDateKey(date: Date): string {
  const year = date.getFullYear()
  const month = String(date.getMonth() + 1).padStart(2, '0')
  const day = String(date.getDate()).padStart(2, '0')
  return `${year}-${month}-${day}`
}

/** 本地日 `d` 所在周的周一 0 点（getDay(): 0 = 周日，偏移 (day + 6) % 7）。 */
function startOfWeek(d: Date): Date {
  const offset = (d.getDay() + 6) % 7
  return new Date(d.getFullYear(), d.getMonth(), d.getDate() - offset)
}

export default function ActivityCalendar({
  dailyCharacters,
  dailyCombined,
}: ActivityCalendarProps) {
  const { t, formatNumber, formatTokens, formatPeakDay, formatWeekday, locale } =
    useStatFormatters()
  const [manualMetric, setManualMetric] = useState<CalendarMetric | null>(null)
  // 若暂无语音听写记录但已有 AI 工具调用，默认展示「工具次数」维度；用户手动切换后以手动选择为准。
  const hasVoiceActivity = useMemo(
    () => Object.values(dailyCharacters).some((v) => v > 0),
    [dailyCharacters],
  )
  const hasToolActivity = useMemo(
    () => Object.values(dailyCombined).some((pt) => pt.actionCalls > 0),
    [dailyCombined],
  )
  const metric: CalendarMetric =
    manualMetric ?? (!hasVoiceActivity && hasToolActivity ? 'tools' : 'voice')
  // 「今天」随日历日推进：挂载跨午夜后未来格边界会陈旧，回前台/聚焦时重算。
  const [dayTick, setDayTick] = useState(0)
  useEffect(() => {
    const bump = () => setDayTick((n) => n + 1)
    window.addEventListener('focus', bump)
    document.addEventListener('visibilitychange', bump)
    return () => {
      window.removeEventListener('focus', bump)
      document.removeEventListener('visibilitychange', bump)
    }
  }, [])

  const { weeks, max } = useMemo(() => {
    void dayTick
    const today = new Date()
    const todayKey = buildDateKey(today)
    const thisWeekStart = startOfWeek(today)
    const firstWeekStart = new Date(
      thisWeekStart.getFullYear(),
      thisWeekStart.getMonth(),
      thisWeekStart.getDate() - (WEEK_COLUMNS - 1) * 7,
    )

    let maxVal = 0
    let lastMonthCol = -10
    const columns: WeekColumn[] = []
    for (let w = 0; w < WEEK_COLUMNS; w += 1) {
      const weekStart = new Date(
        firstWeekStart.getFullYear(),
        firstWeekStart.getMonth(),
        firstWeekStart.getDate() + w * 7,
      )
      const days: DayCell[] = []
      let firstOfMonth: Date | null = null
      for (let d = 0; d < 7; d += 1) {
        const date = new Date(
          weekStart.getFullYear(),
          weekStart.getMonth(),
          weekStart.getDate() + d,
        )
        if (date.getDate() === 1 && firstOfMonth === null) firstOfMonth = date
        const key = buildDateKey(date)
        const isFuture = key > todayKey
        const combined = dailyCombined[key]
        const val = isFuture
          ? 0
          : metric === 'voice'
            ? (dailyCharacters[key] ?? 0)
            : (combined?.actionCalls ?? 0)
        const tokens = isFuture ? 0 : (combined?.totalTokens ?? 0)
        if (!isFuture && val > maxVal) maxVal = val
        days.push({ key: isFuture ? null : key, value: val, tokens, isFuture })
      }
      let monthLabel = ''
      if (firstOfMonth && w - lastMonthCol >= 3) {
        monthLabel = firstOfMonth.toLocaleDateString(locale, { month: 'short' })
        lastMonthCol = w
      } else if (w === 0 && !firstOfMonth) {
        // 若第 0 周下周紧接着就是 1 号，不重复显示第 0 周月名，避免与下月标签相撞。
        const nextWeekFirst = new Date(
          firstWeekStart.getFullYear(),
          firstWeekStart.getMonth(),
          firstWeekStart.getDate() + 7,
        )
        let nextHasFirst = false
        for (let d = 0; d < 7; d += 1) {
          const cand = new Date(
            nextWeekFirst.getFullYear(),
            nextWeekFirst.getMonth(),
            nextWeekFirst.getDate() + d,
          )
          if (cand.getDate() === 1) {
            nextHasFirst = true
            break
          }
        }
        if (!nextHasFirst) {
          monthLabel = weekStart.toLocaleDateString(locale, { month: 'short' })
          lastMonthCol = 0
        }
      }
      columns.push({ id: buildDateKey(weekStart), monthLabel, days })
    }
    return { weeks: columns, max: maxVal }
  }, [dailyCharacters, dailyCombined, locale, dayTick, metric])

  return (
    <section className="rounded-2xl border bg-card px-5 py-5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-3">
          <h3 className="text-[11px] font-medium text-muted-foreground">
            {t('home.calendar.title')}
          </h3>
          <div className="inline-flex rounded-lg border bg-secondary/70 p-0.5">
            <button
              type="button"
              onClick={() => setManualMetric('voice')}
              aria-pressed={metric === 'voice'}
              className={cn(
                'cursor-pointer rounded-md px-2 py-0.5 text-[10.5px] font-medium transition-colors',
                metric === 'voice'
                  ? 'bg-card text-foreground shadow-xs'
                  : 'text-muted-foreground hover:text-foreground',
              )}
            >
              {t('home.calendar.metricVoice')}
            </button>
            <button
              type="button"
              onClick={() => setManualMetric('tools')}
              aria-pressed={metric === 'tools'}
              className={cn(
                'cursor-pointer rounded-md px-2 py-0.5 text-[10.5px] font-medium transition-colors',
                metric === 'tools'
                  ? 'bg-card text-foreground shadow-xs'
                  : 'text-muted-foreground hover:text-foreground',
              )}
            >
              {t('home.calendar.metricTools')}
            </button>
          </div>
        </div>
        <div className="flex items-center gap-1.5 text-[10px] text-muted-foreground">
          <span>{t('home.calendar.legendLess')}</span>
          <span className="h-2.5 w-2.5 rounded-[2.5px] bg-muted/60" />
          <span className="h-2.5 w-2.5 rounded-[2.5px] bg-primary/15" />
          <span className="h-2.5 w-2.5 rounded-[2.5px] bg-primary/30" />
          <span className="h-2.5 w-2.5 rounded-[2.5px] bg-primary/50" />
          <span className="h-2.5 w-2.5 rounded-[2.5px] bg-primary/80" />
          <span>{t('home.calendar.legendMore')}</span>
        </div>
      </div>
      <div className="mt-3 overflow-x-auto pb-1">
        <div className="flex w-max gap-[2px]">
          {/* 星期行标（周一 / 周三 / 周五） */}
          <div className="mr-1 flex w-6 flex-col gap-[2px] pt-[15px]">
            {[0, 1, 2, 3, 4, 5, 6].map((iso) => (
              <div
                key={iso}
                className="flex h-[10px] items-center justify-end text-[9px] leading-none text-muted-foreground"
              >
                {[0, 2, 4].includes(iso) ? formatWeekday(iso) : ''}
              </div>
            ))}
          </div>
          <div>
            {/* 月标签行 */}
            <div className="flex h-[12px] gap-[2px]">
              {weeks.map((week) => (
                <div
                  key={`m-${week.id}`}
                  className="w-[10px] whitespace-nowrap text-[9px] leading-none text-muted-foreground"
                >
                  {week.monthLabel}
                </div>
              ))}
            </div>
            {/* 周列 */}
            <div className="mt-[3px] flex gap-[2px]">
              {weeks.map((week) => (
                <div key={week.id} className="flex flex-col gap-[2px]">
                  {week.days.map((day, index) =>
                    day.key === null ? (
                      <span key={`f-${week.id}-${index}`} className="h-[10px] w-[10px]" />
                    ) : (
                      <span
                        key={day.key}
                        title={
                          metric === 'voice'
                            ? `${formatPeakDay(day.key)} · ${formatNumber(day.value)} ${t('home.charUnit')}`
                            : t('home.calendar.cellToolsTooltip', {
                                date: formatPeakDay(day.key),
                                calls: formatNumber(day.value),
                                tokens: formatTokens(day.tokens),
                              })
                        }
                        className={`h-[10px] w-[10px] rounded-[2.5px] ${heatClass(day.value, max)}`}
                      />
                    ),
                  )}
                </div>
              ))}
            </div>
          </div>
        </div>
      </div>
    </section>
  )
}
