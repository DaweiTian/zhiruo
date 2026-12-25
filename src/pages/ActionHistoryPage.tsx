import * as React from 'react'
import {
  BookOpen,
  Check,
  Clock,
  Copy,
  Languages,
  Search,
  SlidersHorizontal,
  Sparkles,
  Trash2,
  Type,
  Zap,
  type LucideIcon,
} from 'lucide-react'
import { useTranslation } from 'react-i18next'
import ReactMarkdown, { type Components } from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { toast } from 'sonner'
import { Input } from '@/components/ui/input'
import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'
import { DEFAULT_HISTORY_RETENTION_DAYS } from '@/shared/constants'
import { getLocale } from '@/shared/i18n'
import type { ActionHistoryItem, ActionHistoryKind } from '@/shared/types'
import {
  filterAndSortActionHistory,
  formatTargetLanguageLabel,
  normalizeHistoryConfig,
} from '@/lib/history-utils'
import {
  clearCachedActionHistory,
  getCachedActionHistory,
  getCachedRetentionDays,
  invalidateOtherHistoryCaches,
  prefetchRemainingHistoryCaches,
  setCachedActionHistory,
  setCachedRetentionDays,
} from '@/lib/history-cache'
import { countCharacters } from '@/lib/stats'
import { useVirtualList } from '@/lib/useVirtualList'
import { cn } from '@/lib/utils'

interface DayGroup {
  label: string
  weekday: string
  items: ActionHistoryItem[]
}

type FlatRow =
  | { kind: 'header'; key: string; label: string; weekday: string; count: number; first: boolean }
  | { kind: 'item'; key: string; item: ActionHistoryItem; padBottom: boolean }

const HEADER_ROW_ESTIMATE = 50
const ITEM_ROW_ESTIMATE = 128

const KIND_ICON: Record<ActionHistoryKind, LucideIcon> = {
  translate: Languages,
  polish: Sparkles,
  explain: BookOpen,
}

const KIND_PREFIX: Record<ActionHistoryKind, 'translate' | 'polish' | 'explain'> = {
  translate: 'translate',
  polish: 'polish',
  explain: 'explain',
}

