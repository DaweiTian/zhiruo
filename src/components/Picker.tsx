/**
 * 快速插入面板（`picker` 窗口）：鼠标侧键 X1/X2 唤出，点选/键盘速选注入到
 * 当前光标。
 *
 * 形态（产品定稿，见《docs/功能方案设计.md》批次一；0.11 条目按钮；页签化改版）：
 * - 顶部页签切换「剪贴板 / 常用词」（默认剪贴板页签，常用词页签在右）——
 *   单页签独占列表区，常用词再多也不会把剪贴板顶出可视区；常用词按本地
 *   使用计数排序、剪贴板最新在前；
 * - 条目尾部动作按钮（hover / 选中时显现）：剪贴板条目「固定」（**移动**
 *   进常用词）+「删除」，常用词条目「删除」（= 取消固定，不回填剪贴板）；
 * - 长条目自动折叠：单个条目最高固定 3.5cm（正文区上限 6rem），超出后自动折叠
 *   仅展示前半部分并做底部渐隐省略，底部显示小巧「展开 / 收起」按钮；点击
 *   条目主体仍直接插入，展开后未插入也未收起时滚动滚轮自动折叠；
 * - ←/→ 切换页签，↑/↓ + Enter 键盘速选，Delete 删除选中项，Esc 收起
 *   （点外 / 再按侧键收起走 `mouse.rs` 钩子）；Ctrl+F / 搜索按钮开自建搜索
 *   （过滤当前页签；WebView 自带查找栏已由 `windowing::
 *   disable_webview_browser_shortcuts` 禁用，页面层按键守卫再兜一道）；
 * - 落点：X1 默认「常用词」页签、X2 默认「剪贴板」页签（`focus` 来自 Rust），
 *   决定初始页签（目标页签为空且另一页签有货时退过去）；`both` = 默认
 *   剪贴板页签；
 * - 点选条目 → `picker_insert`（Rust 先还焦点给先前应用再走 `inject_text`），
 *   图片条目走 `picker_insert_image`（写回剪贴板 + 粘贴），插入后面板收起；
 *   图片条目以缩略图呈现（`thumb` data URL），且不出「固定」按钮（图片变
 *   不了文本常用词）。
 *
 * 动效（`index.css` `picker-*` + WAAPI）：窗口隐藏时先推数据完成布局测量，
 * `pickerReady(gen)` 握手完成 `show()` 后卡片以 160ms 轻柔上浮淡入（收起由
 * `picker-closing(gen)` 触发 110ms 淡出）；页签切换才播方向滑入 + 条目错峰
 * （`data-anim` 门禁）；均受 `prefers-reduced-motion` 门禁。
 *
 * 数据流：Rust `picker-update` 事件推送 + 挂载时 `getPickerData` 拉取兜底。
 * 仅新 `gen` 重置选中态 / 搜索 / 展开态；同代刷新（过期 / 固定 / 删除 / 兜底）
 * 保留当前悬停选中项与滚动位置。使用计数存 localStorage
 * （`voicekey.picker.usage`，文本 → 次数），只影响排序，不过桥。
 */
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
  type WheelEvent as ReactWheelEvent,
} from 'react'
import { useTranslation } from 'react-i18next'
import type { TFunction } from 'i18next'
import { toast } from 'sonner'
import {
  ChevronDown,
  ChevronUp,
  Clipboard,
  Pin,
  PinOff,
  Search,
  Trash2,
  X,
  type LucideIcon,
} from 'lucide-react'
import { cn } from '@/lib/utils'
import {
  collapseOnWheel,
  isExpandedTall,
  isTextOverflowing,
  subscribePickerViewport,
  toggleExpandedKey,
} from '@/lib/picker-collapse'
import {
  buildClipboardItemKeys,
  resolveSelectedIndex,
  shouldShowPickerActions,
  type PickerSelection,
} from '@/lib/picker-selection'
import { MAX_SNIPPET_LENGTH } from '@/shared/llm-config'
import type { PickerClipboardEntry, PickerUpdatePayload } from '@/lib/tauri-api'

const USAGE_STORAGE_KEY = 'voicekey.picker.usage'

type PickerFocus = 'snippets' | 'clipboard' | 'both'
type PickerTab = 'clipboard' | 'snippets'

interface FlatItem {
  /** 稳定 key：类型前缀 + 文本（常用词与剪贴板同文本不冲突）。 */
  key: string
  kind: 'snippet' | 'clipboard'
  text: string
  /** 条目寻址键（= Rust `key()`）：文本 = 正文，图片 / 双载荷 = 文件名。删除 / 固定用。 */
  entryKey: string
  /** 有图条目（图片 / 双载荷）的文件名，「以图片插入」用。 */
  imageKey?: string
  /** 图片条目：缩略图 data URL（缺文件时无，显示占位）。 */
  thumb?: string
  /** 图片条目标记（插入走 `pickerInsertImage`，隐藏「固定」）。 */
  isImage?: boolean
  /** 图文双载荷（Excel / WPS 复制单元格）：缩略图插图片、正文插文本。 */
  isBoth?: boolean
  /** 剪贴板条目的相对时间标签（常用词为 undefined）。 */
  timeLabel?: string
}

function readUsage(): Record<string, number> {
  try {
    const raw = window.localStorage.getItem(USAGE_STORAGE_KEY)
    if (!raw) return {}
    const parsed: unknown = JSON.parse(raw)
    // 数组也过 typeof === 'object'：必须排除，否则会放过非法形状。
    return parsed && typeof parsed === 'object' && !Array.isArray(parsed)
      ? (parsed as Record<string, number>)
      : {}
  } catch {
    return {}
  }
}

function bumpUsage(text: string) {
  const usage = readUsage()
  usage[text] = (usage[text] ?? 0) + 1
  try {
    window.localStorage.setItem(USAGE_STORAGE_KEY, JSON.stringify(usage))
  } catch {
    /* 存储满 / 隐私模式：排序退化为默认序，不影响功能 */
  }
}

