import { BookOpen, Languages, Sparkles, Wand2, Zap, type LucideIcon } from 'lucide-react'
import { cn } from '@/lib/utils'
import { ACTION_KINDS, type ActionSummary } from '@/lib/stats'
import type { ActionHistoryKind } from '@/shared/types'
import { useStatFormatters } from '@/lib/useStatFormatters'

interface ToolUsagePanelProps {
  actions: ActionSummary
}

const KIND_META: Record<
  ActionHistoryKind,
  {
    icon: LucideIcon
    accentText: string
    accentBg: string
    barColor: string
  }
> = {
  translate: {
    icon: Languages,
    accentText: 'text-tool-translate',
    accentBg: 'bg-tool-translate/12',
    barColor: 'bg-tool-translate',
  },
  polish: {
    icon: Sparkles,
    accentText: 'text-tool-polish',
    accentBg: 'bg-tool-polish/14',
    barColor: 'bg-tool-polish',
  },
  explain: {
    icon: BookOpen,
    accentText: 'text-tool-explain',
    accentBg: 'bg-tool-explain/12',
    barColor: 'bg-tool-explain',
  },
}

export default function ToolUsagePanel({ actions }: ToolUsagePanelProps) {
  const { t, formatNumber, formatTokens } = useStatFormatters()

  return (
    <div className="overflow-hidden rounded-2xl border bg-border/60">
      {/* 顶部汇总条：工具总调用 / 快捷 Hub 调用 / Hub Token 消耗 */}
      <div className="grid gap-px bg-border/60 sm:grid-cols-3">
        <div className="flex flex-col justify-between gap-2 bg-card px-5 py-4">
          <div className="flex items-center gap-2 text-[11px] font-medium text-muted-foreground">
            <span className="text-primary/80">
              <Wand2 className="h-3.5 w-3.5" />
            </span>
            {t('home.tools.totalCalls')}
          </div>
          <div className="flex items-baseline gap-1.5">
            <span className="tnum font-display text-[26px] font-bold leading-none tracking-tight text-foreground">
              {formatNumber(actions.totalCalls)}
            </span>
            <span className="text-xs font-medium text-muted-foreground">
              {t('home.stats.totalCalls')}
            </span>
          </div>
          <p className="text-[11px] text-muted-foreground">
            {t('home.tools.totalCallsSub', {
              formattedCount: formatNumber(actions.recentCalls),
              kinds: actions.activeToolKinds,
            })}
          </p>
        </div>

        <div className="flex flex-col justify-between gap-2 bg-card px-5 py-4">
          <div className="flex items-center gap-2 text-[11px] font-medium text-muted-foreground">
            <span className="text-primary/80">
              <Zap className="h-3.5 w-3.5" />
            </span>
            {t('home.tools.hubCalls')}
          </div>
          <div className="flex items-baseline gap-1.5">
            <span className="tnum font-display text-[26px] font-bold leading-none tracking-tight text-foreground">
              {formatNumber(actions.hubTotalCalls)}
            </span>
            <span className="text-xs font-medium text-muted-foreground">
              {t('home.stats.totalCalls')}
            </span>
          </div>
          <p className="text-[11px] text-muted-foreground">
            {t('home.tools.hubCallsSub', {
              formattedCount: formatNumber(actions.recentHubCalls),
            })}
          </p>
        </div>

        <div className="flex flex-col justify-between gap-2 bg-card px-5 py-4">
          <div className="flex items-center justify-between gap-2 text-[11px] font-medium text-muted-foreground">
            <span className="inline-flex items-center gap-2">
              <span className="text-primary/80">
                <Sparkles className="h-3.5 w-3.5" />
              </span>
              {t('home.tools.hubTokens')}
            </span>
            {actions.hasEstimatedTokens && actions.hubTotalTokens > 0 && (
              <span className="rounded bg-secondary px-1.5 py-0.5 text-[10px] font-normal text-muted-foreground">
                {t('home.tools.estimatedHint')}
              </span>
            )}
          </div>
          <div className="flex items-baseline gap-1.5">
            <span className="tnum font-display text-[26px] font-bold leading-none tracking-tight text-foreground">
              {formatTokens(actions.hubTotalTokens)}
            </span>
            <span className="text-xs font-medium text-muted-foreground">
              {t('home.stats.tokensUnit')}
            </span>
          </div>
          <p className="text-[11px] text-muted-foreground">
            {actions.totalTokens !== actions.hubTotalTokens && actions.totalTokens > 0
              ? t('home.tools.allTokensNote', { tokens: formatTokens(actions.totalTokens) })
              : t('home.tools.hubTokensSub', { tokens: formatTokens(actions.recentHubTokens) })}
          </p>
        </div>
      </div>

      {/* 三项工具独立卡片：翻译 / 润色改写 / 解释说明 */}
      <div className="grid gap-px border-t bg-border/60 sm:grid-cols-3">
        {ACTION_KINDS.map((kind) => {
          const meta = KIND_META[kind]
          const Icon = meta.icon
          const data = actions.byKind[kind]
          const sharePercent =
            actions.totalCalls > 0 ? Math.round((data.calls / actions.totalCalls) * 100) : 0
          return (
            <div key={kind} className="flex flex-col justify-between gap-3 bg-card px-5 py-4">
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <span
                    className={cn(
                      'grid h-7 w-7 shrink-0 place-items-center rounded-lg',
                      meta.accentBg,
                      meta.accentText,
                    )}
                  >
                    <Icon className="h-3.5 w-3.5" />
                  </span>
                  <span className="text-[13px] font-semibold text-foreground">
                    {t(`home.tools.kinds.${kind}`)}
                  </span>
                </div>
                {actions.totalCalls > 0 && (
                  <span className="tnum text-[11px] text-muted-foreground">
                    {t('home.tools.usageShare', { percent: sharePercent })}
                  </span>
                )}
              </div>

              <div className="grid grid-cols-2 gap-2">
                <div className="rounded-lg bg-secondary/45 px-2.5 py-2">
                  <div className="text-[10.5px] text-muted-foreground">
                    {t('home.tools.callsLabel')}
                  </div>
                  <div className="mt-0.5 flex items-baseline gap-1">
                    <span className="tnum font-display text-[19px] font-bold leading-tight text-foreground">
                      {formatNumber(data.calls)}
                    </span>
                    <span className="text-[10.5px] text-muted-foreground">
                      {t('home.stats.totalCalls')}
                    </span>
                  </div>
                </div>
                <div className="rounded-lg bg-secondary/45 px-2.5 py-2">
                  <div className="text-[10.5px] text-muted-foreground">
                    {t('home.tools.tokensLabel')}
                  </div>
                  <div className="mt-0.5 flex items-baseline gap-1">
                    <span className="tnum font-display text-[19px] font-bold leading-tight text-foreground">
                      {formatTokens(data.totalTokens)}
                    </span>
                    <span className="text-[10.5px] text-muted-foreground">
                      {t('home.stats.tokensUnit')}
                    </span>
                  </div>
                </div>
              </div>

              <div className="space-y-1.5">
                <div className="h-1.5 w-full overflow-hidden rounded-full bg-muted">
                  <div
                    className={cn(
                      'h-full rounded-full transition-[width] duration-300',
                      meta.barColor,
                    )}
                    style={{ width: `${sharePercent}%` }}
                  />
                </div>
                <div className="flex flex-wrap items-center justify-between gap-x-2 gap-y-0.5 text-[10.5px] text-muted-foreground">
                  <span className="shrink-0">
                    {t('home.tools.hubShareLabel', {
                      formattedCount: formatNumber(data.hubCalls),
                    })}
                  </span>
                  <span className="tnum">
                    {t('home.tools.recent7Delta', {
                      calls: formatNumber(data.recentCalls),
                      tokens: formatTokens(data.recentTokens),
                    })}
                  </span>
                </div>
              </div>
            </div>
          )
        })}
      </div>

      {actions.totalCalls === 0 && (
        <div className="border-t bg-card px-5 py-2.5 text-[11.5px] text-muted-foreground">
          {t('home.tools.emptyTip')}
        </div>
      )}
    </div>
  )
}
