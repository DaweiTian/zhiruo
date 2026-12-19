/**
 * 选区快捷动作 hub（`hub` 窗口）：右键常驻胶囊弹出的圆环动作面板。
 *
 * 形态（产品定稿，几何见 `lib/hub-geometry.ts`）：
 * - 自由悬浮：完整圆环均分扇区围绕胶囊（胶囊是 overlay 窗口，透过本窗中孔可见）；
 * - 贴靠屏幕边缘：只朝屏幕内展开半环（`dockEdge` 来自 Rust `hub-update`）。
 *
 * 窗口透明（`html.overlay-html` 撤掉 body 底色）：只画圆弧扇区与其上的
 * 浮动信息，扇区半透明（下方内容透得出来），不再压一块纯色黑底。
 * 窗口整只钳在屏幕工作区内、圆环不居中——`ringCenter`（环心相对窗口的
 * 偏移）把圆环 SVG 平移到胶囊中心，状态文字 / 结果卡片因此贴边时
 * 也完整可见；环心偏上时文字翻到窗口下半，绝不压扇区。
 * 贴边判定 = config `dockEdge`，未吸附但环心距窗口边不足外半径时由
 * `edgeFromRingCenter` 兜底推导（贴近屏幕边缘同样只展开朝屏幕内的半环）。
 *
 * 状态流由 Rust `hub-update` 驱动：capturing / empty / 捕获期 error 为
 * **轻提醒形态**（`notice: true`，整窗点穿、只画状态胶囊，不画圆环——
 * 空选区绝不弹一张无作用的圆环浮窗，0.5s 后 Rust 自动藏窗）；有选区才
 * 进 ready 展开圆环 → processing → done（润色改写直接替换，稍后自动收起）
 * / result（解释说明与翻译预览：Rust 会把窗口放大到 `HUB_CARD_WINDOW_SIZE`，
 * 卡片撑满窗口内边距，长文案滚动而非截断；翻译卡片提供「复制」与「插入」
 * 两枚按钮，由用户确认后通过 `confirm_hub_translate_insert` 插入）。
 * 翻译扇区先弹目标语言选择器（本窗本地态，选定语言随
 * `run_selection_hub_action` 的 `targetLanguage` 透传），润色 / 解释直接执行。
 * 收起：点扇区外任意处 / 右键 / 结果卡片关闭按钮 / Windows 全局钩子的
 * 点外点击（`mouse.rs`）。扇区文字沿弧排布（`textPath`），展开动画见
 * index.css `.hub-sector-in`，hover 动效见 `.hub-sector`。
 */
import { useEffect, useMemo, useRef, useState, type MouseEvent as ReactMouseEvent } from 'react'
import { useTranslation } from 'react-i18next'
import ReactMarkdown, { type Components } from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { toast } from 'sonner'
import {
  buildHubSectors,
  edgeFromRingCenter,
  HUB_RING_CENTER,
  HUB_VIEW_SIZE,
  type HubAction,
  type HubDockEdge,
} from '@/lib/hub-geometry'
import { cn } from '@/lib/utils'
import type { HubUpdatePayload } from '@/lib/tauri-api'
import { TARGET_LANGUAGES } from '@/shared/constants'

type HubStatus = HubUpdatePayload['status']

interface HubState {
  status: HubStatus
  action: string
  gen: number
  confirmed: boolean
  copiedOnly: boolean
  dockEdge: HubDockEdge | null
  /** 环心相对窗口左上角的偏移（CSS px）；见 `HubUpdatePayload.ringCenter`。 */
  ringCenter: { x: number; y: number }
  preview: string
  result: string
  message: string
  notice: boolean
}

function toDockEdge(value: unknown): HubDockEdge | null {
  return value === 'left' || value === 'right' || value === 'top' || value === 'bottom'
    ? value
    : null
}

/** 命令边界不可信：非有限值回退窗口正中（无偏移摆位的默认环心）。 */
function toRingCenter(value: unknown): { x: number; y: number } {
  const point = value as { x?: unknown; y?: unknown } | null | undefined
  const x = typeof point?.x === 'number' && Number.isFinite(point.x) ? point.x : HUB_RING_CENTER
  const y = typeof point?.y === 'number' && Number.isFinite(point.y) ? point.y : HUB_RING_CENTER
  return { x, y }
}

