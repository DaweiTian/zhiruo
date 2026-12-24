import { useMemo } from 'react'
import { useTranslation } from 'react-i18next'
import { getLocale } from '@/shared/i18n'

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
    const safe = Math.max(0, Math.round(value))
    if (safe >= 10_000) return compactFormatter.format(safe)
    return numberFormatter.format(safe)
  }

  const formatDuration = (milliseconds: number): string => {
    const totalMinutes = Math.round(milliseconds / 60000)
    const hours = Math.floor(totalMinutes / 60)
    const minutes = totalMinutes % 60

    if (hours === 0) {
      return t('time.minutes', { count: minutes, formattedCount: formatNumber(minutes) })
    }
    if (minutes === 0) {
      return t('time.hours', { count: hours, formattedCount: formatNumber(hours) })
    }
    return t('time.hoursMinutes', {
      hours: t('time.hours', { count: hours, formattedCount: formatNumber(hours) }),
      minutes: t('time.minutes', { count: minutes, formattedCount: formatNumber(minutes) }),
    })
  }

  /**
   * 秒级时长：< 1 分钟显示秒，分钟及以上复用 `formatDuration`。
   * 平均单次听写通常只有几十秒，`formatDuration` 的分钟粒度会把它抹成 0。
   * 判定用毫秒（不取整）：59.5s 若先 round 成 60 会跳变显「1 分钟」。
   */
  const formatDurationPrecise = (milliseconds: number): string => {
    if (milliseconds < 60_000) {
      const totalSeconds = Math.round(milliseconds / 1000)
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
