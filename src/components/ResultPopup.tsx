/**
 * 独立选区结果浮窗（`result` 窗口，label 由 `App.tsx` 路由）。
 *
 * 交互契约（产品要求）：
 * - **失焦绝不自动关闭**：用户切回 Word / 浏览器 / PDF 等任意应用继续操作时，本浮窗始终保留；
 * - **点击外部绝不自动关闭**：`mouse.rs::handle_outside_press` 仅关闭 hub 与 picker，绝不触碰本窗；
 * - **由用户主动关闭**：顶栏右上角 `×`、底栏「关闭」按钮、以及本窗持焦时按 `Esc`，绝不丢失过程数据；
 * - **顶栏支持拖拽移动**：浮窗挡住下方正文时可随时拖开，后端记住用户手动摆放的位置；
 * - **支持完整文本选择与稳定复制**：本窗可聚焦（`focusable: true`，已硬化去 Win11 蓝框与原生标题栏），
 *   正文 `select-text`，点「复制」优先走真实 HWND + 读回校验的后端 `copyText`（失败再回退 `navigator.clipboard`），
 *   并同步写入「最近剪贴板」；点「插入」先保底写剪贴板再还焦原应用注入，即使选中区域不可编辑也不丢数据、不自动关窗；
 * - **紧凑处理中胶囊**：后台 LLM 交互期间以 `248×54` 轻量小胶囊呈现（置于屏幕下方正中、清晰醒目、可点 `×` 取消），
 *   结果返回后平滑展开为 `440×340` 完整结果卡片。
 */
import { useCallback, useEffect, useRef, useState, type MouseEvent as ReactMouseEvent } from 'react'
import { getCurrentWindow } from '@tauri-apps/api/window'
import {
  AlertCircle,
  BookOpen,
  Check,
  ChevronDown,
  ChevronUp,
  Copy,
  CornerDownLeft,
  Globe,
  Sparkles,
  X,
} from 'lucide-react'
import { useTranslation } from 'react-i18next'
import ReactMarkdown, { type Components } from 'react-markdown'
import remarkGfm from 'remark-gfm'
import {
  INITIAL_RESULT_STATE,
  readResultPayload,
  shouldAcceptResultState,
  type ResultState,
} from '@/lib/result-popup-state'
import { cn } from '@/lib/utils'
import type { ResultUpdatePayload } from '@/lib/tauri-api'

interface InlineFeedback {
  kind: 'success' | 'info' | 'error'
  text: string
}

/**
 * 解释结果的 Markdown 排版映射：按结构渲染富文本（标题 / 列表 / 代码 / 引用 / 表格）。
 * 链接禁止跳转，防止点击把浮窗 WebView 顶走，仅保留标题提示。
 */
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

function ActionIcon({ action, className }: { action: string; className?: string }) {
  if (action === 'translate') return <Globe className={className} />
  if (action === 'polish') return <Sparkles className={className} />
  return <BookOpen className={className} />
}

