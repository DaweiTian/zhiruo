/**
 * 选区快捷动作 hub（`hub` 窗口）：右键常驻胶囊 / 鼠标侧键唤出的圆环动作面板。
 *
 * 形态（几何见 `lib/hub-geometry.ts`）：
 * - 自由悬浮：完整圆环均分扇区围绕胶囊（胶囊是 overlay 窗口，透过本窗中孔可见）；
 * - 贴靠屏幕边缘：只朝屏幕内展开半环（`dockEdge` 来自 Rust `hub-update`）。
 *
 * 交互流：
 * - 捕获选区期间窗口保持隐藏，不显示「正在读取选区…」悬窗；
 * - 有选区直接进 `ready` 展开圆环（翻译 / 润色改写 / 解释说明三扇区）+ 选区预览；
 * - 空选区不弹圆环，仅在锚点旁显示 0.3s「当前选区没有任何内容」轻提醒后自动收窗；
 * - 点击动作（翻译先选目标语言，润色与解释直接执行）后，**Hub 圆环立即自动关闭**，
 *   绝不再以半透明圆环挂在屏幕上干等模型返回；后台 LLM 交互由独立结果浮窗 `ResultPopup`
 *   承接（失焦不自动关闭、点外不自动关闭，由用户手动关闭）。
 */
import { useEffect, useMemo, useRef, useState, type MouseEvent as ReactMouseEvent } from 'react'
import { useTranslation } from 'react-i18next'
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
  gen: number
  readySeq: number
  dockEdge: HubDockEdge | null
  /** 环心相对窗口左上角的偏移（CSS px）；见 `HubUpdatePayload.ringCenter`。 */
  ringCenter: { x: number; y: number }
  preview: string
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
    status: payload.status ?? 'idle',
    gen: typeof payload.gen === 'number' && Number.isFinite(payload.gen) ? payload.gen : 0,
    readySeq:
      typeof payload.readySeq === 'number' && Number.isFinite(payload.readySeq)
        ? payload.readySeq
        : 0,
    dockEdge: toDockEdge(payload.dockEdge),
    ringCenter: toRingCenter(payload.ringCenter),
    preview: payload.preview ?? '',
    message: payload.message ?? '',
    notice: payload.notice === true,
  }
}

const ACTION_LABEL_KEY: Record<HubAction, string> = {
  translate: 'hub.translate',
  polish: 'hub.polish',
  explain: 'hub.explain',
}