/** 列表卡片两行预览用：解释说明含 Markdown 语法时剥离常见行内/标题标记，保持扫读清爽。 */
function toPreviewText(text: string, kind: ActionHistoryKind): string {
  if (kind !== 'explain') return text
  return text
    .replace(/```[\w-]*\n?/g, '')
    .replace(/^#{1,6}\s+(.+)$/gm, '$1 — ')
    .replace(/\*\*([^*]+)\*\*/g, '$1')
    .replace(/\*([^*]+)\*/g, '$1')
    .replace(/`([^`]+)`/g, '$1')
    .replace(/^>\s?/gm, '')
    .replace(/^[-*+]\s+/gm, '· ')
    .replace(/\n{2,}/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
}

const markdownComponents: Components = {
  h1: ({ node: _node, children, ...props }) => (
    <h1 className="mb-2 mt-3 text-[14px] font-semibold text-foreground first:mt-0" {...props}>
      {children}
    </h1>
  ),
  h2: ({ node: _node, children, ...props }) => (
    <h2 className="mb-1.5 mt-2.5 text-[13px] font-semibold text-foreground first:mt-0" {...props}>
      {children}
    </h2>
  ),
  h3: ({ node: _node, children, ...props }) => (
    <h3 className="mb-1 mt-2 text-[12px] font-semibold text-foreground first:mt-0" {...props}>
      {children}
    </h3>
  ),
  p: ({ node: _node, children, ...props }) => (
    <p className="mb-2 last:mb-0" {...props}>
      {children}
    </p>
  ),
  ul: ({ node: _node, children, ...props }) => (
    <ul className="mb-2 list-disc space-y-0.5 pl-5" {...props}>
      {children}
    </ul>
  ),
  ol: ({ node: _node, children, ...props }) => (
    <ol className="mb-2 list-decimal space-y-0.5 pl-5" {...props}>
      {children}
    </ol>
  ),
  li: ({ node: _node, children, ...props }) => (
    <li className="break-words" {...props}>
      {children}
    </li>
  ),
  strong: ({ node: _node, children, ...props }) => (
    <strong className="font-semibold text-foreground" {...props}>
      {children}
    </strong>
  ),
  a: ({ node: _node, children, href, ...props }) => (
    <a
      className="text-primary underline underline-offset-2"
      href={href}
      title={href}
      onClick={(event) => event.preventDefault()}
      {...props}
    >
      {children}
    </a>
  ),
  blockquote: ({ node: _node, children, ...props }) => (
    <blockquote className="my-2 border-l-2 border-border pl-3 text-muted-foreground" {...props}>
      {children}
    </blockquote>
  ),
  hr: ({ node: _node, ...props }) => <hr className="my-3 border-border" {...props} />,
  pre: ({ node: _node, children, ...props }) => (
    <pre
      className="my-2 overflow-x-auto rounded-lg bg-muted/70 p-2.5 text-[11px] leading-relaxed"
      {...props}
    >
      {children}
    </pre>
  ),
  code: ({ node: _node, className, children, ...props }) => {
    const fenced = typeof className === 'string' && className.length > 0
    return (
      <code
        className={
          fenced
            ? 'block whitespace-pre font-mono'
            : 'rounded bg-muted/70 px-1 py-0.5 font-mono text-[11px]'
        }
        {...props}
      >
        {children}
      </code>
    )
  },
  table: ({ node: _node, children, ...props }) => (
    <div className="my-2 overflow-x-auto">
      <table className="w-full border-collapse text-[11px]" {...props}>
        {children}
      </table>
    </div>
  ),
  th: ({ node: _node, children, ...props }) => (
    <th className="border border-border bg-muted/60 px-2 py-1 text-left font-medium" {...props}>
      {children}
    </th>
  ),
  td: ({ node: _node, children, ...props }) => (
    <td className="border border-border px-2 py-1" {...props}>
      {children}
    </td>
  ),
}

export interface ActionHistoryPageProps {
  kind: ActionHistoryKind
}

export default function ActionHistoryPage({ kind }: ActionHistoryPageProps) {
  const { t, i18n } = useTranslation()
  const initialCache = React.useRef(getCachedActionHistory(kind)).current
  const [prevKind, setPrevKind] = React.useState<ActionHistoryKind>(kind)
  const [searchQuery, setSearchQuery] = React.useState('')
  const [sortOrder, setSortOrder] = React.useState<'newest' | 'oldest'>('newest')
  const [items, setItems] = React.useState<ActionHistoryItem[]>(() => initialCache?.items ?? [])
  const [loading, setLoading] = React.useState<boolean>(() => initialCache === null)
  const [selectedId, setSelectedId] = React.useState<string | null>(
    () => initialCache?.items[0]?.id ?? null,
  )
  const [retentionDays, setRetentionDays] = React.useState<number>(
    () => getCachedRetentionDays() ?? DEFAULT_HISTORY_RETENTION_DAYS,
  )
  const [copiedTarget, setCopiedTarget] = React.useState<{
    itemId: string
    target: 'result' | 'original'
  } | null>(null)
  const [confirmTarget, setConfirmTarget] = React.useState<
    { kind: 'delete'; item: ActionHistoryItem } | { kind: 'clear' } | null
  >(null)
  const copiedTimerRef = React.useRef<number | null>(null)
  const listRef = React.useRef<HTMLDivElement>(null)
  const kindRef = React.useRef<ActionHistoryKind>(kind)
  kindRef.current = kind
  const loadSeqRef = React.useRef(0)

  // 切换历史类别时在同一次 render 内同步落到目标类别缓存（零中间旧态提交、零闪落）。
  if (prevKind !== kind) {
    const cached = getCachedActionHistory(kind)
    loadSeqRef.current += 1
    setPrevKind(kind)
    setSearchQuery('')
    setCopiedTarget(null)
    setConfirmTarget(null)
    setItems(cached?.items ?? [])
    setSelectedId(cached?.items[0]?.id ?? null)
    setLoading(cached === null)
  }

  const prefix = KIND_PREFIX[kind]
  const KindIcon = KIND_ICON[kind]
  const locale = getLocale(i18n.language)
  const numberFormatter = React.useMemo(() => new Intl.NumberFormat(locale), [locale])
  const formatNumber = React.useCallback(
    (value: number) => numberFormatter.format(value),
    [numberFormatter],
  )

  const formatTime = React.useCallback(
    (timestamp: number) =>
      new Intl.DateTimeFormat(locale, { hour: '2-digit', minute: '2-digit' }).format(
        new Date(timestamp),
      ),
    [locale],
  )

  const weekdayFormatter = React.useMemo(
    () => new Intl.DateTimeFormat(locale, { weekday: 'short' }),
    [locale],
  )
  const formatWeekday = React.useCallback(
    (timestamp: number) => weekdayFormatter.format(new Date(timestamp)),
    [weekdayFormatter],
  )

  const formatDateGroup = React.useCallback(
    (timestamp: number) => {
      const date = new Date(timestamp)
      const now = new Date()
      const today = new Date(now.getFullYear(), now.getMonth(), now.getDate())
      const yesterday = new Date(today)
      yesterday.setDate(yesterday.getDate() - 1)
      const itemDate = new Date(date.getFullYear(), date.getMonth(), date.getDate())

      if (itemDate.getTime() === today.getTime()) return t('history.today')
      if (itemDate.getTime() === yesterday.getTime()) return t('history.yesterday')

      return new Intl.DateTimeFormat(locale, {
        month: 'short',
        day: 'numeric',
        year: itemDate.getFullYear() !== now.getFullYear() ? 'numeric' : undefined,
      }).format(date)
    },
    [locale, t],
  )

  const reportError = React.useCallback((message: string, error: unknown) => {
    const detail = error instanceof Error ? `${message}: ${error.message}` : message
    window.electronAPI.log?.({ level: 'error', message: detail, scope: 'action-history' })
  }, [])

  const loadItems = React.useCallback(
    async (silent = false) => {
      const targetKind = kind
      const seq = ++loadSeqRef.current
      try {
        if (!silent && !getCachedActionHistory(targetKind)) setLoading(true)
        const [data, config] = await Promise.all([
          window.electronAPI.getActionHistory(targetKind),
          window.electronAPI.getConfig().catch(() => null),
        ])
        const nextRetentionDays = config
          ? normalizeHistoryConfig(config.history).retentionDays
          : undefined
        setCachedActionHistory(targetKind, data, nextRetentionDays)
        if (seq !== loadSeqRef.current || kindRef.current !== targetKind) return
        setItems(data)
        setSelectedId((prev) =>
          prev && data.some((item) => item.id === prev) ? prev : (data[0]?.id ?? null),
        )
        if (nextRetentionDays !== undefined) {
          setRetentionDays(nextRetentionDays)
        }
      } catch (error) {
        if (seq !== loadSeqRef.current || kindRef.current !== targetKind) return
        reportError(`Failed to load ${targetKind} history`, error)
        if (!silent) toast.error(t('history.loadFailed'))
      } finally {
        if (seq === loadSeqRef.current && kindRef.current === targetKind) setLoading(false)
      }
    },
    [kind, reportError, t],
  )

  // 切换 kind 或首次挂载时在绘制前归零滚动位置，防止虚拟列表继承旧滚动偏移。
  React.useLayoutEffect(() => {
    const scroller = listRef.current?.closest('.vk-scroll') as HTMLElement | null
    if (scroller) scroller.scrollTop = 0
  }, [kind])

  React.useEffect(() => {
    const hasCache = getCachedActionHistory(kind) !== null
    void loadItems(hasCache).then(() => {
      void prefetchRemainingHistoryCaches(kind)
    })
  }, [kind, loadItems])

  React.useEffect(() => {
    const unsubAction = window.electronAPI.onActionHistoryUpdated((payload) => {
      if (!payload?.kind) {
        invalidateOtherHistoryCaches(kind)
        void loadItems(true)
      } else if (payload.kind === kind) {
        void loadItems(true)
      } else {
        invalidateOtherHistoryCaches(payload.kind as ActionHistoryKind)
      }
    })
    const unsubConfig = window.electronAPI.onConfigUpdated((nextConfig) => {
      const days = normalizeHistoryConfig(nextConfig?.history).retentionDays
      setRetentionDays(days)
      setCachedRetentionDays(days)
      void loadItems(true)
    })
    return () => {
      unsubAction()
      unsubConfig()
    }
  }, [kind, loadItems])

  const filteredItems = React.useMemo(
    () => filterAndSortActionHistory(items, searchQuery, sortOrder),
    [items, searchQuery, sortOrder],
  )

  const groupedItems = React.useMemo<DayGroup[]>(() => {
    const groups: DayGroup[] = []
    const index = new Map<string, DayGroup>()
    filteredItems.forEach((item) => {
      const label = formatDateGroup(item.timestamp)
      let group = index.get(label)
      if (!group) {
        group = { label, weekday: formatWeekday(item.timestamp), items: [] }
        index.set(label, group)
        groups.push(group)
      }
      group.items.push(item)
    })
    return groups
  }, [filteredItems, formatDateGroup, formatWeekday])

  const flatRows = React.useMemo<FlatRow[]>(() => {
    const rows: FlatRow[] = []
    groupedItems.forEach((group) => {
      rows.push({
        kind: 'header',
        key: `h:${kind}:${group.label}`,
        label: group.label,
        weekday: group.weekday,
        count: group.items.length,
        first: rows.length === 0,
      })
      group.items.forEach((item) => {
        rows.push({ kind: 'item', key: `i:${kind}:${item.id}`, item, padBottom: true })
      })
    })
    for (let i = 0; i < rows.length; i += 1) {
      const row = rows[i]
      if (row.kind === 'item') {
        const next = rows[i + 1]
        row.padBottom = next !== undefined && next.kind === 'item'
      }
    }
    return rows
  }, [groupedItems, kind])

  const virtualRows = React.useMemo(
    () =>
      flatRows.map((row) => ({
        key: row.key,
        estimate: row.kind === 'header' ? HEADER_ROW_ESTIMATE : ITEM_ROW_ESTIMATE,
      })),
    [flatRows],
  )

  const { visibleWindow, measureRef } = useVirtualList(virtualRows, listRef)
  const visibleRows = flatRows.slice(visibleWindow.start, visibleWindow.end)

  // 选中项始终跟随当前筛选结果：搜索后若原选中项被过滤掉，自动落到第一条匹配项。
  const selected = React.useMemo(() => {
    if (filteredItems.length === 0) return null
    const match = filteredItems.find((item) => item.id === selectedId)
    return match ?? filteredItems[0] ?? null
  }, [filteredItems, selectedId])

  const selectItem = React.useCallback((id: string) => {
    setSelectedId(id)
  }, [])

  React.useEffect(() => {
    return () => {
      if (copiedTimerRef.current !== null) {
        window.clearTimeout(copiedTimerRef.current)
      }
    }
  }, [])

  const copyToClipboard = React.useCallback(
    async (text: string, target?: 'result' | 'original', itemId?: string) => {
      try {
        if (window.electronAPI.copyText) {
          await window.electronAPI.copyText(text)
        } else {
          await navigator.clipboard.writeText(text)
        }
        if (target && itemId) {
          setCopiedTarget({ itemId, target })
          if (copiedTimerRef.current !== null) window.clearTimeout(copiedTimerRef.current)
          copiedTimerRef.current = window.setTimeout(() => setCopiedTarget(null), 1600)
        }
        toast.success(t('history.copySuccess'))
      } catch {
        try {
          await navigator.clipboard.writeText(text)
          if (target && itemId) {
            setCopiedTarget({ itemId, target })
            if (copiedTimerRef.current !== null) window.clearTimeout(copiedTimerRef.current)
            copiedTimerRef.current = window.setTimeout(() => setCopiedTarget(null), 1600)
          }
          toast.success(t('history.copySuccess'))
        } catch (error) {
          reportError('Failed to copy action history text', error)
          toast.error(t('history.copyFailed'))
        }
      }
    },
    [reportError, t],
  )

  const deleteItem = React.useCallback(
    async (id: string) => {
      try {
        await window.electronAPI.deleteActionHistoryItem(kind, id)
        const nextList = items.filter((item) => item.id !== id)
        setItems(nextList)
        setCachedActionHistory(kind, nextList)
        setSelectedId((prev) => {
          if (prev !== id) return prev
          if (nextList.length === 0) return null
          const oldIdx = items.findIndex((item) => item.id === id)
          const fallback = nextList[Math.min(Math.max(oldIdx, 0), nextList.length - 1)]
          return fallback?.id ?? null
        })
        toast.success(t('history.deleteSuccess'))
      } catch (error) {
        reportError(`Failed to delete ${kind} history item`, error)
        toast.error(t('history.deleteFailed'))
      }
    },
    [items, kind, reportError, t],
  )

  const clearAll = React.useCallback(async () => {
    try {
      await window.electronAPI.clearActionHistory(kind)
      setItems([])
      setSelectedId(null)
      clearCachedActionHistory(kind)
      toast.success(t('history.clearSuccess'))
    } catch (error) {
      reportError(`Failed to clear ${kind} history`, error)
      toast.error(t('history.clearFailed'))
    }
  }, [kind, reportError, t])

  const requestDelete = React.useCallback((item: ActionHistoryItem) => {
    setConfirmTarget({ kind: 'delete', item })
  }, [])

  const requestClear = React.useCallback(() => {
    setConfirmTarget({ kind: 'clear' })
  }, [])

  const confirmDestructive = React.useCallback(() => {
    const target = confirmTarget
    setConfirmTarget(null)
    if (!target) return
    if (target.kind === 'delete') void deleteItem(target.item.id)
    else void clearAll()
  }, [confirmTarget, clearAll, deleteItem])

  const recordCount = t(`actionHistory.${prefix}.recordCount`, {
    count: items.length,
    formattedCount: formatNumber(items.length),
  })

  const resultLabel = t(`actionHistory.${prefix}.resultLabel`)

  return (
    <div className="mx-auto max-w-[1040px] px-8 py-7">
      <div className="flex flex-wrap items-end justify-between gap-4">
        <div>
          <span className="inline-flex items-center gap-1.5 text-[11px] font-semibold tracking-[0.06em] text-primary">
            <KindIcon className="h-3 w-3" />
            {t(`actionHistory.${prefix}.eyebrow`)}
          </span>
          <h1 className="mt-2 font-display text-[27px] font-bold tracking-tight text-foreground">
            {t(`actionHistory.${prefix}.title`)}
          </h1>
          <p className="mt-2 flex flex-wrap items-center gap-2 text-sm text-muted-foreground">
            <span>
              {loading && items.length === 0
                ? t('history.loading')
                : items.length > 0
                  ? recordCount
                  : t(`actionHistory.${prefix}.empty`)}
            </span>
            <span className="h-1 w-1 rounded-full bg-muted-foreground/40" />
            <button
              type="button"
              onClick={() => {
                window.location.hash = '/settings'
              }}
              title={t('settings.history.openSettingsHint')}
              className="cursor-pointer text-muted-foreground/70 transition-colors hover:text-foreground hover:underline"
            >
              {retentionDays === 0
                ? t('history.autoSaveForever')
                : t('history.autoSaveLimit', {
                    count: retentionDays,
                    formattedCount: formatNumber(retentionDays),
                  })}
            </button>
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <div className="relative w-60">
            <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-muted-foreground" />
            <Input
              placeholder={t('actionHistory.searchPlaceholder')}
              className="h-9 pl-9"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
            />
          </div>
          <Select value={sortOrder} onValueChange={(v) => setSortOrder(v as 'newest' | 'oldest')}>
            <SelectTrigger className="h-9 w-[124px]">
              <div className="flex items-center gap-2">
                <SlidersHorizontal className="h-3.5 w-3.5 text-muted-foreground" />
                <SelectValue placeholder={t('history.sortPlaceholder')} />
              </div>
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="newest">{t('history.sortNewest')}</SelectItem>
              <SelectItem value="oldest">{t('history.sortOldest')}</SelectItem>
            </SelectContent>
          </Select>
          {items.length > 0 && (
            <Button
              variant="ghost"
              size="icon-sm"
              onClick={requestClear}
              title={t('history.clearTitle')}
              className="text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
            >
              <Trash2 className="h-4 w-4" />
            </Button>
          )}
        </div>
      </div>

      {loading && items.length === 0 ? (
        <ActionHistoryLoadingSkeleton label={t('history.loading')} />
      ) : filteredItems.length === 0 ? (
        <div className="mt-6 rounded-2xl border bg-card shadow-sm">
          <ActionEmptyState
            icon={KindIcon}
            none={items.length === 0}
            title={
              items.length === 0
                ? t(`actionHistory.${prefix}.emptyTitleNone`)
                : t('history.emptyTitleNoMatch')
            }
            desc={
              items.length === 0
                ? t(`actionHistory.${prefix}.emptyDescNone`)
                : t('history.emptyDescNoMatch')
            }
          />
        </div>
      ) : (
        <div className="mt-6 grid items-start gap-4 lg:grid-cols-[minmax(0,1fr)_332px]">
          <div ref={listRef} className="flex flex-col">
            <div style={{ height: visibleWindow.topSpacer }} aria-hidden />
            {visibleRows.map((row) =>
              row.kind === 'header' ? (
                <div
                  key={row.key}
                  ref={measureRef(row.key)}
                  className={cn(row.first ? 'pb-2.5' : 'pb-2.5 pt-5')}
                >
                  <div className="flex items-center gap-2.5">
                    <span className="font-display text-sm font-semibold text-foreground">
                      {row.label}
                    </span>
                    <span className="text-[11px] text-muted-foreground">{row.weekday}</span>
                    <span className="ml-auto font-mono text-[11px] text-muted-foreground">
                      {t('history.groupCount', {
                        count: row.count,
                        formattedCount: formatNumber(row.count),
                      })}
                    </span>
                  </div>
                </div>
              ) : (
                <div
                  key={row.key}
                  ref={measureRef(row.key)}
                  className={row.padBottom ? 'pb-2' : undefined}
                >
                  <ActionHistoryRow
                    item={row.item}
                    kind={kind}
                    icon={KindIcon}
                    selected={selectedId === row.item.id}
                    time={formatTime(row.item.timestamp)}
                    resultChars={formatNumber(countCharacters(row.item.result))}
                    tokenCount={row.item.usage?.totalTokens ?? 0}
                    tokenEstimated={Boolean(row.item.usage?.estimated)}
                    targetLanguageLabel={
                      kind === 'translate'
                        ? formatTargetLanguageLabel(row.item.targetLanguage, i18n.language)
                        : ''
                    }
                    onSelect={selectItem}
                    onCopy={copyToClipboard}
                    onDelete={requestDelete}
                    copyTitle={t('actionHistory.copyResult')}
                    deleteTitle={t('history.deleteTitle')}
                    originalLabel={t('actionHistory.originalLabel')}
                    resultLabel={resultLabel}
                    charUnit={t('home.charUnit')}
                  />
                </div>
              ),
            )}
            <div style={{ height: visibleWindow.bottomSpacer }} aria-hidden />
          </div>

          <ActionDetailPane
            item={selected}
            kind={kind}
            icon={KindIcon}
            resultLabel={resultLabel}
            copiedTarget={
              selected && copiedTarget?.itemId === selected.id ? copiedTarget.target : null
            }
            formatNumber={formatNumber}
            formatTime={formatTime}
            dateLabel={selected ? formatDateGroup(selected.timestamp) : ''}
            weekday={selected ? formatWeekday(selected.timestamp) : ''}
            targetLanguageLabel={
              selected && kind === 'translate'
                ? formatTargetLanguageLabel(selected.targetLanguage, i18n.language)
                : ''
            }
            onCopy={(text, target) => void copyToClipboard(text, target, selected?.id)}
            onDelete={requestDelete}
          />
        </div>
      )}

      <Dialog
        open={confirmTarget !== null}
        onOpenChange={(open) => !open && setConfirmTarget(null)}
      >
        <DialogContent className="sm:max-w-md" showCloseButton={false}>
          <DialogHeader>
            <DialogTitle>
              {confirmTarget?.kind === 'clear'
                ? t(`actionHistory.${prefix}.clearConfirmTitle`)
                : t('history.deleteConfirmTitle')}
            </DialogTitle>
            <DialogDescription>
              {confirmTarget?.kind === 'clear'
                ? t(`actionHistory.${prefix}.clearConfirm`)
                : t('history.deleteConfirm')}
            </DialogDescription>
          </DialogHeader>
          {confirmTarget?.kind === 'delete' && confirmTarget.item.result ? (
            <p className="line-clamp-2 rounded-lg border bg-secondary/50 px-3 py-2 text-[13px] leading-relaxed text-muted-foreground">
              {confirmTarget.item.result}
            </p>
          ) : null}
          <DialogFooter>
            <Button variant="outline" size="sm" onClick={() => setConfirmTarget(null)}>
              {t('history.dialogCancel')}
            </Button>
            <Button
              variant="destructive"
              size="sm"
              onClick={confirmDestructive}
              className="cursor-pointer"
            >
              {confirmTarget?.kind === 'clear' ? t('history.clearTitle') : t('history.deleteTitle')}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  )
}

function ActionHistoryLoadingSkeleton({ label }: { label: string }) {
  return (
    <div
      role="status"
      aria-label={label}
      className="mt-6 grid items-start gap-4 lg:grid-cols-[minmax(0,1fr)_332px]"
    >
      <div className="flex flex-col gap-2.5">
        <div className="h-5 w-24 animate-pulse rounded-md bg-muted/60" />
        {[0, 1, 2].map((idx) => (
          <div key={idx} className="rounded-xl border bg-card p-3.5 shadow-xs">
            <div className="flex gap-3">
              <div className="h-9 w-9 shrink-0 animate-pulse rounded-[10px] bg-muted/70" />
              <div className="min-w-0 flex-1 space-y-2">
                <div className="h-3.5 w-3/5 animate-pulse rounded bg-muted/50" />
                <div className="h-4 w-4/5 animate-pulse rounded bg-muted/70" />
                <div className="h-3 w-1/2 animate-pulse rounded bg-muted/40" />
              </div>
            </div>
          </div>
        ))}
      </div>
      <div className="rounded-2xl border bg-card p-5 shadow-sm">
        <div className="h-9 w-9 animate-pulse rounded-[10px] bg-muted/70" />
        <div className="mt-3 h-5 w-28 animate-pulse rounded bg-muted/60" />
        <div className="mt-4 space-y-2.5">
          <div className="h-4 w-full animate-pulse rounded bg-muted/50" />
          <div className="h-4 w-5/6 animate-pulse rounded bg-muted/50" />
          <div className="h-4 w-2/3 animate-pulse rounded bg-muted/40" />
        </div>
      </div>
    </div>
  )
}

function ActionEmptyState({
  icon: Icon,
  none,
  title,
  desc,
}: {
  icon: LucideIcon
  none: boolean
  title: string
  desc: string
}) {
  return (
    <div className="flex flex-col items-center justify-center px-5 py-16 text-center">
      <div className="mb-5 grid h-[72px] w-[72px] place-items-center rounded-[22px] bg-accent text-accent-foreground">
        {none ? <Icon className="h-8 w-8" /> : <Search className="h-8 w-8" />}
      </div>
      <h3 className="text-base font-semibold text-foreground">{title}</h3>
      <p className="mt-2 max-w-[300px] text-sm leading-relaxed text-muted-foreground">{desc}</p>
    </div>
  )
}

interface ActionHistoryRowProps {
  item: ActionHistoryItem
  kind: ActionHistoryKind
  icon: LucideIcon
  selected: boolean
  time: string
  resultChars: string
  tokenCount: number
  tokenEstimated: boolean
  targetLanguageLabel: string
  onSelect: (id: string) => void
  onCopy: (text: string) => void
  onDelete: (item: ActionHistoryItem) => void
  copyTitle: string
  deleteTitle: string
  originalLabel: string
  resultLabel: string
  charUnit: string
}

const ActionHistoryRow = React.memo(
  ({
    item,
    kind,
    icon: Icon,
    selected,
    time,
    resultChars,
    tokenCount,
    tokenEstimated,
    targetLanguageLabel,
    onSelect,
    onCopy,
    onDelete,
    copyTitle,
    deleteTitle,
    originalLabel,
    resultLabel,
    charUnit,
  }: ActionHistoryRowProps) => {
    const { t, i18n } = useTranslation()
    const numberFormatter = React.useMemo(
      () => new Intl.NumberFormat(getLocale(i18n.language)),
      [i18n.language],
    )
    const handleSelect = React.useCallback(() => onSelect(item.id), [item.id, onSelect])
    const handleCopy = React.useCallback(() => onCopy(item.result), [item.result, onCopy])
    const handleDelete = React.useCallback(() => onDelete(item), [item, onDelete])

    return (
      <div
        data-history-row="true"
        onClick={handleSelect}
        role="button"
        tabIndex={0}
        aria-pressed={selected}
        onKeyDown={(e) => {
          if (e.key === 'Enter' || e.key === ' ') {
            e.preventDefault()
            handleSelect()
          }
        }}
        className={cn(
          'vk-history-row group relative flex cursor-pointer gap-3 rounded-xl border bg-card p-3.5 shadow-sm transition-[border-color,box-shadow,transform] focus-visible:ring-3 focus-visible:ring-primary/30 hover:-translate-y-px hover:shadow-md',
          selected
            ? 'border-primary ring-3 ring-primary/15'
            : 'border-transparent hover:border-border',
        )}
      >
        <div className="grid h-9 w-9 shrink-0 place-items-center rounded-[10px] bg-accent text-accent-foreground">
          <Icon className="h-[17px] w-[17px]" />
        </div>
        <div className="min-w-0 flex-1">
          <div className="space-y-1">
            {item.original && (
              <p className="line-clamp-1 text-[12px] text-muted-foreground">
                <span className="mr-1.5 font-medium text-muted-foreground/80">
                  {originalLabel}:
                </span>
                {item.original}
              </p>
            )}
            <p className="line-clamp-2 text-[13.5px] leading-relaxed text-foreground">
              {kind === 'explain' && (
                <span className="mr-1.5 text-[11px] font-medium text-primary">{resultLabel}:</span>
              )}
              {toPreviewText(item.result, kind)}
            </p>
          </div>
          <div className="mt-2 flex flex-wrap items-center gap-2 text-[11px] text-muted-foreground">
            <span className="tnum inline-flex items-center gap-1.5 rounded-md bg-secondary px-2 py-0.5">
              <Clock className="h-3 w-3" />
              {time}
            </span>
            {targetLanguageLabel && (
              <span className="inline-flex items-center gap-1 rounded-md bg-primary/10 px-2 py-0.5 font-medium text-primary">
                <Languages className="h-3 w-3" />→ {targetLanguageLabel}
              </span>
            )}
            {item.source === 'hub' && (
              <span className="inline-flex items-center gap-1 rounded-md bg-primary/10 px-2 py-0.5 font-medium text-primary">
                <Zap className="h-3 w-3" />
                {t('actionHistory.source.hub')}
              </span>
            )}
            <span className="tnum inline-flex items-center gap-1.5 rounded-md bg-secondary px-2 py-0.5">
              <Type className="h-3 w-3" />
              {resultChars} {charUnit}
            </span>
            {tokenCount > 0 && (
              <span
                className="tnum inline-flex items-center gap-1 rounded-md bg-secondary px-2 py-0.5"
                title={tokenEstimated ? t('actionHistory.tokenEstimatedHint') : undefined}
              >
                {numberFormatter.format(tokenCount)} {t('home.stats.tokensUnit')}
                {tokenEstimated ? '*' : ''}
              </span>
            )}
          </div>
        </div>
        <div
          onClick={(e) => e.stopPropagation()}
          className="absolute right-2.5 top-2.5 flex gap-0.5 rounded-lg border bg-card p-0.5 opacity-0 shadow-md transition-opacity group-focus-within:opacity-100 group-hover:opacity-100"
        >
          <Button variant="ghost" size="icon-sm" title={copyTitle} onClick={handleCopy}>
            <Copy className="h-4 w-4" />
          </Button>
          <Button
            variant="ghost"
            size="icon-sm"
            title={deleteTitle}
            onClick={handleDelete}
            className="text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
          >
            <Trash2 className="h-4 w-4" />
          </Button>
        </div>
      </div>
    )
  },
)

ActionHistoryRow.displayName = 'ActionHistoryRow'

interface ActionDetailPaneProps {
  item: ActionHistoryItem | null
  kind: ActionHistoryKind
  icon: LucideIcon
  resultLabel: string
  copiedTarget: 'result' | 'original' | null
  formatNumber: (value: number) => string
  formatTime: (timestamp: number) => string
  dateLabel: string
  weekday: string
  targetLanguageLabel: string
  onCopy: (text: string, target: 'result' | 'original') => void
  onDelete: (item: ActionHistoryItem) => void
}

function ActionDetailPane({
  item,
  kind,
  icon: Icon,
  resultLabel,
  copiedTarget,
  formatNumber,
  formatTime,
  dateLabel,
  weekday,
  targetLanguageLabel,
  onCopy,
  onDelete,
}: ActionDetailPaneProps) {
  const { t } = useTranslation()
  if (!item) {
    return (
      <div className="sticky top-0 flex flex-col items-center justify-center rounded-2xl border bg-card px-6 py-14 text-center shadow-sm">
        <div className="mb-4 grid h-[60px] w-[60px] place-items-center rounded-[20px] bg-accent text-accent-foreground">
          <Icon className="h-7 w-7" />
        </div>
        <p className="max-w-[240px] text-sm leading-relaxed text-muted-foreground">
          {t('actionHistory.detailPlaceholder')}
        </p>
      </div>
    )
  }

  const originalChars = countCharacters(item.original)
  const resultChars = countCharacters(item.result)
  const usage = item.usage && item.usage.totalTokens > 0 ? item.usage : null
  const sourceLabel = item.source ? t(`actionHistory.source.${item.source}`) : ''

  return (
    <div className="sticky top-3 flex max-h-[min(500px,calc(100vh-245px))] flex-col overflow-hidden rounded-2xl border bg-card shadow-sm">
      <div className="border-b bg-gradient-to-b from-accent/60 to-transparent px-5 pb-4 pt-5">
        <div className="flex items-center justify-between gap-2">
          <div className="grid h-9 w-9 place-items-center rounded-[10px] bg-primary/12 text-primary">
            <Icon className="h-4 w-4" />
          </div>
          {targetLanguageLabel && (
            <span className="inline-flex items-center gap-1 rounded-full bg-primary/12 px-2.5 py-0.5 text-[11px] font-medium text-primary">
              <Languages className="h-3 w-3" />→ {targetLanguageLabel}
            </span>
          )}
        </div>
        <div className="mt-3 font-display text-[19px] font-semibold text-foreground">
          {formatTime(item.timestamp)}
        </div>
        <div className="mt-0.5 flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground">
          <span>
            {dateLabel} · {weekday}
          </span>
          {sourceLabel && (
            <span className="inline-flex items-center gap-1 rounded-full bg-secondary px-2 py-0.5 text-[10.5px] font-medium text-foreground/80">
              {item.source === 'hub' && <Zap className="h-2.5 w-2.5 text-primary" />}
              {sourceLabel}
            </span>
          )}
        </div>
      </div>

      <div className="vk-scroll flex-1 space-y-4 overflow-y-auto px-5 py-4">
        {item.original && (
          <div className="rounded-xl border bg-secondary/40 p-3">
            <div className="mb-1.5 flex items-center justify-between gap-2">
              <span className="text-[11px] font-semibold text-muted-foreground">
                {t('actionHistory.originalLabel')}
              </span>
              <button
                type="button"
                onClick={() => onCopy(item.original, 'original')}
                className="inline-flex cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
              >
                {copiedTarget === 'original' ? (
                  <Check className="h-3 w-3 text-success" />
                ) : (
                  <Copy className="h-3 w-3" />
                )}
                {copiedTarget === 'original' ? t('hub.copied') : t('actionHistory.copyOriginal')}
              </button>
            </div>
            <p className="whitespace-pre-wrap break-words text-[12.5px] leading-relaxed text-foreground/85">
              {item.original}
            </p>
          </div>
        )}

        <div>
          <div className="mb-1.5 text-[11px] font-semibold text-primary">{resultLabel}</div>
          {kind === 'explain' ? (
            <div className="break-words text-[13px] leading-[1.75] text-foreground/90">
              <ReactMarkdown remarkPlugins={[remarkGfm]} components={markdownComponents}>
                {item.result}
              </ReactMarkdown>
            </div>
          ) : (
            <p className="whitespace-pre-wrap break-words text-sm leading-[1.8] text-foreground">
              {item.result}
            </p>
          )}
        </div>
      </div>

      <div className={cn('grid gap-2 px-5 pb-4 pt-1', usage ? 'grid-cols-3' : 'grid-cols-2')}>
        <DetailStat value={formatNumber(originalChars)} label={t('actionHistory.originalChars')} />
        <DetailStat
          value={formatNumber(resultChars)}
          label={t('actionHistory.resultChars', { label: resultLabel })}
        />
        {usage && (
          <DetailStat
            value={`${formatNumber(usage.totalTokens)}${usage.estimated ? '*' : ''}`}
            label={t('actionHistory.tokens.total')}
            title={
              [
                usage.promptTokens > 0 || usage.completionTokens > 0
                  ? `${t('actionHistory.tokens.prompt')} ${formatNumber(usage.promptTokens)} / ${t('actionHistory.tokens.completion')} ${formatNumber(usage.completionTokens)}`
                  : '',
                usage.estimated ? t('actionHistory.tokenEstimatedHint') : '',
              ]
                .filter(Boolean)
                .join(' · ') || undefined
            }
          />
        )}
      </div>

      <div className="flex items-center gap-2 border-t px-5 py-3.5">
        <Button
          className={cn(
            'flex-1',
            copiedTarget === 'result' && 'bg-success text-success-foreground hover:bg-success/90',
          )}
          size="sm"
          onClick={() => onCopy(item.result, 'result')}
        >
          {copiedTarget === 'result' ? <Check className="h-4 w-4" /> : <Copy className="h-4 w-4" />}
          {copiedTarget === 'result' ? t('hub.copied') : t('actionHistory.copyResult')}
        </Button>
        <Button
          variant="ghost"
          size="icon-sm"
          title={t('history.deleteTitle')}
          onClick={() => onDelete(item)}
          className="text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
        >
          <Trash2 className="h-4 w-4" />
        </Button>
      </div>
    </div>
  )
}

function DetailStat({ value, label, title }: { value: string; label: string; title?: string }) {
  return (
    <div className="rounded-lg bg-secondary px-1.5 py-2.5 text-center" title={title}>
      <div className="tnum font-display text-[17px] font-semibold text-foreground">{value}</div>
      <div className="mt-0.5 truncate text-[10.5px] text-muted-foreground" title={label}>
        {label}
      </div>
    </div>
  )
}
