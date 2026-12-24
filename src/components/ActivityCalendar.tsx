/**
 * GitHub 式活跃日历：近 53 周 × 周一..周日 的字符数热力网格。
 *
 * 数据源是 `computeStats.dailyCharacters`（`voice-key-stats.json` 的 `daily`
 * 字符数，stored 权威、历史回退）——删史不缩水。列 = 周（左旧右新，右端是
 * 本周），行 = 周一..周日；今天之后的格子留空。色阶与 `HourHeatmap` 同口径
 * （相对峰值五档），悬停 `title` 显示日期与字数（同热力图的原生 tooltip 纪律，
 * 不引入浮层组件）。
 */
import { useEffect, useMemo, useState } from 'react'
import type { DictationStats } from '@/lib/stats'
import { useStatFormatters } from '@/lib/useStatFormatters'

interface ActivityCalendarProps {
  /** 本地日键 `YYYY-MM-DD` -> 当日字符数（`computeStats` 产出） */
  dailyCharacters: DictationStats['dailyCharacters']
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
  chars: number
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

export default function ActivityCalendar({ dailyCharacters }: ActivityCalendarProps) {
  const { t, formatNumber, formatPeakDay, formatWeekday, locale } = useStatFormatters()
  // 「今天」随日历日推进：挂载跨午夜后未来格边界会陈旧，回前台/聚焦时重算
  // （事件驱动，零闲置定时器）。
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
    // dayTick 仅作「跨午夜回前台」的重算信号（不参与计算）：显式消费让
    // exhaustive-deps 认可该依赖，日界推进后网格按新「今天」重排。
    void dayTick
    const today = new Date()
    const todayKey = buildDateKey(today)
    const thisWeekStart = startOfWeek(today)
    // 周起点一律走「日历日 ± N 天」而非毫秒差：跨夏令时时 52 周的毫秒差会多/少
    // 一小时，落在周日 23:00 会把整列星期行错位一天。
    const firstWeekStart = new Date(
      thisWeekStart.getFullYear(),
      thisWeekStart.getMonth(),
      thisWeekStart.getDate() - (WEEK_COLUMNS - 1) * 7,
    )

    let max = 0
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
        // 月标签按**真实日期**判 1 号（未来格 key 为 null，但月份照样出标）。
        if (date.getDate() === 1 && firstOfMonth === null) firstOfMonth = date
        const key = buildDateKey(date)
        const isFuture = key > todayKey
        const chars = isFuture ? 0 : (dailyCharacters[key] ?? 0)
        if (!isFuture && chars > max) max = chars
        days.push({ key: isFuture ? null : key, chars, isFuture })
      }
      // 月标签：列内含 1 号时按该月出标（月初可能在周中），首列兜底出标。
      // 标签比格宽，靠溢出显示。
      let monthLabel = ''
      if (firstOfMonth) {
        monthLabel = firstOfMonth.toLocaleDateString(locale, { month: 'short' })
      } else if (w === 0) {
        monthLabel = weekStart.toLocaleDateString(locale, { month: 'short' })
      }
      columns.push({ id: buildDateKey(weekStart), monthLabel, days })
    }
    return { weeks: columns, max }
  }, [dailyCharacters, locale, dayTick])

  return (
    <section className="rounded-2xl border bg-card px-5 py-5">
      <div className="flex items-baseline justify-between gap-3">
        <h3 className="text-[11px] font-medium text-muted-foreground">
          {t('home.section.calendar')}
        </h3>
        <div className="flex items-center gap-1.5 text-[10px] text-muted-foreground">
          <span>{t('home.calendar.legendLess')}</span>
          <span className="h-2.5 w-2.5 rounded-[3px] bg-muted/60" />
          <span className="h-2.5 w-2.5 rounded-[3px] bg-primary/15" />
          <span className="h-2.5 w-2.5 rounded-[3px] bg-primary/30" />
          <span className="h-2.5 w-2.5 rounded-[3px] bg-primary/50" />
          <span className="h-2.5 w-2.5 rounded-[3px] bg-primary/80" />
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
                {/* 行标只出 周一 / 周三 / 周五（GitHub 贡献条同款稀疏标签） */}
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
                        title={`${formatPeakDay(day.key)} · ${formatNumber(day.chars)} ${t('home.charUnit')}`}
                        className={`h-[10px] w-[10px] rounded-[2.5px] ${heatClass(day.chars, max)}`}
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
