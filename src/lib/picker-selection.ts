/**
 * 快速插入面板选中态与条目稳定 key 纯逻辑（由 `components/Picker.tsx` 消费）。
 *
 * 解决面板打开后同代 `picker-update`（如剪贴板过期、删除/固定或冷启动兜底）
 * 导致选中项被清零跳回第一条、以及使用数组下标作 React key 导致后续行整批
 * 重挂载从而丢失鼠标悬停状态的问题。
 */

export interface PickerSelection {
  /** 最近一次选中（鼠标悬停或方向键）时的列表下标，用于条目被删/过期时的就近兜底。 */
  index: number
  /** 条目的稳定 key：上方条目过期/上移时仍能精确跟随原条目。 */
  key: string
}

/**
 * 条目尾部动作按钮（固定 / 删除 / 取消固定）是否应显示并接收点击：
 * - 仅「鼠标当前悬停本行」或「键盘导航选中本行」时显示；
 * - 面板刚弹出停留在首行、或鼠标移出后仅剩残留选中态时保持隐藏（且配合
 *   `pointer-events-none` 绝不拦截点击），避免常驻露出或误点。
 */
export function shouldShowPickerActions(
  isSelected: boolean,
  keyboardSelected: boolean,
  isHovered: boolean,
): boolean {
  return isHovered || (isSelected && keyboardSelected)
}

/**
 * 计算当前有效选中下标（0..items.length-1；空列表返回 0）：
 * - `selection === null`（新代际 / 切页签 / 搜索变更）→ 0；
 * - 列表中仍存在 `selection.key` → 跟随其最新下标（不因上方条目过期而错位）；
 * - `selection.key` 已被删除或过期 → 按上次下标就近夹取（不突然跳回第一条）。
 */
export function resolveSelectedIndex(
  items: readonly { key: string }[],
  selection: PickerSelection | null,
): number {
  if (items.length === 0 || selection === null) return 0
  const exact = items.findIndex((item) => item.key === selection.key)
  if (exact >= 0) return exact
  return Math.min(Math.max(selection.index, 0), items.length - 1)
}

/**
 * 为剪贴板列表生成稳定且唯一的 React key：
 * 以时间戳 + 内容寻址键（图片/双载荷 = 文件名，纯文本 = 正文）为基础，仅在
 * 极端同毫秒同内容重复时追加出现序号；绝不拼数组下标 `index`，避免新增/过期
 * 导致未变更行整批卸载重挂。
 */
export function buildClipboardItemKeys(
  entries: readonly { timestamp: number; image?: string; text: string }[],
): string[] {
  const counts = new Map<string, number>()
  return entries.map((entry) => {
    const entryKey = entry.image || entry.text
    const base = `clipboard:${entry.timestamp}:${entryKey}`
    const seen = counts.get(base) ?? 0
    counts.set(base, seen + 1)
    return seen === 0 ? base : `${base}:${seen}`
  })
}