export function ResultPopup() {
  const { t } = useTranslation()
  const [state, setState] = useState<ResultState>(INITIAL_RESULT_STATE)
  const [copied, setCopied] = useState(false)
  const [inserting, setInserting] = useState(false)
  const [originalExpanded, setOriginalExpanded] = useState(false)
  const [feedback, setFeedback] = useState<InlineFeedback | null>(null)

  const latestJobRef = useRef(0)
  const copyingRef = useRef(false)
  const insertingRef = useRef(false)
  const copiedTimerRef = useRef(0)
  const feedbackTimerRef = useRef(0)

  const applyPayload = useCallback((raw: ResultUpdatePayload | null | undefined) => {
    const next = readResultPayload(raw)
    setState((prev) => {
      if (!shouldAcceptResultState(prev, next)) return prev
      return next
    })
    if (next.jobId >= latestJobRef.current || next.phase === 'hidden') {
      const changedJob = next.jobId !== latestJobRef.current
      latestJobRef.current = next.phase === 'hidden' ? 0 : next.jobId
      if (changedJob || next.phase === 'hidden' || next.phase === 'processing') {
        copyingRef.current = false
        insertingRef.current = false
        setInserting(false)
        setCopied(false)
        setOriginalExpanded(false)
        setFeedback(null)
        window.clearTimeout(copiedTimerRef.current)
        window.clearTimeout(feedbackTimerRef.current)
      }
    }
  }, [])

  const showFeedback = useCallback((next: InlineFeedback, durationMs = 3200) => {
    setFeedback(next)
    window.clearTimeout(feedbackTimerRef.current)
    feedbackTimerRef.current = window.setTimeout(() => setFeedback(null), durationMs)
  }, [])

  useEffect(() => {
    document.documentElement.classList.add('overlay-html')
    let disposed = false
    // 抑制 WebView2 默认右键菜单，但**绝不绑定 blur / 点外关闭**！
    const preventContextMenu = (event: Event) => event.preventDefault()
    window.addEventListener('contextmenu', preventContextMenu)

    // 先订阅事件，再拉一份初始快照，避免首包事件早于监听器到达的竞态。
    const unsub = window.electronAPI.onResultUpdate((payload) => {
      if (!disposed) applyPayload(payload)
    })
    void window.electronAPI
      .getResultState()
      .then((snapshot) => {
        if (!disposed) applyPayload(snapshot)
      })
      .catch(() => {})

    return () => {
      disposed = true
      unsub()
      window.removeEventListener('contextmenu', preventContextMenu)
      window.clearTimeout(copiedTimerRef.current)
      window.clearTimeout(feedbackTimerRef.current)
      document.documentElement.classList.remove('overlay-html')
    }
  }, [applyPayload])

  const closePopup = useCallback((jobId?: number) => {
    const targetJob = jobId ?? 0
    setState(INITIAL_RESULT_STATE)
    latestJobRef.current = 0
    copyingRef.current = false
    insertingRef.current = false
    setInserting(false)
    setCopied(false)
    setFeedback(null)
    window.clearTimeout(copiedTimerRef.current)
    window.clearTimeout(feedbackTimerRef.current)
    void window.electronAPI.closeResultPopup(targetJob > 0 ? targetJob : undefined).catch(() => {})
  }, [])

  // 仅当结果浮窗自身持有键盘焦点时，按 Esc 关闭；在其他应用中按 Esc 绝不影响本窗。
  useEffect(() => {
    if (state.phase === 'hidden') return
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape' && document.hasFocus()) {
        event.preventDefault()
        closePopup()
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [state.phase, closePopup])

  const cancelJob = (event: ReactMouseEvent) => {
    event.stopPropagation()
    const targetJob = state.processingJobId || state.jobId
    setState(INITIAL_RESULT_STATE)
    latestJobRef.current = 0
    copyingRef.current = false
    insertingRef.current = false
    setInserting(false)
    setCopied(false)
    setFeedback(null)
    window.clearTimeout(copiedTimerRef.current)
    window.clearTimeout(feedbackTimerRef.current)
    void window.electronAPI.cancelResultJob(targetJob).catch(() => {})
  }

  const cancelBackgroundJob = (event: ReactMouseEvent) => {
    event.stopPropagation()
    const targetJob = state.processingJobId
    if (!targetJob) return
    setState((prev) => ({
      ...prev,
      processingInBackground: false,
      processingJobId: 0,
    }))
    void window.electronAPI.cancelResultJob(targetJob).catch(() => {})
  }

  const handleHeaderMouseDown = (event: ReactMouseEvent<HTMLDivElement>) => {
    if (event.button !== 0) return
    const target = event.target as HTMLElement | null
    if (target?.closest('button')) return
    try {
      void getCurrentWindow()
        .startDragging()
        .then(() => {
          void window.electronAPI.markResultUserMoved().catch(() => {})
        })
        .catch(() => {})
    } catch {
      // 浏览器预览（无 Tauri 宿主）忽略拖拽。
    }
  }

  const handleCopy = async (event: ReactMouseEvent) => {
    event.stopPropagation()
    if (!state.content || insertingRef.current || copyingRef.current) return
    const targetJob = state.jobId
    const textToCopy = state.content
    copyingRef.current = true
    setFeedback(null)

    let ok = false
    try {
      await window.electronAPI.copyText(textToCopy)
      ok = true
    } catch {
      // 后端写入或读回校验失败时，走浏览器原生剪贴板 API 兜底一次。
      try {
        await navigator.clipboard.writeText(textToCopy)
        ok = true
      } catch {
        ok = false
      }
    } finally {
      copyingRef.current = false
    }

    if (latestJobRef.current !== targetJob) return
    if (ok) {
      setCopied(true)
      showFeedback({ kind: 'success', text: t('hub.copiedToClipboard') }, 2200)
      window.clearTimeout(copiedTimerRef.current)
      copiedTimerRef.current = window.setTimeout(() => setCopied(false), 1600)
    } else {
      showFeedback({ kind: 'error', text: t('hub.copyFailed') }, 3500)
    }
  }

  const handleInsert = async (event: ReactMouseEvent) => {
    event.stopPropagation()
    if (!state.canInsert || !state.jobId || insertingRef.current) return
    const targetJob = state.jobId
    insertingRef.current = true
    setInserting(true)
    setFeedback(null)
    try {
      const outcome = await window.electronAPI.insertResultContent(targetJob)
      if (latestJobRef.current !== targetJob) return
      if (outcome === 'copiedOnly') {
        showFeedback({ kind: 'info', text: t('hub.copiedOnlyDone') }, 4500)
      } else if (outcome === 'injected') {
        showFeedback({ kind: 'info', text: t('hub.insertedEditableHint') }, 5000)
      }
    } catch (err) {
      if (latestJobRef.current !== targetJob) return
      const message =
        typeof err === 'string' && err.trim()
          ? err.trim()
          : err instanceof Error && err.message.trim()
            ? err.message.trim()
            : t('hub.insertFailed')
      showFeedback({ kind: 'error', text: message }, 5000)
    } finally {
      insertingRef.current = false
      if (latestJobRef.current === targetJob) {
        setInserting(false)
      }
    }
  }

  const actionProcessingText = (() => {
    switch (state.action) {
      case 'translate':
        return t('hub.processingTranslate')
      case 'polish':
        return t('hub.processingPolish')
      case 'explain':
        return t('hub.processingExplain')
      default:
        return t('hub.processing')
    }
  })()

  const actionTitle = (() => {
    if (state.phase === 'error') return t('result.errorTitle')
    switch (state.action) {
      case 'translate':
        return t('hub.translateTitle')
      case 'polish':
        return t('hub.polishTitle')
      case 'explain':
        return t('hub.explainTitle')
      default:
        return t('hub.translateTitle')
    }
  })()

  // hidden 态不画任何像素，确保隐藏前最后一帧也是透明空窗。
  if (state.phase === 'hidden') {
    return null
  }

  // 紧凑处理中胶囊形态（248×54，落在屏幕下方正中，醒目清晰、不遮挡正文、可取消）。
  // 跟随当前主题语义色（bg-popover / text-popover-foreground），展开为完整卡片时视觉无缝衔接。
  if (state.phase === 'processing') {
    return (
      <div className="fixed inset-0 flex items-center justify-center overflow-hidden p-1">
        <div className="result-pill-enter flex h-[46px] w-full items-center gap-2.5 rounded-full bg-popover/96 px-4 text-popover-foreground shadow-2xl ring-1 ring-border/90 backdrop-blur-md">
          <span className="relative flex h-6 w-6 shrink-0 items-center justify-center rounded-full border border-border/70 bg-primary/12">
            <span className="absolute inset-[2px] animate-spin rounded-full border-2 border-l-transparent border-r-transparent border-t-primary border-b-primary/25 [animation-duration:1.1s]" />
            <ActionIcon action={state.action} className="h-3.5 w-3.5 text-primary" />
          </span>
          <span className="min-w-0 flex-1 truncate text-[13px] font-medium text-foreground">
            {actionProcessingText}
          </span>
          <button
            type="button"
            onClick={cancelJob}
            className="flex h-6 w-6 shrink-0 cursor-pointer items-center justify-center rounded-full text-muted-foreground transition-colors hover:bg-destructive/12 hover:text-destructive"
            title={t('hub.cancel')}
            aria-label={t('hub.cancel')}
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      </div>
    )
  }

  const isError = state.phase === 'error'
  const isExplain = state.action === 'explain'
  const canExpandOriginal = state.original.length > 46 || state.original.includes('\n')

  return (
    <div className="fixed inset-0 overflow-hidden p-2.5">
      <div className="result-card-enter flex h-full w-full flex-col overflow-hidden rounded-2xl bg-popover/96 text-popover-foreground shadow-2xl ring-1 ring-border backdrop-blur-md">
        {/* 可拖拽顶栏：按住非按钮区域可拖动整只浮窗；右上角始终有清晰的 `×` 关闭按钮。 */}
        <div
          className="flex shrink-0 select-none items-center justify-between gap-2 border-b border-border/60 px-3.5 py-2.5 cursor-grab active:cursor-grabbing"
          onMouseDown={handleHeaderMouseDown}
        >
          <div className="flex min-w-0 items-center gap-2" data-tauri-drag-region>
            <span
              className={cn(
                'flex h-6 w-6 shrink-0 items-center justify-center rounded-lg',
                isError ? 'bg-destructive/12 text-destructive' : 'bg-primary/12 text-primary',
              )}
              data-tauri-drag-region
            >
              {isError ? (
                <AlertCircle className="h-3.5 w-3.5" />
              ) : (
                <ActionIcon action={state.action} className="h-3.5 w-3.5" />
              )}
            </span>
            <span
              className="truncate text-[13px] font-semibold text-foreground"
              data-tauri-drag-region
            >
              {actionTitle}
            </span>
            {state.action === 'translate' && state.targetLanguage && !isError && (
              <span className="shrink-0 truncate rounded-full bg-primary/10 px-2 py-0.5 text-[10px] font-medium text-primary">
                → {state.targetLanguage}
              </span>
            )}
            {state.processingInBackground && (
              <span className="inline-flex shrink-0 items-center gap-1 rounded-full bg-muted py-0.5 pl-2 pr-1 text-[10px] text-muted-foreground">
                <span className="h-2.5 w-2.5 animate-spin rounded-full border border-t-primary border-r-transparent border-b-primary/30 border-l-transparent" />
                <span className="truncate">{actionProcessingText}</span>
                {state.processingJobId > 0 && (
                  <button
                    type="button"
                    onClick={cancelBackgroundJob}
                    className="ml-0.5 flex h-4 w-4 cursor-pointer items-center justify-center rounded-full text-muted-foreground transition-colors hover:bg-destructive/15 hover:text-destructive"
                    title={t('result.cancelBackground')}
                    aria-label={t('result.cancelBackground')}
                  >
                    <X className="h-2.5 w-2.5" />
                  </button>
                )}
              </span>
            )}
          </div>
          <button
            type="button"
            onClick={(event) => {
              event.stopPropagation()
              closePopup()
            }}
            className="flex h-7 w-7 shrink-0 cursor-pointer items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-destructive/12 hover:text-destructive"
            title={t('hub.close')}
            aria-label={t('hub.close')}
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* 原文摘要条：保留过程数据，即使切走再回来也清楚刚才处理的是哪一段文字。 */}
        {state.original && (
          <div className="shrink-0 border-b border-border/40 bg-muted/35 px-3.5 py-2">
            <div className="flex items-start justify-between gap-2">
              <div
                className={cn(
                  'min-w-0 flex-1 select-text',
                  originalExpanded && 'vk-scroll max-h-24 overflow-y-auto',
                )}
              >
                <span className="mr-1.5 text-[10px] font-medium text-muted-foreground">
                  {t('result.original')}
                </span>
                <span
                  className={cn(
                    'break-words text-[11px] leading-relaxed text-muted-foreground',
                    originalExpanded ? 'whitespace-pre-wrap' : 'line-clamp-2',
                  )}
                >
                  {state.original}
                </span>
              </div>
              {canExpandOriginal && (
                <button
                  type="button"
                  onClick={() => setOriginalExpanded((prev) => !prev)}
                  className="inline-flex shrink-0 cursor-pointer items-center gap-0.5 rounded px-1.5 py-0.5 text-[10px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                >
                  {originalExpanded ? (
                    <>
                      {t('result.showLess')}
                      <ChevronUp className="h-3 w-3" />
                    </>
                  ) : (
                    <>
                      {t('result.showMore')}
                      <ChevronDown className="h-3 w-3" />
                    </>
                  )}
                </button>
              )}
            </div>
          </div>
        )}

        {/* 主内容区：支持鼠标划选复制与滚轮滚动；点击正文区绝不关闭浮窗。 */}
        <div className="vk-scroll min-h-0 flex-1 select-text overflow-y-auto px-3.5 py-2.5 text-foreground">
          {isError ? (
            <div className="rounded-xl bg-destructive/10 p-3 text-[12px] leading-relaxed text-destructive ring-1 ring-destructive/25">
              <p className="whitespace-pre-wrap break-words">
                {state.message || t('result.errorFallback')}
              </p>
            </div>
          ) : isExplain ? (
            <div className="break-words text-[12.5px] leading-relaxed text-foreground/90">
              <ReactMarkdown remarkPlugins={[remarkGfm]} components={markdownComponents}>
                {state.content}
              </ReactMarkdown>
            </div>
          ) : (
            <div className="whitespace-pre-wrap break-words text-[13px] leading-relaxed text-foreground">
              {state.content}
            </div>
          )}
          {state.note && !feedback && (
            <div className="mt-2.5 rounded-lg bg-muted/70 px-2.5 py-1.5 text-[11px] leading-snug text-muted-foreground">
              {state.note}
            </div>
          )}
        </div>

        {/* 轻量内联反馈条（复制成功 / 插入提示 / 错误信息），不遮挡正文、不自动关窗。 */}
        {feedback && (
          <div
            className={cn(
              'shrink-0 border-t border-border/40 px-3.5 py-1.5 text-[11px] leading-snug',
              feedback.kind === 'success' && 'bg-success/10 text-success',
              feedback.kind === 'info' && 'bg-primary/10 text-foreground/85',
              feedback.kind === 'error' && 'bg-destructive/10 text-destructive',
            )}
          >
            {feedback.text}
          </div>
        )}

        {/* 底部操作栏：主操作「复制」+ 可选「插入」+ 始终可见的「关闭」按钮。 */}
        <div className="flex shrink-0 items-center justify-between gap-2 border-t border-border/60 bg-popover px-3.5 py-2.5">
          <span
            className="truncate text-[10px] text-muted-foreground/80"
            title={t('result.dragHint')}
          >
            {copied ? (
              <span className="inline-flex items-center gap-1 font-medium text-success">
                <Check className="h-3 w-3" />
                {t('hub.copied')}
              </span>
            ) : (
              t('result.dragHint')
            )}
          </span>

          <div className="flex shrink-0 items-center gap-1.5">
            <button
              type="button"
              disabled={inserting}
              onClick={(event) => {
                event.stopPropagation()
                closePopup()
              }}
              className="cursor-pointer rounded-lg px-2.5 py-1 text-[11.5px] font-medium text-foreground/80 ring-1 ring-border transition-colors hover:bg-accent hover:text-foreground disabled:opacity-60"
            >
              {t('hub.close')}
            </button>

            {!isError && state.canInsert && (
              <button
                type="button"
                disabled={inserting}
                onClick={handleInsert}
                className="inline-flex cursor-pointer items-center gap-1 rounded-lg px-2.5 py-1 text-[11.5px] font-medium text-foreground ring-1 ring-border transition-colors hover:bg-accent disabled:opacity-60"
              >
                <CornerDownLeft className="h-3 w-3" />
                {inserting ? t('hub.inserting') : t('hub.insert')}
              </button>
            )}

            {!isError && (
              <button
                type="button"
                disabled={inserting}
                onClick={handleCopy}
                className={cn(
                  'inline-flex cursor-pointer items-center gap-1 rounded-lg px-3 py-1 text-[11.5px] font-medium transition-colors disabled:opacity-60',
                  copied
                    ? 'bg-success text-success-foreground'
                    : 'bg-primary text-primary-foreground hover:opacity-90',
                )}
              >
                {copied ? <Check className="h-3 w-3" /> : <Copy className="h-3 w-3" />}
                {copied ? t('hub.copied') : t('hub.copy')}
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  )
}
