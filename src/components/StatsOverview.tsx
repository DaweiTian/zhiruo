import { ReactNode } from 'react'
import {
  Type,
  Volume2,
  CalendarDays,
  CalendarCheck,
  TrendingUp,
  Flame,
  Trophy,
  Gauge,
  Timer,
} from 'lucide-react'
import type { DictationStats } from '@/lib/stats'
import { useStatFormatters } from '@/lib/useStatFormatters'

interface StatsOverviewProps {
  /** 已合并 Rust 独立累计统计的概览（`@/lib/stats::computeStats` 产出） */
  stats: DictationStats
}

const rangeDays = 7

function StatCell({
  icon,
  label,
  value,
  sub,
}: {
  icon: ReactNode
  label: string
  value: string
  sub?: ReactNode
}) {
  return (
    <div className="flex min-w-0 flex-col gap-2 bg-card px-5 py-4.5">
      <div className="flex items-center gap-2 text-[11px] font-medium text-muted-foreground">
        <span className="shrink-0 text-primary/70">{icon}</span>
        <span className="truncate">{label}</span>
      </div>
      <div className="tnum truncate font-display text-[23px] font-bold tracking-tight text-foreground">
        {value}
      </div>
      {sub ? <div className="mt-auto truncate text-[11px] text-muted-foreground">{sub}</div> : null}
    </div>
  )
}

export default function StatsOverview({ stats }: StatsOverviewProps) {
  const { t, formatNumber, formatDuration, formatDurationPrecise, formatPeakDay, formatWeekday } =
    useStatFormatters()
  const rangeLabel = t('home.range.label', { count: rangeDays })

  return (
    <section className="grid grid-cols-2 gap-px overflow-hidden rounded-2xl border bg-border/60 md:grid-cols-3">
      <StatCell
        icon={<Type className="h-3.5 w-3.5" />}
        label={t('home.stats.totalCharacters')}
        value={formatNumber(stats.totalCharacters)}
        sub={
          <span>
            {rangeLabel}{' '}
            <span className="font-semibold text-success">
              +{formatNumber(stats.recentCharacters)}
            </span>
          </span>
        }
      />
      <StatCell
        icon={<Volume2 className="h-3.5 w-3.5" />}
        label={t('home.stats.totalAudio')}
        value={formatDuration(stats.totalAudioMs)}
        sub={
          // 有识别内容但从未记录过时长（老记录无 duration）时显示 —
          stats.totalAudioMs === 0 && stats.totalCharacters > 0
            ? '—'
            : `${rangeLabel} +${formatDuration(stats.recentAudioMs)}`
        }
      />
      <StatCell
        icon={<CalendarDays className="h-3.5 w-3.5" />}
        label={t('home.stats.activeDays')}
        value={formatNumber(stats.activeDays)}
        sub={t('home.stats.activeDaysHint')}
      />
      <StatCell
        icon={<TrendingUp className="h-3.5 w-3.5" />}
        label={t('home.stats.peakDay')}
        value={stats.peakDayCharacters > 0 ? formatNumber(stats.peakDayCharacters) : '—'}
        sub={
          stats.peakDayCharacters > 0
            ? t('home.stats.peakDayValue', {
                date: formatPeakDay(stats.peakDayKey),
                value: formatNumber(stats.peakDayCharacters),
              })
            : t('home.summary.noActivity')
        }
      />
      <StatCell
        icon={<Flame className="h-3.5 w-3.5" />}
        label={t('home.stats.streakDays')}
        value={formatNumber(stats.streakDays)}
        sub={t('home.stats.streakDaysHint')}
      />
      <StatCell
        icon={<Trophy className="h-3.5 w-3.5" />}
        label={t('home.stats.longestStreak')}
        value={formatNumber(stats.longestStreak)}
        sub={t('home.stats.longestStreakHint')}
      />
      <StatCell
        icon={<Gauge className="h-3.5 w-3.5" />}
        label={t('home.stats.charsPerMinute')}
        value={
          stats.charsPerMinute === null
            ? '—'
            : `${formatNumber(stats.charsPerMinute)} ${t('home.stats.rateUnit')}`
        }
        sub={
          stats.todayCharsPerMinute === null
            ? '—'
            : t('home.stats.todayRate', { value: formatNumber(stats.todayCharsPerMinute) })
        }
      />
      <StatCell
        icon={<Timer className="h-3.5 w-3.5" />}
        label={t('home.stats.avgSession')}
        value={
          stats.avgCharsPerSession === null
            ? '—'
            : `${formatNumber(Math.round(stats.avgCharsPerSession))} ${t('home.charUnit')}`
        }
        sub={
          stats.avgAudioMsPerSession === null
            ? '—'
            : t('home.stats.avgSessionDuration', {
                value: formatDurationPrecise(stats.avgAudioMsPerSession),
              })
        }
      />
      <StatCell
        icon={<CalendarCheck className="h-3.5 w-3.5" />}
        label={t('home.stats.mostActiveWeekday')}
        value={stats.mostActiveWeekday === null ? '—' : formatWeekday(stats.mostActiveWeekday)}
        sub={
          stats.workdayShare === null
            ? t('home.summary.noActivity')
            : t('home.stats.workdayShare', {
                percent: Math.round(stats.workdayShare * 100),
              })
        }
      />
    </section>
  )
}
