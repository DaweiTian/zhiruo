import { useMemo, useState } from 'react'
import type { DictationStats } from '@/lib/stats'
import { useStatFormatters } from '@/lib/useStatFormatters'
import { cn } from '@/lib/utils'

type HeatmapMetric = 'voice' | 'tools'

interface HourHeatmapProps {
  /** 本地小时 0..23 -> 累计听写字符数（`computeStats` 产出，长度恒为 24） */
  hourly: DictationStats['hourly']
  /** 本地小时 0..23 -> 累计 AI 工具调用次数（长度恒为 24） */
  hourlyCalls: number[]
}

const HOUR_COUNT = 24

/** 五档色阶（Tailwind 静态类名，避开内联色值）；0 值走 muted 底。 */
function heatClass(value: number, max: number): string {
  if (max <= 0 || value <= 0) return 'bg-muted/60'
  const ratio = value / max
  if (ratio <= 0.25) return 'bg-primary/15'
  if (ratio <= 0.5) return 'bg-primary/30'
  if (ratio <= 0.75) return 'bg-primary/55'
  return 'bg-primary/85'
}

const padHour = (hour: number): string => String(hour).padStart(2, '0')

export default function HourHeatmap({ hourly, hourlyCalls }: HourHeatmapProps) {
  const { t, formatNumber } = useStatFormatters()
  const [metric, setMetric] = useState<HeatmapMetric>('voice')

  const activeSeries = metric === 'voice' ? hourly : hourlyCalls

  const { max, peakHour, peakValue } = useMemo(() => {
    let maxVal = 0
    let bestHour = -1
    let bestValue = 0
    activeSeries.forEach((value, hour) => {
      if (value > maxVal) maxVal = value
      if (value > bestValue) {
        bestValue = value
        bestHour = hour
      }
    })
    return { max: maxVal, peakHour: bestHour, peakValue: bestValue }
  }, [activeSeries])

  const peakRange =
    peakHour >= 0 ? `${padHour(peakHour)}:00–${padHour((peakHour + 1) % HOUR_COUNT)}:00` : ''

  return (
    <section className="rounded-2xl border bg-card px-5 py-5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-3">
          <h3 className="text-[11px] font-medium text-muted-foreground">
            {t('home.heatmap.title')}
          </h3>
          <div className="inline-flex rounded-lg border bg-secondary/70 p-0.5">
            <button
              type="button"
              onClick={() => setMetric('voice')}
              aria-pressed={metric === 'voice'}
              className={cn(
                'cursor-pointer rounded-md px-2 py-0.5 text-[10.5px] font-medium transition-colors',
                metric === 'voice'
                  ? 'bg-card text-foreground shadow-xs'
                  : 'text-muted-foreground hover:text-foreground',
              )}
            >
              {t('home.heatmap.metricVoice')}
            </button>
            <button
              type="button"
              onClick={() => setMetric('tools')}
              aria-pressed={metric === 'tools'}
              className={cn(
                'cursor-pointer rounded-md px-2 py-0.5 text-[10.5px] font-medium transition-colors',
                metric === 'tools'
                  ? 'bg-card text-foreground shadow-xs'
                  : 'text-muted-foreground hover:text-foreground',
              )}
            >
              {t('home.heatmap.metricTools')}
            </button>
          </div>
        </div>
        <div className="tnum text-[11px] text-muted-foreground">
          {peakHour >= 0 ? (
            <span>
              {metric === 'voice'
                ? t('home.heatmap.mostActive', {
                    range: peakRange,
                    value: formatNumber(peakValue),
                  })
                : t('home.heatmap.mostActiveTools', {
                    range: peakRange,
                    value: formatNumber(peakValue),
                  })}
            </span>
          ) : (
            t('home.heatmap.noActivity')
          )}
        </div>
      </div>
      <div className="mt-3 grid grid-cols-12 gap-px">
        {activeSeries.map((value, hour) => (
          <div
            key={hour}
            title={`${padHour(hour)}:00 · ${formatNumber(value)} ${
              metric === 'voice' ? t('home.charUnit') : t('home.stats.totalCalls')
            }`}
            className={`flex h-9 items-end justify-center rounded-[4px] ${heatClass(value, max)} ${
              hour === peakHour && peakValue > 0 ? 'ring-1 ring-inset ring-primary' : ''
            }`}
          >
            <span
              className={`pb-0.5 font-medium text-[9px] leading-none ${
                value > 0 && value / max > 0.75
                  ? 'text-primary-foreground'
                  : value > 0 && value / max > 0.25
                    ? 'text-foreground'
                    : 'text-muted-foreground'
              }`}
            >
              {hour}
            </span>
          </div>
        ))}
      </div>
    </section>
  )
}