function readPayload(payload: HubUpdatePayload): HubState {
  return {
    status: payload.status ?? 'capturing',
    action: typeof payload.action === 'string' ? payload.action : '',
    gen: typeof payload.gen === 'number' && Number.isFinite(payload.gen) ? payload.gen : 0,
    confirmed: payload.confirmed === true,
    copiedOnly: payload.copiedOnly === true,
    dockEdge: toDockEdge(payload.dockEdge),
    ringCenter: toRingCenter(payload.ringCenter),
    preview: payload.preview ?? '',
    result: payload.result ?? '',
    message: payload.message ?? '',
    notice: payload.notice === true,
  }
}

const ACTION_LABEL_KEY: Record<HubAction, string> = {
  translate: 'hub.translate',
  polish: 'hub.polish',
  explain: 'hub.explain',
}

/**
 * 解释结果的 Markdown 排版映射：LLM 返回的是 Markdown 源码，按结构渲染成
 * 好读的富文本（标题 / 列表 / 代码 / 引用 / 表格），而不是一坨原始符号。
 * 链接**禁止跳转**——hub 是非激活弹窗，点了会把 webview 顶走，只保留标题提示。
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
    // 围栏代码块（带 language-* 类名）跟 pre 配对，不再套行内底色。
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

export function Hub() {
  const { t } = useTranslation()
  const [state, setState] = useState<HubState>({
    status: 'capturing',
    action: '',
    gen: 0,
    confirmed: false,
    copiedOnly: false,
    dockEdge: null,
    ringCenter: { x: HUB_RING_CENTER, y: HUB_RING_CENTER },
    preview: '',
    result: '',
    message: '',
    notice: true,
  })
  const [copied, setCopied] = useState(false)
  const [inserting, setInserting] = useState(false)
  const copiedResetTimerRef = useRef(0)
  const latestGenRef = useRef(0)
  const insertingRef = useRef(false)
  /** 翻译目标语言选择器（本窗本地态）：点「翻译」扇区先选语言，再执行。 */
  const [pickingLanguage, setPickingLanguage] = useState(false)
  /** 设置里的当前目标语言：选择器里高亮，方便一眼找到默认项。 */
  const [defaultLanguage, setDefaultLanguage] = useState('')

  useEffect(() => {
    // 透明窗体：撤掉 body 主题底色，只剩扇区 / 浮动信息（同 HUD 的 overlay-html）。
    document.documentElement.classList.add('overlay-html')
    // WebView2 默认右键菜单是块黑底矩形面板——抑制掉；右键 = 收起（toggle 手势）。
    const preventContextMenu = (event: Event) => event.preventDefault()
    window.addEventListener('contextmenu', preventContextMenu)
    const unsub = window.electronAPI.onHubUpdate((payload) => {
      const next = readPayload(payload)
      const nextGen = next.gen
      if (nextGen > 0 && nextGen < latestGenRef.current) return
      const prevGen = latestGenRef.current
      if (nextGen > latestGenRef.current) latestGenRef.current = nextGen
      setState(next)
      // 离开 ready（处理中 / 结果 / 轻提醒）即收起语言选择器，不残留到下一轮。
      if (next.status !== 'ready') setPickingLanguage(false)
      if (next.status !== 'result' || (nextGen > 0 && nextGen !== prevGen)) {
        insertingRef.current = false
        setInserting(false)
        setCopied(false)
        window.clearTimeout(copiedResetTimerRef.current)
      }
    })
    return () => {
      unsub()
      window.removeEventListener('contextmenu', preventContextMenu)
      window.clearTimeout(copiedResetTimerRef.current)
      document.documentElement.classList.remove('overlay-html')
    }
  }, [])

  // 只有 ready 态扇区可点（语言选择器弹出时先选语言，扇区暂不可点）；
  // capturing / empty / processing / done / result 只读。
  const interactive = state.status === 'ready' && !pickingLanguage
  const ringDimmed = state.status === 'processing' || state.status === 'done'
  const isConfirmedDone = state.status === 'done' && state.confirmed
  const isTranslateResult = state.status === 'result' && state.action === 'translate'
  // 轻提醒 / 语言选择 / 结果卡片 / 确认插入完成态：不画圆环。
  const showRing =
    state.status !== 'result' && !isConfirmedDone && !state.notice && !pickingLanguage

  // 贴边判定：吸附态（config dockEdge）优先；未吸附但环心距窗口边不足外半径
  // （贴近屏幕边缘）由几何推导兜底——全环会被窗口裁缺，同样只展开半环。
  const dockEdge = useMemo(
    () => state.dockEdge ?? edgeFromRingCenter(state.ringCenter),
    [state.dockEdge, state.ringCenter],
  )
  const sectors = useMemo(() => buildHubSectors(dockEdge), [dockEdge])

  // 浮动信息贴窗口哪条横边：环心偏上（贴上边 / 贴近屏幕上沿）时翻到下半，
  // 避免文字压在扇区上；其余情况保持上沿（自由悬浮的定稿形态）。
  const infoAtBottom = state.ringCenter.y < HUB_RING_CENTER

  const close = () => {
    void window.electronAPI.closeSelectionHub().catch(() => {})
  }

  const runAction = (event: ReactMouseEvent, action: HubAction) => {
    event.stopPropagation()
    if (!interactive) return
    if (action === 'translate') {
      // 翻译先选目标语言（不再固定用设置里的默认语言）。
      setPickingLanguage(true)
      void window.electronAPI
        .getConfig()
        .then((config) => setDefaultLanguage(config.translation?.targetLanguage ?? ''))
        .catch(() => setDefaultLanguage(''))
      return
    }
    void window.electronAPI.runSelectionHubAction(action).catch(() => {})
  }

  const runTranslate = (event: ReactMouseEvent, targetLanguage: string) => {
    event.stopPropagation()
    setPickingLanguage(false)
    void window.electronAPI.runSelectionHubAction('translate', targetLanguage).catch(() => {})
  }

  const copyResult = (event: ReactMouseEvent) => {
    event.stopPropagation()
    if (!state.result || insertingRef.current) return
    const targetGen = state.gen || latestGenRef.current
    void window.electronAPI
      .copyText(state.result)
      .then(() => {
        if (latestGenRef.current !== targetGen) return
        setCopied(true)
        window.clearTimeout(copiedResetTimerRef.current)
        copiedResetTimerRef.current = window.setTimeout(() => setCopied(false), 1200)
      })
      .catch(() => {
        if (latestGenRef.current !== targetGen) return
        console.warn('[Renderer] Hub copy failed')
        toast.error(t('hub.copyFailed'))
      })
  }

  const insertResult = (event: ReactMouseEvent) => {
    event.stopPropagation()
    if (!isTranslateResult || !state.gen || insertingRef.current) return
    const targetGen = state.gen
    insertingRef.current = true
    setInserting(true)
    void window.electronAPI
      .confirmHubTranslateInsert(targetGen)
      .catch(() => {
        if (latestGenRef.current === targetGen) {
          toast.error(t('hub.insertFailed'))
        }
      })
      .finally(() => {
        if (latestGenRef.current === targetGen) {
          insertingRef.current = false
          setInserting(false)
        }
      })
  }

  const statusText = (() => {
    switch (state.status) {
      case 'capturing':
        return t('hub.capturing')
      // 空选区：轻提醒文案（Rust 0.5s 后自动藏窗，不弹圆环）。
      case 'empty':
        return state.message || t('hub.emptySelection')
      case 'processing':
        return t('hub.processing')
      case 'done':
        if (isConfirmedDone) {
          return state.copiedOnly ? t('hub.copiedOnlyDone') : t('hub.doneInserted')
        }
        return t('hub.done')
      case 'error':
        return state.message || t('hub.error')
      default:
        return ''
    }
  })()

  return (
    // 背景点击 / 右键 = 收起；语言选择器弹出时背景点击先收选择器（回到圆环），
    // 不把整只 hub 误关掉。扇区 / 卡片各自 stopPropagation，不冒泡到此。
    <div
      className="fixed inset-0 select-none overflow-hidden"
      onClick={() => {
        if (pickingLanguage) {
          setPickingLanguage(false)
          return
        }
        close()
      }}
      onContextMenu={(event) => {
        event.preventDefault()
        close()
      }}
    >
      {/* 浮动信息（top / bottom 自适应；确认插入完成态居中展示）：capturing /
          processing / done / error 状态文字与 ready 选区预览。轻提醒（notice）形态下
          只画这枚胶囊——空选区绝不弹圆环浮窗。环心偏上时翻到窗口下半——窗口整只
          在屏内，文字换行而非截断，贴边也完整可读。 */}
      <div
        className={cn(
          'pointer-events-none absolute inset-x-0 flex justify-center px-4',
          isConfirmedDone ? 'top-1/2 -translate-y-1/2' : infoAtBottom ? 'bottom-4' : 'top-4',
        )}
      >
        {statusText && (
          <div
            className={cn(
              'max-w-full whitespace-normal break-words rounded-2xl px-3 py-1 text-center text-[11px] leading-snug ring-1',
              state.status === 'error'
                ? 'bg-destructive/85 text-destructive-foreground ring-destructive/30'
                : 'bg-popover/85 text-popover-foreground ring-border',
            )}
          >
            {statusText}
          </div>
        )}
        {/* ready：选区预览一行（截断），提示动作对象。 */}
        {state.status === 'ready' && state.preview && (
          <div className="max-w-full truncate rounded-full bg-popover/70 px-3 py-1 text-[10px] text-muted-foreground ring-1 ring-border/60">
            {state.preview}
          </div>
        )}
      </div>

      {/* 圆环：viewBox 恒等于窗口坐标系，SVG 整体偏移把环心钉回胶囊中心
          （窗口钳入工作区后不再居中）；中孔透明露出下层胶囊。
          SVG 固定 `HUB_VIEW_SIZE` 逻辑 px 而非拉满窗口——结果卡片形态窗口
          会被 Rust 放大到 `HUB_CARD_WINDOW_SIZE`，拉满会把圆环同比例放大、
          与 `ringCenter` 的 CSS px 偏移对不上。 */}
      {showRing && (
        <svg
          viewBox={`0 0 ${HUB_VIEW_SIZE} ${HUB_VIEW_SIZE}`}
          width={HUB_VIEW_SIZE}
          height={HUB_VIEW_SIZE}
          className={cn('absolute transition-opacity duration-200', ringDimmed && 'opacity-40')}
          style={{
            left: state.ringCenter.x - HUB_RING_CENTER,
            top: state.ringCenter.y - HUB_RING_CENTER,
          }}
        >
          <defs>
            {sectors.map((sector) => (
              // 文字沿弧的基线路径（不渲染）。
              <path
                key={sector.action}
                id={`hub-label-${sector.action}`}
                d={sector.labelPath}
                fill="none"
              />
            ))}
          </defs>
          {sectors.map((sector, index) => (
            <g
              key={sector.action}
              className="hub-sector-in"
              style={{
                animationDelay: `${index * 45}ms`,
                pointerEvents: interactive ? 'auto' : 'none',
              }}
            >
              {/* hover 动效层（index.css .hub-sector）：放大弹出 + 主色提亮 + 辉光。 */}
              <g className="hub-sector">
                <path
                  className="hub-sector-fill"
                  d={sector.fillPath}
                  style={{ cursor: interactive ? 'pointer' : 'default' }}
                  onClick={(event) => runAction(event, sector.action)}
                />
                {/* 扇区文字沿弧排布（上半环顺时针 / 下半环翻转，见 hub-geometry）。 */}
                <text
                  className="hub-sector-label"
                  pointerEvents="none"
                  fontSize={12}
                  fontWeight={500}
                >
                  <textPath
                    href={`#hub-label-${sector.action}`}
                    startOffset="50%"
                    textAnchor="middle"
                  >
                    {t(ACTION_LABEL_KEY[sector.action])}
                  </textPath>
                </text>
              </g>
            </g>
          ))}
        </svg>
      )}

      {/* 翻译目标语言选择器：点「翻译」扇区后先选语言再执行；当前设置里的
          默认语言高亮。点卡片外 = 收起选择器（回到圆环），「取消」同义。 */}
      {pickingLanguage && state.status === 'ready' && (
        <div
          className="absolute inset-2 z-10 flex flex-col rounded-2xl bg-popover/95 p-3 text-popover-foreground shadow-xl ring-1 ring-border"
          onClick={(event) => event.stopPropagation()}
        >
          <div className="text-xs font-medium">{t('hub.pickLanguage')}</div>
          <div className="mt-2 grid flex-1 grid-cols-2 content-start gap-1.5">
            {TARGET_LANGUAGES.map((lang) => (
              <button
                key={lang.value}
                type="button"
                className={cn(
                  'rounded-lg px-2 py-1.5 text-left text-[11px] transition-colors hover:bg-accent hover:text-foreground',
                  lang.value === defaultLanguage
                    ? 'bg-primary/10 ring-1 ring-primary/50'
                    : 'ring-1 ring-border/60',
                )}
                onClick={(event) => runTranslate(event, lang.value)}
              >
                {lang.label}
              </button>
            ))}
          </div>
          <button
            type="button"
            className="mt-2 self-end rounded-full px-3 py-1 text-[11px] text-foreground/80 ring-1 ring-border transition-colors hover:bg-accent hover:text-foreground"
            onClick={(event) => {
              event.stopPropagation()
              setPickingLanguage(false)
            }}
          >
            {t('hub.cancel')}
          </button>
        </div>
      )}

      {/* 结果卡片（解释说明 / 翻译预览）：窗口已放大到 `HUB_CARD_WINDOW_SIZE`，
          卡片撑满内边距，正文 flex-1 滚动而非截断。翻译卡片提供「复制」与
          「插入」两枚按钮，确认后再粘贴；解释说明保留 Markdown +「复制 / 关闭」。 */}
      {state.status === 'result' && (
        <div
          className="absolute inset-4 z-10 flex flex-col rounded-2xl bg-popover/92 p-4 text-popover-foreground shadow-xl ring-1 ring-border"
          onClick={(event) => event.stopPropagation()}
        >
          <div className="text-xs font-medium">
            {isTranslateResult ? t('hub.translateTitle') : t('hub.explainTitle')}
          </div>
          <div
            className={cn(
              'mt-2 flex-1 select-text overflow-y-auto break-words text-[12px] leading-relaxed text-foreground/85',
              isTranslateResult && 'whitespace-pre-wrap',
            )}
          >
            {isTranslateResult ? (
              state.result
            ) : (
              <ReactMarkdown remarkPlugins={[remarkGfm]} components={markdownComponents}>
                {state.result}
              </ReactMarkdown>
            )}
          </div>
          <div className="mt-3 flex shrink-0 justify-end gap-2">
            <button
              type="button"
              disabled={inserting}
              className="rounded-full px-3 py-1 text-[11px] text-foreground/80 ring-1 ring-border transition-colors hover:bg-accent hover:text-foreground disabled:opacity-60"
              onClick={copyResult}
            >
              {copied ? t('hub.copied') : t('hub.copy')}
            </button>
            {isTranslateResult ? (
              <button
                type="button"
                disabled={inserting}
                className="rounded-full bg-primary px-3 py-1 text-[11px] text-primary-foreground transition-opacity hover:opacity-90 disabled:opacity-60"
                onClick={insertResult}
              >
                {inserting ? t('hub.inserting') : t('hub.insert')}
              </button>
            ) : (
              <button
                type="button"
                className="rounded-full bg-primary px-3 py-1 text-[11px] text-primary-foreground transition-opacity hover:opacity-90"
                onClick={close}
              >
                {t('hub.close')}
              </button>
            )}
          </div>
        </div>
      )}
    </div>
  )
}