/** 时间标签：刚刚 / N 分钟前 / N 小时前 / N 天前（超过 7 天显示日期）。 */
function timeLabel(t: TFunction, timestamp: number, now: number): string {
  const delta = Math.max(0, now - timestamp)
  const minutes = Math.floor(delta / 60_000)
  if (minutes < 1) return t('picker.time.now')
  if (minutes < 60) return t('picker.time.minutes', { n: minutes })
  const hours = Math.floor(minutes / 60)
  if (hours < 24) return t('picker.time.hours', { n: hours })
  const days = Math.floor(hours / 24)
  if (days <= 7) return t('picker.time.days', { n: days })
  return new Date(timestamp).toLocaleDateString()
}

function toFocus(raw: unknown): PickerFocus {
  return raw === 'snippets' || raw === 'clipboard' || raw === 'both' ? raw : 'both'
}

/** 落点 → 初始页签：目标页签为空且另一页签有货时退过去，免得开出来是空页。 */
function tabForFocus(focus: PickerFocus, snippetsLen: number, clipboardLen: number): PickerTab {
  const want: PickerTab = focus === 'snippets' ? 'snippets' : 'clipboard'
  if (want === 'snippets' && snippetsLen === 0 && clipboardLen > 0) return 'clipboard'
  if (want === 'clipboard' && clipboardLen === 0 && snippetsLen > 0) return 'snippets'
  return want
}

/**
 * WebView/浏览器级快捷键（打印、刷新、查看源码、开发者工具、缩放）。
 * Windows 侧 Rust 已禁用，这里兜其他平台并双保险——面板里绝不能弹出
 * 浏览器 UI。编辑键（Ctrl+X/C/V/A/Z）不在名单里，照常放行。
 */
function isBrowserShortcut(event: KeyboardEvent): boolean {
  const key = event.key
  if (key === 'F3' || key === 'F5' || key === 'F12') return true
  const mod = event.ctrlKey || event.metaKey
  if (!mod) return false
  const k = key.toLowerCase()
  if (event.shiftKey && ['i', 'j', 'c'].includes(k)) return true
  // 注意不拦 Ctrl+U（macOS 文本框 kill-line 习惯）；查看源码不是 WebView2 功能。
  return ['p', 'r', '+', '-', '='].includes(k)
}

