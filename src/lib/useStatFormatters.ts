import { useMemo } from 'react'
import { useTranslation } from 'react-i18next'
import { getLocale } from '@/shared/i18n'

export interface DurationParts {
  unit: 'seconds' | 'minutes' | 'hours' | 'hoursMinutes'
  seconds?: number
  minutes?: number
  hours?: number
}

/** 纯函数：把毫秒时长折算成确定性展示单位，避免 59.5s 四舍五入为「60 秒」或 NaN 溢出。 */
export function resolveDurationParts(milliseconds: number): DurationParts {
  const safeMs = Number.isFinite(milliseconds) && milliseconds > 0 ? milliseconds : 0
  const totalMinutes = Math.round(safeMs / 60_000)
  const hours = Math.floor(totalMinutes / 60)
  const minutes = totalMinutes % 60
  if (hours === 0) return { unit: 'minutes', minutes }
  if (minutes === 0) return { unit: 'hours', hours }
  return { unit: 'hoursMinutes', hours, minutes }
}

export function resolveDurationPreciseParts(milliseconds: number): DurationParts {
  const safeMs = Number.isFinite(milliseconds) && milliseconds > 0 ? milliseconds : 0
  const totalSeconds = Math.round(safeMs / 1000)
  if (totalSeconds < 60) {
    return { unit: 'seconds', seconds: totalSeconds }
  }
  return resolveDurationParts(safeMs)
}

/** 统一的数字 / 时长 / Token / 峰值日格式化 Hook，供主页与统计组件共用。 */
export function useStatFormatters() {
  const { t, i18n } = useTranslation()
  const locale = getLocale(i18n.language)
  const numberFormatter = useMemo(() => new Intl.NumberFormat(locale), [locale])
  const compactFormatter = useMemo(
    () => new Intl.NumberFormat(locale, { notation: 'compact', maximumFractionDigits: 1 }),
    [locale],
  )

  const formatNumber = (value: number): string => numberFormatter.format(value)

  /** Token 数格式化：万位及以上用紧凑记法（如 12.5K / 1.2M），小于 10,000 保留千分位整数。 */
  const formatTokens = (value: number): string => {
    const safe = Number.isFinite(value) ? Math.max(0, Math.round(value)) : 0
    if (safe >= 10_000) return compactFormatter.format(safe)
    return numberFormatter.format(safe)
  }

  const formatDuration = (milliseconds: number): string => {
    const parts = resolveDurationParts(milliseconds)
    if (parts.unit === 'minutes') {
      const minutes = parts.minutes ?? 0
      return t('time.minutes', { count: minutes, formattedCount: formatNumber(minutes) })
    }
    if (parts.unit === 'hours') {
      const hours = parts.hours ?? 0
      return t('time.hours', { count: hours, formattedCount: formatNumber(hours) })
    }
    const hours = parts.hours ?? 0
    const minutes = parts.minutes ?? 0
    return t('time.hoursMinutes', {
      hours: t('time.hours', { count: hours, formattedCount: formatNumber(hours) }),
      minutes: t('time.minutes', { count: minutes, formattedCount: formatNumber(minutes) }),
    })
  }

  /**
   * 秒级时长：< 1 分钟显示秒，分钟及以上复用 `formatDuration`。
   * 平均单次听写通常只有几十秒，`formatDuration` 的分钟粒度会把它抹成 0。
   * 先算四舍五入后的秒数：59.5s 进位到 60s 时走 `formatDuration`，避免出现「60 秒」。
   */
  const formatDurationPrecise = (milliseconds: number): string => {
    const parts = resolveDurationPreciseParts(milliseconds)
    if (parts.unit === 'seconds') {
      const totalSeconds = parts.seconds ?? 0
      return t('time.seconds', { count: totalSeconds, formattedCount: formatNumber(totalSeconds) })
    }
    return formatDuration(milliseconds)
  }

  const formatPeakDay = (dateKey: string | null): string => {
    if (!dateKey) return '-'
    const date = new Date(`${dateKey}T00:00:00`)
    return date.toLocaleDateString(locale, { month: 'short', day: 'numeric' })
  }

  /** ISO 星期（周一 = 0 … 周日 = 6）→ 本地化短星期名（周三 / Wed）。 */
  const formatWeekday = (iso: number): string => {
    const index = Math.min(6, Math.max(0, Math.round(iso)))
    // 2024-01-01 是周一；UTC 日期算星期名，避开本地时区/夏令时扰动。
    const date = new Date(Date.UTC(2024, 0, 1 + index))
    return date.toLocaleDateString(locale, { weekday: 'short', timeZone: 'UTC' })
  }

  return {
    t,
    locale,
    formatNumber,
    formatTokens,
    formatDuration,
    formatDurationPrecise,
    formatPeakDay,
    formatWeekday,
  }
}