export function Hub() {
  const { t } = useTranslation()
  const [state, setState] = useState<HubState>({
    status: 'idle',
    gen: 0,
    readySeq: 0,
    dockEdge: null,
    ringCenter: { x: HUB_RING_CENTER, y: HUB_RING_CENTER },
    preview: '',
    message: '',
    notice: false,
  })
  const latestGenRef = useRef(0)
  const latestReadySeqRef = useRef(0)
  const runningRef = useRef(false)
  /** 翻译目标语言选择器（本窗本地态）：点「翻译」扇区先选语言，再执行并立即关 Hub。 */
  const [pickingLanguage, setPickingLanguage] = useState(false)
  /** 设置里的当前目标语言：选择器里高亮，方便一眼找到默认项。 */
  const [defaultLanguage, setDefaultLanguage] = useState('')

  useEffect(() => {
    // 透明窗体：撤掉 body 主题底色，只剩扇区 / 浮动信息（同 HUD 的 overlay-html）。
    document.documentElement.classList.add('overlay-html')
    let disposed = false
    let readyRaf1 = 0
    let readyRaf2 = 0
    const notifyReady = (seq: number) => {
      if (!seq || disposed) return
      cancelAnimationFrame(readyRaf1)
      cancelAnimationFrame(readyRaf2)
      readyRaf1 = requestAnimationFrame(() => {
        readyRaf2 = requestAnimationFrame(() => {
          if (!disposed) {
            void window.electronAPI.hubReady?.(seq).catch(() => {})
          }
        })
      })
    }
    const applyPayload = (next: HubState) => {
      if (next.gen > 0 && next.gen < latestGenRef.current) return
      if (next.readySeq > 0 && next.readySeq < latestReadySeqRef.current) return
      const nextGen = next.gen
      const isNewGen = nextGen > 0 && nextGen !== latestGenRef.current
      if (nextGen > latestGenRef.current) latestGenRef.current = nextGen
      if (next.readySeq > latestReadySeqRef.current) latestReadySeqRef.current = next.readySeq
      setState(next)
      if (isNewGen) {
        runningRef.current = false
        setPickingLanguage(false)
      }
      if (next.status !== 'ready') {
        setPickingLanguage(false)
        runningRef.current = false
      } else if (isNewGen) {
        // 预拉取默认翻译语言，点开语言选择器瞬间即高亮默认项。
        const genAtRequest = nextGen
        void window.electronAPI
          .getConfig()
          .then((config) => {
            if (!disposed && latestGenRef.current === genAtRequest) {
              setDefaultLanguage(config.translation?.targetLanguage ?? '')
            }
          })
          .catch(() => {})
      }
      if (next.status === 'ready' || next.status === 'empty' || next.status === 'error') {
        notifyReady(next.readySeq)
      }
    }
    // WebView2 默认右键菜单是块黑底矩形面板——抑制掉；右键 = 收起（toggle 手势）。
    const preventContextMenu = (event: Event) => event.preventDefault()
    window.addEventListener('contextmenu', preventContextMenu)
    const unsub = window.electronAPI.onHubUpdate((payload) => {
      if (disposed) return
      applyPayload(readPayload(payload))
    })
    // 挂载兜底：冷启动重建窗口时若首包在监听器注册前发出，拉取一次当前状态补齐。
    void window.electronAPI
      .getHubState?.()
      .then((payload) => {
        if (!disposed && payload && payload.status && payload.status !== 'idle') {
          applyPayload(readPayload(payload))
        }
      })
      .catch(() => {})
    return () => {
      disposed = true
      cancelAnimationFrame(readyRaf1)
      cancelAnimationFrame(readyRaf2)
      unsub()
      window.removeEventListener('contextmenu', preventContextMenu)
      document.documentElement.classList.remove('overlay-html')
    }
  }, [])

  // 只有 ready 态扇区可点（语言选择器弹出时先选语言）；idle / capturing / empty / error 只读。
  const interactive = state.status === 'ready' && !pickingLanguage
  const showRing = state.status === 'ready' && !state.notice && !pickingLanguage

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

  // 轻提醒胶囊位置：紧贴锚点环心（鼠标指针）附近，远离窗口顶边/底边以免脱离视线。
  const noticeBelow = state.ringCenter.y < 48
  const noticeTop = noticeBelow
    ? Math.min(HUB_VIEW_SIZE - 28, state.ringCenter.y + 24)
    : Math.max(28, state.ringCenter.y - 22)

  const close = () => {
    void window.electronAPI.closeSelectionHub().catch(() => {})
  }

  const runAction = (event: ReactMouseEvent, action: HubAction) => {
    event.stopPropagation()
    if (!interactive || runningRef.current) return
    if (action === 'translate') {
      // 翻译先选目标语言（不再固定用设置里的默认语言）。
      setPickingLanguage(true)
      return
    }
    // 润色 / 解释：立即触发后台执行，Rust 同步关闭本 Hub 圆环并由独立结果浮窗承接结果。
    runningRef.current = true
    void window.electronAPI.runSelectionHubAction(action).catch(() => {
      runningRef.current = false
    })
  }

  const runTranslate = (event: ReactMouseEvent, targetLanguage: string) => {
    event.stopPropagation()
    if (runningRef.current) return
    runningRef.current = true
    setPickingLanguage(false)
    void window.electronAPI.runSelectionHubAction('translate', targetLanguage).catch(() => {
      runningRef.current = false
    })
  }

  const statusText = (() => {
    switch (state.status) {
      case 'capturing':
        // 按要求彻底隐藏「正在读取选区…」悬窗，不向用户展示加载提示。
        return ''
      // 空选区：轻提醒文案（Rust 0.3s 后自动藏窗，不弹圆环）。
      case 'empty':
        return state.message || t('hub.emptySelection')
      case 'error':
        return state.message || t('hub.error')
      default:
        return ''
    }
  })()

  const isNotice = state.notice && statusText.length > 0

  return (
    // 背景点击 / 右键 = 收起；语言选择器弹出时背景点击先收选择器（回到圆环），
    // 不把整只 hub 误关掉。扇区各自 stopPropagation，不冒泡到此。
    <div
      className="fixed inset-0 select-none overflow-hidden"
      onClick={() => {
        if (pickingLanguage) {
          setPickingLanguage(false)
          return
        }
        if (state.status === 'ready') {
          close()
        }
      }}
      onContextMenu={(event) => {
        event.preventDefault()
        if (state.status === 'ready') {
          close()
        }
      }}
    >
      {/* 轻提醒悬窗（空选区 / 捕获错误）：锚定在指针旁，点穿不拦截。 */}
      {isNotice && (
        <div
          className="pointer-events-none absolute -translate-x-1/2 -translate-y-1/2 px-3"
          style={{
            left: state.ringCenter.x,
            top: noticeTop,
          }}
        >
          <div
            className={cn(
              'max-w-[240px] whitespace-normal break-words rounded-xl px-3 py-1.5 text-center text-xs font-medium leading-snug shadow-md ring-1',
              state.status === 'error'
                ? 'bg-destructive/90 text-destructive-foreground ring-destructive/30'
                : 'bg-popover/95 text-popover-foreground ring-border/80',
            )}
          >
            {statusText}
          </div>
        </div>
      )}

      {/* ready 选区预览 / 动作内联错误提示（top / bottom 自适应）。 */}
      {state.status === 'ready' && (state.message || state.preview) && !pickingLanguage && (
        <div
          className={cn(
            'pointer-events-none absolute inset-x-0 flex justify-center px-4',
            infoAtBottom ? 'bottom-4' : 'top-4',
          )}
        >
          {state.message ? (
            <div className="max-w-full whitespace-normal break-words rounded-2xl bg-destructive/90 px-3 py-1 text-center text-[11px] font-medium leading-snug text-destructive-foreground shadow-md ring-1 ring-destructive/30">
              {state.message}
            </div>
          ) : (
            <div className="max-w-full truncate rounded-full bg-popover/70 px-3 py-1 text-[10px] text-muted-foreground ring-1 ring-border/60">
              {state.preview}
            </div>
          )}
        </div>
      )}

      {/* 圆环：viewBox 恒等于窗口坐标系，SVG 整体偏移把环心钉回胶囊中心；中孔透明露出下层胶囊。 */}
      {showRing && (
        <svg
          viewBox={`0 0 ${HUB_VIEW_SIZE} ${HUB_VIEW_SIZE}`}
          width={HUB_VIEW_SIZE}
          height={HUB_VIEW_SIZE}
          className="absolute"
          style={{
            left: state.ringCenter.x - HUB_RING_CENTER,
            top: state.ringCenter.y - HUB_RING_CENTER,
          }}
        >
          <defs>
            {sectors.map((sector) => (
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

      {/* 翻译目标语言选择器：点「翻译」扇区后先选语言再执行并立即关闭 Hub；当前默认语言高亮。 */}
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
                {t(`settings.translation.languages.${lang.value}`)}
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
    </div>
  )
}