export function Picker() {
  const { t } = useTranslation()
  const [snippets, setSnippets] = useState<string[]>([])
  const [clipboard, setClipboard] = useState<PickerClipboardEntry[]>([])
  const [activeTab, setActiveTab] = useState<PickerTab>('clipboard')
  /** 页签切换方向（`fwd` = 剪贴板 → 常用词），内容滑入方向跟着它。 */
  const [tabDir, setTabDir] = useState<'fwd' | 'back'>('fwd')
  // 用户手动选择（键盘/鼠标）；null = 用页签首条。仅在新代际打开、切页签或
  // 搜索变更时重置回 null，同代数据更新（过期 / 删除 / 兜底）保留当前选中项。
  const [selection, setSelection] = useState<PickerSelection | null>(null)
  // 区分「键盘导航选中」与「鼠标悬停选中」：固定/删除动作列仅在鼠标当前悬停
  // 本行或键盘导航选中本行时显示，避免打开或移出后常驻露出。
  const [keyboardSelected, setKeyboardSelected] = useState(false)
  const [hoveredKey, setHoveredKey] = useState<string | null>(null)
  // 仅键盘导航（↑/↓/Home/End）递增，用于把选中项滚进可视区而不被数据刷新误拉回顶部。
  const [scrollTick, setScrollTick] = useState(0)
  // 打开代际（Rust `open_gen`）：变化 = 面板重新弹出，触发卡片弹入（WAAPI）；
  // 同代内的更新（删除 / 固定触发的 picker-update）不重播。
  const [openGen, setOpenGen] = useState(0)
  // 页签切换动效门禁：仅用户手动切页签播滑入；打开（applyPayload 定落点）
  // 即便换了页签也走无动效瞬切——可见后再淡入就是闪帧。
  const [tabAnim, setTabAnim] = useState(false)
  // 相对时间标签的基准时刻：只在数据到达时取一次（事件回调里取当前时间，
  // 渲染期保持纯函数——react 纯度规则禁止渲染中调 Date.now）。
  const [now, setNow] = useState(0)
  // 自建搜索（WebView 查找栏禁用后的唯一搜索入口）：过滤当前页签条目。
  const [searchOpen, setSearchOpen] = useState(false)
  const [query, setQuery] = useState('')
  // 当前展开的长条目 key（同一时刻最多展开一条）；重开面板 / 切页签 / 滚轮自动复位。
  const [expandedKey, setExpandedKey] = useState<string | null>(null)
  const searchInputRef = useRef<HTMLInputElement>(null)
  const listRef = useRef<HTMLDivElement>(null)
  const cardRef = useRef<HTMLDivElement>(null)
  // 入场 / 离场 WAAPI 动画句柄与最新打开代际（用于瞬时打断时从当前不透明度平滑接续）。
  const enterAnimRef = useRef<Animation | null>(null)
  const exitAnimRef = useRef<Animation | null>(null)
  const latestGenRef = useRef(0)
  // 前端单次在途插入锁（新代际到来时复位）：防止 45ms 还焦/注入延迟内快速双击或连按 Enter 重复粘贴。
  const insertingRef = useRef(false)
  // 最近一次已处理的打开代际：在事件回调里对比出「面板重新打开」，顺手清掉
  // 上次的搜索与选中态（同代内的过期 / 删除 / 固定更新不重置；放事件回调而
  // 不是 effect——effect 里同步 setState 是级联渲染）。
  const lastGenRef = useRef<number | null>(null)

  const applyPayload = useCallback((payload: PickerUpdatePayload) => {
    // 丢弃落后于当前代际的迟到载荷（例如挂载期 fetchData(0) 晚于 picker-update(1) 返回），
    // 防止 openGen 被回退打断入场动画使面板停留在 opacity: 0。
    const gen = payload.gen
    if (typeof gen === 'number' && gen < latestGenRef.current) return

    const nextSnippets = Array.isArray(payload.snippets) ? payload.snippets : []
    const nextClipboard = Array.isArray(payload.clipboard) ? payload.clipboard : []
    setSnippets(nextSnippets)
    setClipboard(nextClipboard)
    setNow(Date.now())

    const isNewGen = typeof gen !== 'number' || lastGenRef.current !== gen
    if (!isNewGen) return

    insertingRef.current = false
    setSelection(null)
    setKeyboardSelected(false)
    setHoveredKey(null)
    setTabAnim(false)
    setSearchOpen(false)
    setQuery('')
    setExpandedKey(null)
    listRef.current?.scrollTo({ top: 0 })
    if (payload.focus) {
      const focus = toFocus(payload.focus)
      setActiveTab(tabForFocus(focus, nextSnippets.length, nextClipboard.length))
      setTabDir(focus === 'snippets' ? 'fwd' : 'back')
    }
    if (typeof gen === 'number') {
      if (gen > 0 && gen !== latestGenRef.current) {
        latestGenRef.current = gen
        exitAnimRef.current?.cancel()
        exitAnimRef.current = null
        enterAnimRef.current?.cancel()
        enterAnimRef.current = null
      }
      setOpenGen((prev) => (prev === gen ? prev : gen))
      lastGenRef.current = gen
    }
  }, [])

  useEffect(() => {
    // 透明窗体：撤掉 body 主题底色（同 HUD / Hub 的 overlay-html）。
    document.documentElement.classList.add('overlay-html')
    // WebView2 默认右键菜单是块黑底矩形面板——抑制掉。
    const preventContextMenu = (event: Event) => event.preventDefault()
    window.addEventListener('contextmenu', preventContextMenu)

    const unsub = window.electronAPI.onPickerUpdate(applyPayload)
    // 宿主收起面板时发 `picker-closing(gen)`：从当前瞬时不透明度柔和淡出至 0。
    const unsubClosing = window.electronAPI.onPickerClosing?.((closingGen: number) => {
      if (closingGen !== latestGenRef.current) return
      const card = cardRef.current
      if (!card) return
      const rawOpacity = Number.parseFloat(getComputedStyle(card).opacity)
      const fromOpacity = Number.isFinite(rawOpacity) ? rawOpacity : 1
      enterAnimRef.current?.cancel()
      enterAnimRef.current = null
      exitAnimRef.current?.cancel()
      const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches
      const keyframes: Keyframe[] = reducedMotion
        ? [{ opacity: fromOpacity }, { opacity: 0 }]
        : [
            { opacity: fromOpacity, transform: 'translateY(0)' },
            { opacity: 0, transform: 'translateY(2px)' },
          ]
      exitAnimRef.current = card.animate(keyframes, {
        duration: reducedMotion ? 90 : 110,
        easing: 'cubic-bezier(0.4, 0, 1, 1)',
        fill: 'forwards',
      })
    })
    // `picker-update` 可能先于本监听器到达（面板首开竞态）：拉一份兜底。
    // WebView2 渲染进程空闲回收后冷启动时 IPC 通道可能尚未就绪，失败重试
    // 几拍——否则面板永远空列表（「闪一下就起不来」的数据面根因）。
    let disposed = false
    let retryTimer = 0
    const fetchData = (attempt: number) => {
      void window.electronAPI
        .getPickerData()
        .then((payload) => {
          if (!disposed) applyPayload(payload)
        })
        .catch(() => {
          if (!disposed && attempt < 4) {
            retryTimer = window.setTimeout(() => fetchData(attempt + 1), 250)
          }
        })
    }
    fetchData(0)
    return () => {
      disposed = true
      window.clearTimeout(retryTimer)
      unsub()
      unsubClosing?.()
      enterAnimRef.current?.cancel()
      exitAnimRef.current?.cancel()
      window.removeEventListener('contextmenu', preventContextMenu)
      document.documentElement.classList.remove('overlay-html')
    }
  }, [applyPayload])

  // 常用词按本地使用次数降序（无使用记录保持配置序）；最近剪贴板保持时间序。
  const sortedSnippets = useMemo(() => {
    const usage = readUsage()
    return [...snippets].sort((a, b) => (usage[b] ?? 0) - (usage[a] ?? 0))
  }, [snippets])

  const snippetItems = useMemo<FlatItem[]>(
    () =>
      sortedSnippets.map((text) => ({
        key: `snippet:${text}`,
        kind: 'snippet' as const,
        text,
        entryKey: text,
      })),
    [sortedSnippets],
  )

  const clipboardItems = useMemo<FlatItem[]>(() => {
    const keys = buildClipboardItemKeys(clipboard)
    return clipboard.map((entry, index) => {
      const hasText = entry.text !== ''
      // `both`（图文双载荷）与旧宿主「kind 缺省但带 image」的宽容判定：
      // 有正文走双载荷语义（正文插文本），无正文一律按纯图片（删除 / 插入
      // 按文件名寻址，防 entryKey 落空串——0.19.2 审查 minor）。
      const isBoth =
        (entry.kind === 'both' || (entry.kind !== 'image' && Boolean(entry.image))) && hasText
      const isImage = !isBoth && (entry.kind === 'image' || Boolean(entry.image))
      return {
        // 稳定内容寻址 key（无数组下标）：同代过期 / 新增不触发整批行重挂载。
        key: keys[index],
        kind: 'clipboard' as const,
        // 图片条目正文为空串：显示标签替身（缩略图才是主体）。
        text: isImage ? t('picker.imageEntry') : entry.text,
        // 有图条目（纯图 / 双载荷）按文件名寻址（= Rust `key()`），纯文按正文。
        entryKey: isImage || isBoth ? (entry.image ?? '') : entry.text,
        imageKey: entry.image,
        thumb: entry.thumb,
        isImage,
        isBoth,
        timeLabel: timeLabel(t, entry.timestamp, now),
      }
    })
  }, [clipboard, now, t])

  const items = activeTab === 'clipboard' ? clipboardItems : snippetItems
  // 搜索过滤：大小写不敏感子串匹配（图片条目以「图片」标签参与匹配）。
  const queryKey = query.trim().toLowerCase()
  const visibleItems = useMemo(() => {
    if (!queryKey) return items
    return items.filter((item) => item.text.toLowerCase().includes(queryKey))
  }, [items, queryKey])
  // 用户手动选择后跟随条目稳定 key，条目被删/过期时按上次下标就近夹取。
  const selectedIndex = useMemo(
    () => resolveSelectedIndex(visibleItems, selection),
    [visibleItems, selection],
  )

  const selectAt = useCallback(
    (index: number, source: 'keyboard' | 'pointer' = 'pointer') => {
      const item = visibleItems[index]
      if (!item) return
      setSelection((prev) =>
        prev && prev.index === index && prev.key === item.key ? prev : { index, key: item.key },
      )
      setKeyboardSelected(source === 'keyboard')
    },
    [visibleItems],
  )

  const switchTab = useCallback(
    (tab: PickerTab) => {
      if (tab === activeTab) return
      setTabDir(tab === 'snippets' ? 'fwd' : 'back')
      setTabAnim(true)
      setActiveTab(tab)
      setSelection(null)
      setKeyboardSelected(false)
      setHoveredKey(null)
      setExpandedKey(null)
      listRef.current?.scrollTo({ top: 0 })
    },
    [activeTab],
  )

  // 长条目折叠/展开交互：同一时刻只展开一条；滚轮发生有效位移时自动折叠。
  const toggleExpand = useCallback((key: string) => {
    setExpandedKey((current) => toggleExpandedKey(current, key))
  }, [])

  const handleWheel = useCallback((event: ReactWheelEvent<HTMLDivElement>) => {
    if (event.deltaX === 0 && event.deltaY === 0) return
    setHoveredKey(null)
    setExpandedKey((current) => collapseOnWheel(current, event.deltaX, event.deltaY))
  }, [])

  const handleOverflowChange = useCallback((key: string, overflowing: boolean) => {
    if (!overflowing) {
      setExpandedKey((current) => (current === key ? null : current))
    }
  }, [])

  // 柔和入场：窗口在收到 `pickerReady(gen)` 前保持隐藏且卡片 opacity=0，
  // 故不会像旧版「先亮完整画面再缩回弹一下」那样闪烁；待数据重置与长条目
  // 测量落地、宿主完成 `show()` 后，以 160ms 极轻上浮 + 淡入平滑浮现。
  useEffect(() => {
    if (openGen === 0) return
    const targetGen = openGen
    const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches
    let cancelled = false

    const playEnter = () => {
      if (cancelled || latestGenRef.current !== targetGen || !cardRef.current) return
      enterAnimRef.current?.cancel()
      const keyframes: Keyframe[] = reducedMotion
        ? [{ opacity: 0 }, { opacity: 1 }]
        : [
            { opacity: 0, transform: 'translateY(4px)' },
            { opacity: 1, transform: 'translateY(0)' },
          ]
      enterAnimRef.current = cardRef.current.animate(keyframes, {
        duration: reducedMotion ? 120 : 160,
        easing: 'cubic-bezier(0.16, 1, 0.3, 1)',
        fill: 'forwards',
      })
    }

    const frameId = requestAnimationFrame(() => {
      const readyCall = window.electronAPI.pickerReady?.(targetGen) ?? Promise.resolve()
      void readyCall.catch(() => {}).finally(playEnter)
    })

    return () => {
      cancelled = true
      cancelAnimationFrame(frameId)
    }
  }, [openGen])

  const insert = useCallback(
    (item: FlatItem | undefined) => {
      if (!item || insertingRef.current) return
      insertingRef.current = true
      const targetGen = latestGenRef.current
      // Rust 侧注入成功才收起面板并计使用次数；失败保持打开可重试
      // （内容已留剪贴板）。使用计数只服务「常用词按最近使用排序」，
      // 剪贴板条目文本可能很长（单条上限 10KB），不做键。
      const call =
        item.kind === 'clipboard' && item.isImage
          ? window.electronAPI.pickerInsertImage(item.entryKey)
          : window.electronAPI.pickerInsert(item.text)
      void call
        .then(() => {
          if (item.kind === 'snippet') bumpUsage(item.text)
        })
        .catch(() => {
          toast.error(t('picker.insertFailed'))
        })
        .finally(() => {
          if (latestGenRef.current === targetGen) {
            insertingRef.current = false
          }
        })
    },
    [t],
  )

  // 双载荷条目的「以图片插入」（点缩略图）：写回剪贴板 + 粘贴键，失败面板
  // 保持打开可重试。
  const insertImage = useCallback(
    (item: FlatItem) => {
      if (!item.imageKey || insertingRef.current) return
      insertingRef.current = true
      const targetGen = latestGenRef.current
      void window.electronAPI
        .pickerInsertImage(item.imageKey)
        .catch(() => {
          toast.error(t('picker.insertFailed'))
        })
        .finally(() => {
          if (latestGenRef.current === targetGen) {
            insertingRef.current = false
          }
        })
    },
    [t],
  )

  const close = useCallback(() => {
    void window.electronAPI.closePickerPanel().catch(() => {})
  }, [])

  // 自建搜索开关：按钮 = 开/关（关时清词）；Ctrl+F = 开并聚焦（已开则全选
  // 旧词，方便连续查词）。
  const openSearch = useCallback(() => {
    setSearchOpen(true)
  }, [])
  const closeSearch = useCallback(() => {
    setSearchOpen(false)
    setQuery('')
    setSelection(null)
    setKeyboardSelected(false)
    setHoveredKey(null)
    setExpandedKey(null)
    listRef.current?.scrollTo({ top: 0 })
  }, [])
  const toggleSearch = useCallback(() => {
    if (searchOpen) closeSearch()
    else openSearch()
  }, [searchOpen, closeSearch, openSearch])

  // 搜索行打开后聚焦输入框（开关从关到开触发；已开时的 Ctrl+F 在按键处
  // 直接聚焦 + 全选，effect 不重跑）。
  useEffect(() => {
    if (!searchOpen) return
    searchInputRef.current?.focus()
    searchInputRef.current?.select()
  }, [searchOpen])

  // 面板宽度拖拽（右缘把手）：拖动中实时调宽（只调形不落盘），松手把最终
  // 宽度持久化到 `picker.panelWidth`（Rust 夹取 240–720，返回生效值）。
  // 指针捕获保证拖出窗口（如拖向副屏）仍能收到 move/up；捕获事件冒泡到
  // window 监听器，与「没捕获上但指针仍在窗口内」走同一处理器。
  const beginResize = useCallback((event: ReactPointerEvent<HTMLDivElement>) => {
    event.preventDefault()
    event.stopPropagation()
    const startX = event.clientX
    const startW = window.innerWidth
    event.currentTarget.setPointerCapture(event.pointerId)
    const widthAt = (ev: PointerEvent) => startW + (ev.clientX - startX)
    const onMove = (ev: PointerEvent) => {
      void window.electronAPI.setPickerWidth(widthAt(ev), false)
    }
    const onUp = (ev: PointerEvent) => {
      window.removeEventListener('pointermove', onMove)
      window.removeEventListener('pointerup', onUp)
      void window.electronAPI.setPickerWidth(widthAt(ev), true)
    }
    window.addEventListener('pointermove', onMove)
    window.addEventListener('pointerup', onUp)
  }, [])

  // 剪贴板条目「固定」：移动进常用词（Rust 侧移出剪贴板历史）。
  // 长度 / 容量在前端预检给本地化提示；Rust 再兜一层 invoke 边界校验。
  const pin = useCallback(
    (item: FlatItem | undefined) => {
      if (!item) return
      const trimmed = item.text.trim()
      // 与 Rust `chars().count()` 同口径（码点数），emoji 不被误拒。
      if ([...trimmed].length > MAX_SNIPPET_LENGTH) {
        toast.error(t('picker.pinTooLong'))
        return
      }
      if (!snippets.includes(trimmed) && snippets.length >= 100) {
        toast.error(t('picker.pinFull'))
        return
      }
      setExpandedKey((current) => (current === item.key ? null : current))
      void window.electronAPI
        .pinClipboardEntry(item.text, item.entryKey)
        .then(() => toast.success(t('picker.pinned')))
        .catch(() => toast.error(t('picker.actionFailed')))
    },
    [snippets, t],
  )

  // 条目删除：剪贴板条目删历史（按条目键寻址），常用词条目即取消固定
  // （不回填剪贴板）。
  const remove = useCallback(
    (item: FlatItem | undefined) => {
      if (!item) return
      setExpandedKey((current) => (current === item.key ? null : current))
      const call =
        item.kind === 'clipboard'
          ? window.electronAPI.deleteClipboardEntry(item.entryKey)
          : window.electronAPI.removeUserSnippet(item.text)
      void call.catch(() => toast.error(t('picker.actionFailed')))
    },
    [t],
  )

  // 键盘速选：Ctrl+F 开/聚焦自建搜索，←/→ 切换页签，↑/↓ 移动，Enter 注入，
  // Delete 删除选中项，Esc（搜索框内先清词再收搜索，否则收面板），Home/End
  // 跳首尾。浏览器级快捷键（Ctrl+P 打印、F5 刷新、F12 等）一律吞掉——
  // Windows 侧 Rust 已禁用，这里兜其他平台并双保险。搜索框内 ←/→、Delete、
  // Home/End 让位给文本编辑；↑/↓、Enter 仍驱动列表（命令面板手感）。
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      // 输入法组词中（IME composition，keyCode 229 兜老 WebView）绝不抢键：
      // 否则组词中的 Enter 会误注入条目、Esc 取消候选会顺带收面板/清搜索词。
      if (event.isComposing || event.keyCode === 229) return
      const mod = event.ctrlKey || event.metaKey
      if (mod && !event.altKey && event.key.toLowerCase() === 'f') {
        event.preventDefault()
        event.stopPropagation()
        if (searchOpen) {
          searchInputRef.current?.focus()
          searchInputRef.current?.select()
        } else {
          openSearch()
        }
        return
      }
      if (isBrowserShortcut(event)) {
        event.preventDefault()
        return
      }
      const inSearch = event.target instanceof HTMLInputElement
      if (event.key === 'Escape') {
        event.preventDefault()
        if (inSearch) {
          if (query) {
            setQuery('')
            setSelection(null)
            setExpandedKey(null)
            listRef.current?.scrollTo({ top: 0 })
          } else {
            closeSearch()
          }
          return
        }
        close()
        return
      }
      if (event.key === 'ArrowLeft' || event.key === 'ArrowRight') {
        if (inSearch) return
        event.preventDefault()
        switchTab(activeTab === 'clipboard' ? 'snippets' : 'clipboard')
        return
      }
      if (visibleItems.length === 0) return
      if (event.key === 'ArrowDown') {
        event.preventDefault()
        setHoveredKey(null)
        setExpandedKey(null)
        selectAt(Math.min(selectedIndex + 1, visibleItems.length - 1), 'keyboard')
        setScrollTick((n) => n + 1)
      } else if (event.key === 'ArrowUp') {
        event.preventDefault()
        setHoveredKey(null)
        setExpandedKey(null)
        selectAt(Math.max(selectedIndex - 1, 0), 'keyboard')
        setScrollTick((n) => n + 1)
      } else if (event.key === 'Home') {
        if (inSearch) return
        event.preventDefault()
        setHoveredKey(null)
        setExpandedKey(null)
        selectAt(0, 'keyboard')
        setScrollTick((n) => n + 1)
      } else if (event.key === 'End') {
        if (inSearch) return
        event.preventDefault()
        setHoveredKey(null)
        setExpandedKey(null)
        selectAt(visibleItems.length - 1, 'keyboard')
        setScrollTick((n) => n + 1)
      } else if (event.key === 'Enter') {
        event.preventDefault()
        const item = visibleItems[Math.min(selectedIndex, visibleItems.length - 1)]
        // Shift+Enter：双载荷条目「以图片插入」的键盘等价（缩略图点击）。
        if (event.shiftKey && item?.isBoth && item.imageKey) {
          insertImage(item)
        } else {
          insert(item)
        }
      } else if (event.key === 'Delete') {
        if (inSearch) return
        event.preventDefault()
        remove(visibleItems[Math.min(selectedIndex, visibleItems.length - 1)])
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [
    visibleItems,
    selectedIndex,
    selectAt,
    insert,
    insertImage,
    remove,
    close,
    switchTab,
    activeTab,
    searchOpen,
    query,
    openSearch,
    closeSearch,
  ])

  // 仅在键盘导航（↑/↓/Home/End）时把选中项滚进可视区；鼠标悬停与同代数据
  // 刷新不强行拉扯滚动位置，避免浏览期间被拉回第一条。
  useEffect(() => {
    if (scrollTick === 0) return
    const container = listRef.current
    if (!container) return
    const frameId = requestAnimationFrame(() => {
      const selected = container.querySelector<HTMLElement>('[data-selected="true"]')
      selected?.scrollIntoView({ block: 'nearest' })
    })
    return () => cancelAnimationFrame(frameId)
  }, [scrollTick])

  return (
    <div
      className="fixed inset-0 select-none overflow-hidden"
      onClick={close}
      onWheel={handleWheel}
      onContextMenu={(event) => {
        event.preventDefault()
        close()
      }}
    >
      {/* 右缘拖拽把手：调整面板宽度。独立于面板卡片之外的窗缘空白带，
          点击/右键不冒泡到收起。 */}
      <div
        className="absolute inset-y-0 right-0 flex w-2.5 cursor-ew-resize items-center justify-center"
        title={t('picker.resizeHint')}
        onPointerDown={beginResize}
        onClick={(event) => event.stopPropagation()}
        onContextMenu={(event) => {
          event.preventDefault()
          event.stopPropagation()
        }}
      >
        <span className="h-8 w-px rounded-full bg-border/70" />
      </div>
      {/* 卡片本体不随打开重挂——重挂会把入场动画重播到已可见的窗口上（闪帧）。
          初始 opacity=0，待新代际数据与长条目测量就位、宿主完成 show 后再柔和淡入。 */}
      <div
        ref={cardRef}
        style={{ opacity: 0 }}
        className="absolute inset-2 flex flex-col overflow-hidden rounded-xl bg-popover/95 text-popover-foreground shadow-xl ring-1 ring-border backdrop-blur-md"
        onClick={(event) => event.stopPropagation()}
      >
        {/* 页签栏：段控样式，滑块跟随切换；条目数进角标（不再占列表区标题行）。
            右侧搜索按钮开/关自建搜索行。 */}
        <div className="flex items-center gap-2 px-2.5 pb-1.5 pt-2.5">
          <div className="relative flex flex-1 rounded-lg bg-muted/60 p-1">
            <span
              aria-hidden
              className={cn(
                'picker-tab-pill absolute bottom-1 left-1 top-1 w-[calc(50%-0.25rem)]',
                'rounded-md bg-background shadow-sm ring-1 ring-border/50',
              )}
              style={{
                transform: activeTab === 'snippets' ? 'translateX(100%)' : 'translateX(0)',
              }}
            />
            <TabButton
              label={t('picker.tabClipboard')}
              count={clipboard.length}
              active={activeTab === 'clipboard'}
              onClick={() => switchTab('clipboard')}
            />
            <TabButton
              label={t('picker.tabSnippets')}
              count={snippets.length}
              active={activeTab === 'snippets'}
              onClick={() => switchTab('snippets')}
            />
          </div>
          <button
            type="button"
            tabIndex={-1}
            aria-label={t('picker.search')}
            title={t('picker.search')}
            aria-pressed={searchOpen}
            onClick={toggleSearch}
            className={cn(
              'grid h-7 w-7 shrink-0 place-items-center rounded-lg transition-colors duration-150',
              searchOpen
                ? 'bg-primary/15 text-primary'
                : 'text-muted-foreground hover:bg-accent/60 hover:text-foreground',
            )}
          >
            <Search className="h-3.5 w-3.5" />
          </button>
        </div>
        {/* 自建搜索行：过滤当前页签。绝不用 WebView 查找栏（Ctrl+F 已被
            宿主层与本页按键守卫拦下，转进这里）。 */}
        {searchOpen && (
          <div className="picker-search-in px-2.5 pb-1.5">
            <div className="flex items-center gap-1.5 rounded-lg bg-muted/50 px-2 py-1.5 ring-1 ring-border/50 transition-shadow focus-within:ring-primary/40">
              <Search className="h-3.5 w-3.5 shrink-0 text-muted-foreground/70" aria-hidden />
              <input
                ref={searchInputRef}
                value={query}
                onChange={(event) => {
                  setQuery(event.target.value)
                  setSelection(null)
                  setKeyboardSelected(false)
                  setHoveredKey(null)
                  setExpandedKey(null)
                  listRef.current?.scrollTo({ top: 0 })
                }}
                placeholder={t('picker.searchPlaceholder')}
                aria-label={t('picker.search')}
                className="min-w-0 flex-1 bg-transparent text-[11px] text-foreground placeholder:text-muted-foreground/60 focus:outline-none"
              />
              {query && (
                <button
                  type="button"
                  tabIndex={-1}
                  aria-label={t('picker.searchClear')}
                  title={t('picker.searchClear')}
                  className="rounded p-0.5 text-muted-foreground/70 transition-colors hover:bg-accent hover:text-foreground"
                  onClick={() => {
                    setQuery('')
                    setSelection(null)
                    setKeyboardSelected(false)
                    setHoveredKey(null)
                    setExpandedKey(null)
                    listRef.current?.scrollTo({ top: 0 })
                    searchInputRef.current?.focus()
                  }}
                >
                  <X className="h-3 w-3" />
                </button>
              )}
            </div>
          </div>
        )}
        {/* 内容区：key = 页签；滑入 + 条目错峰仅在手动切页签（data-anim）时播。
            `picker-scroll` 极细滚动条（8px 稳定 gutter + 2px pr == 左侧 10px pl-2.5）
            让剪贴板与常用词切换时内容区宽度 0 跳变，且条目左右边缘与顶部页签栏严格齐平。 */}
        <div
          key={activeTab}
          ref={listRef}
          data-dir={tabDir}
          data-anim={tabAnim ? 'on' : 'off'}
          className="picker-tab-in picker-scroll flex-1 overflow-y-auto py-1.5 pl-2.5 pr-0.5"
        >
          {visibleItems.length === 0 ? (
            <EmptyState
              icon={queryKey ? Search : activeTab === 'clipboard' ? Clipboard : Pin}
              text={
                queryKey
                  ? t('picker.searchNoResults', { q: query.trim() })
                  : activeTab === 'clipboard'
                    ? t('picker.emptyClipboard')
                    : t('picker.emptySnippets')
              }
            />
          ) : (
            <div className="space-y-0.5">
              {visibleItems.map((item, index) => (
                <ItemRow
                  key={item.key}
                  item={item}
                  index={index}
                  delayMs={Math.min(index * 28, 280)}
                  selected={index === selectedIndex}
                  keyboardSelected={keyboardSelected}
                  hovered={hoveredKey === item.key}
                  expanded={expandedKey === item.key}
                  showTime={activeTab === 'clipboard'}
                  onPin={activeTab === 'clipboard' ? pin : undefined}
                  onSelect={selectAt}
                  onHoverChange={setHoveredKey}
                  onToggleExpand={toggleExpand}
                  onOverflowChange={handleOverflowChange}
                  onInsert={insert}
                  onInsertImage={insertImage}
                  onDelete={remove}
                />
              ))}
            </div>
          )}
        </div>
        <div className="border-t border-border/60 px-3 py-1.5 text-[10px] leading-relaxed text-muted-foreground">
          {t('picker.hint')}
        </div>
      </div>
    </div>
  )
}

