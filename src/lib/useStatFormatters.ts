import { useMemo } from 'react'
import { useTranslation } from 'react-i18next'
import { getLocale } from '@/shared/i18n'

/** 缁熶竴鐨勬暟瀛?/ 鏃堕暱 / 宄板€兼棩鏍煎紡鍖栵紝渚涗富椤典笌缁熻缁勪欢鍏辩敤銆?*/
export function useStatFormatters() {
  const { t, i18n } = useTranslation()
  const locale = getLocale(i18n.language)
  const numberFormatter = useMemo(() => new Intl.NumberFormat(locale), [locale])

  const formatNumber = (value: number): string => numberFormatter.format(value)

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

  return { t, locale, formatNumber, formatDuration, formatPeakDay, formatWeekday }
}