function TabButton({
  label,
  count,
  active,
  onClick,
}: {
  label: string
  count: number
  active: boolean
  onClick: () => void
}) {
  return (
    <button
      type="button"
      tabIndex={-1}
      onClick={onClick}
      className={cn(
        'relative z-10 flex flex-1 items-center justify-center gap-1 rounded-md px-2 py-1',
        'text-[11px] font-medium transition-colors duration-200',
        active ? 'text-foreground' : 'text-muted-foreground hover:text-foreground',
      )}
    >
      <span>{label}</span>
      {count > 0 && (
        <span
          className={cn(
            'rounded-full px-1.5 py-px text-[9px] font-normal leading-[1.4] tabular-nums',
            active ? 'bg-primary/15 text-primary' : 'bg-muted-foreground/15 text-muted-foreground',
          )}
        >
          {count}
        </span>
      )}
    </button>
  )
}

function EmptyState({ icon: Icon, text }: { icon: LucideIcon; text: string }) {
  return (
    <div className="flex flex-col items-center gap-2.5 px-4 pb-6 pt-10 text-center">
      <div className="flex h-11 w-11 items-center justify-center rounded-full bg-muted/70 text-muted-foreground/60">
        <Icon className="h-5 w-5" strokeWidth={1.5} />
      </div>
      <p className="max-w-[15rem] text-[11px] leading-relaxed text-muted-foreground">{text}</p>
    </div>
  )
}

function ItemRow({
  item,
  index,
  delayMs,
  selected,
  keyboardSelected,
  hovered,
  expanded,
  showTime,
  onPin,
  onSelect,
  onHoverChange,
  onToggleExpand,
  onOverflowChange,
  onInsert,
  onInsertImage,
  onDelete,
}: {
  item: FlatItem
  index: number
  delayMs: number
  selected: boolean
  keyboardSelected: boolean
  hovered: boolean
  expanded: boolean
  showTime: boolean
  onPin?: (item: FlatItem) => void
  onSelect: (index: number, source: 'keyboard' | 'pointer') => void
  onHoverChange: (key: string | null) => void
  onToggleExpand: (key: string) => void
  onOverflowChange: (key: string, overflowing: boolean) => void
  onInsert: (item: FlatItem) => void
  onInsertImage?: (item: FlatItem) => void
  onDelete: (item: FlatItem) => void
}) {
  const { t } = useTranslation()
  const canCollapse = !item.isImage
  const textRef = useRef<HTMLSpanElement>(null)
  const [overflowing, setOverflowing] = useState(false)
  const [expandedTall, setExpandedTall] = useState(false)
  const showActions = shouldShowPickerActions(selected, keyboardSelected, hovered)

  // 正文溢出检测：挂载 / 文本变更 / 面板宽度或字体变化时测量自然渲染高度。
  // 异步放进 rAF（不在 effect 同步体内 setState，也不在 ResizeObserver 同步回调里写布局），
  // 避免触发级联渲染告警或 ResizeObserver loop。
  useEffect(() => {
    if (!canCollapse) return
    const el = textRef.current
    if (!el) return

    let active = true
    let frameId: number | null = null
    const scheduleMeasure = () => {
      if (!active) return
      if (frameId !== null) cancelAnimationFrame(frameId)
      frameId = requestAnimationFrame(() => {
        frameId = null
        if (!active) return
        const height = el.scrollHeight
        const nextOverflowing = isTextOverflowing(height)
        setOverflowing((prev) => (prev === nextOverflowing ? prev : nextOverflowing))
        setExpandedTall(isExpandedTall(height))
        if (!nextOverflowing) {
          onOverflowChange(item.key, false)
        }
      })
    }

    scheduleMeasure()

    const unsubscribeViewport = subscribePickerViewport(scheduleMeasure)
    const observer =
      typeof ResizeObserver !== 'undefined' ? new ResizeObserver(scheduleMeasure) : null
    observer?.observe(el)

    // 冷启动字体尚未就绪时首次测量可能偏小，字体就绪后补测一次。
    if (typeof document !== 'undefined' && document.fonts?.ready) {
      void document.fonts.ready.then(scheduleMeasure)
    }

    return () => {
      active = false
      if (frameId !== null) cancelAnimationFrame(frameId)
      unsubscribeViewport()
      observer?.disconnect()
    }
  }, [canCollapse, item.key, item.text, onOverflowChange])

  const collapsed = canCollapse && overflowing && !expanded
  const showFooterExpand = canCollapse && overflowing
  const showTopCollapse = expanded && expandedTall
  const showStandaloneFooter = canCollapse && (showTime || showFooterExpand)

  return (
    <div
      data-selected={selected}
      data-collapsed={canCollapse ? collapsed : undefined}
      style={{ animationDelay: `${delayMs}ms` }}
      className={cn(
        'picker-item-in group flex w-full cursor-pointer flex-col overflow-hidden rounded-lg pr-1 text-xs',
        'transition-colors duration-150',
        canCollapse && !expanded && 'max-h-[3.5cm]',
        selected
          ? 'bg-primary/15 text-foreground ring-1 ring-primary/35'
          : 'text-foreground/80 hover:bg-accent/60 hover:text-foreground',
      )}
      onMouseEnter={() => {
        onHoverChange(item.key)
        onSelect(index, 'pointer')
      }}
      onMouseLeave={() => onHoverChange(null)}
      onClick={() => onInsert(item)}
    >
      <div className="flex w-full items-start gap-1">
        {/* 双载荷条目：缩略图是独立按钮（以图片插入），主体 = 插文本——嵌套
            button 非法，故缩略图放主体外（纯图片条目整行即插图片，缩略图仍在
            主体内）。 */}
        {item.isBoth && onInsertImage && (
          <button
            type="button"
            tabIndex={-1}
            aria-label={t('picker.insertImage')}
            title={t('picker.insertImage')}
            className="ml-1 mt-1.5 flex h-9 w-12 shrink-0 items-center justify-center overflow-hidden rounded bg-muted ring-1 ring-border/60"
            onClick={(event) => {
              event.stopPropagation()
              onInsertImage(item)
            }}
          >
            {item.thumb ? (
              <img
                src={item.thumb}
                alt=""
                className="h-full w-full object-cover"
                draggable={false}
              />
            ) : (
              <span className="text-[9px] leading-none text-muted-foreground">
                {t('picker.imageEntry')}
              </span>
            )}
          </button>
        )}
        {/* 主体区域：点击（含正文、缩略图与空白区）冒泡到整行 onInsert；动作按钮与展开按钮独立阻止冒泡。 */}
        <div
          data-item-insert
          className={cn(
            'flex min-w-0 flex-1 gap-2 rounded-md px-2 py-1.5 text-left',
            item.isImage ? 'items-center' : 'items-start',
          )}
        >
          {item.isImage && (
            <span className="flex h-9 w-12 shrink-0 items-center justify-center overflow-hidden rounded bg-muted ring-1 ring-border/60">
              {item.thumb ? (
                <img
                  src={item.thumb}
                  alt=""
                  className="h-full w-full object-cover"
                  draggable={false}
                />
              ) : (
                <span className="text-[9px] leading-none text-muted-foreground">
                  {t('picker.imageEntry')}
                </span>
              )}
            </span>
          )}
          <span className="flex min-w-0 flex-1 flex-col items-start gap-0.5">
            <span
              ref={textRef}
              className={cn(
                'block w-full min-w-0 whitespace-pre-wrap break-words [overflow-wrap:anywhere] leading-[1.5]',
                canCollapse && !expanded && 'picker-text-clamp',
                collapsed && 'picker-text-fade',
              )}
            >
              {item.text}
            </span>
            {/* 纯图片条目无底栏，时间保持在主体底部。 */}
            {!canCollapse && showTime && item.timeLabel && (
              <span className="text-[9px] leading-none text-muted-foreground">
                {item.timeLabel}
              </span>
            )}
          </span>
        </div>
        {/* 展开后正文过长时，底部「收起」按钮被挤出 380px 可视区，在右上角补一枚辅助收起入口。 */}
        {showTopCollapse && (
          <button
            type="button"
            tabIndex={-1}
            aria-expanded={true}
            aria-label={t('picker.collapse')}
            title={t('picker.collapse')}
            className="mt-1.5 inline-flex shrink-0 items-center gap-0.5 rounded px-1.5 py-0.5 text-[10px] leading-none text-muted-foreground transition-colors duration-150 hover:bg-accent/70 hover:text-foreground"
            onClick={(event) => {
              event.stopPropagation()
              onToggleExpand(item.key)
            }}
          >
            <span>{t('picker.collapse')}</span>
            <ChevronUp className="h-3 w-3" />
          </button>
        )}
        {/* 动作按钮纵向排列（0.12 用户拍板）：两枚小图标上下叠，少挤正文宽度。
            仅在鼠标悬停本行或键盘导航选中本行时淡入并可点击；其余状态隐藏且
            pointer-events-none 穿透点击，不拦截条目空白区点击插入。 */}
        <div
          data-item-actions
          className={cn(
            'mt-1.5 flex shrink-0 flex-col gap-0.5 transition-opacity duration-150',
            showActions ? 'pointer-events-auto opacity-100' : 'pointer-events-none opacity-0',
          )}
          onClick={(event) => event.stopPropagation()}
        >
          {onPin && !item.isImage && (
            <button
              type="button"
              tabIndex={-1}
              aria-label={t('picker.pin')}
              title={t('picker.pin')}
              className="rounded-md p-0.5 text-muted-foreground/70 transition-colors hover:bg-primary/15 hover:text-primary"
              onClick={(event) => {
                event.stopPropagation()
                onPin(item)
              }}
            >
              <Pin className="h-3.5 w-3.5" />
            </button>
          )}
          <button
            type="button"
            tabIndex={-1}
            aria-label={item.kind === 'clipboard' ? t('picker.delete') : t('picker.unpin')}
            title={item.kind === 'clipboard' ? t('picker.delete') : t('picker.unpin')}
            className="rounded-md p-0.5 text-muted-foreground/70 transition-colors hover:bg-destructive/15 hover:text-destructive"
            onClick={(event) => {
              event.stopPropagation()
              onDelete(item)
            }}
          >
            {item.kind === 'clipboard' ? (
              <Trash2 className="h-3.5 w-3.5" />
            ) : (
              <PinOff className="h-3.5 w-3.5" />
            )}
          </button>
        </div>
      </div>
      {/* 底栏：左侧相对时间（剪贴板），右侧小巧展开/收起按钮（仅内容超出 3.5cm 时出现）；
          空白区域随整行冒泡触发插入。 */}
      {showStandaloneFooter && (
        <div className="flex min-h-[1.375rem] shrink-0 items-center justify-between gap-2 px-2 pb-1 pt-0.5">
          {showTime && item.timeLabel ? (
            <span className="text-[9px] leading-none text-muted-foreground">{item.timeLabel}</span>
          ) : (
            <span />
          )}
          {showFooterExpand && (
            <button
              type="button"
              tabIndex={-1}
              aria-expanded={expanded}
              aria-label={expanded ? t('picker.collapse') : t('picker.expand')}
              title={expanded ? t('picker.collapse') : t('picker.expand')}
              className="inline-flex shrink-0 items-center gap-0.5 rounded px-1.5 py-0.5 text-[10px] leading-none text-muted-foreground transition-colors duration-150 hover:bg-accent/70 hover:text-foreground"
              onClick={(event) => {
                event.stopPropagation()
                onToggleExpand(item.key)
              }}
            >
              <span>{expanded ? t('picker.collapse') : t('picker.expand')}</span>
              {expanded ? <ChevronUp className="h-3 w-3" /> : <ChevronDown className="h-3 w-3" />}
            </button>
          )}
        </div>
      )}
    </div>
  )
}
