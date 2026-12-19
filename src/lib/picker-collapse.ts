/**
 * 快速插入面板（Picker）长条目折叠/展开纯逻辑。
 *
 * 约束：
 * - 单个条目折叠态最高高度固定为 3.5cm（约 132.28 CSS px），正文预览区上限
 *   96px（6rem，在 18px 行高下展示前 5 行左右，最后一行柔和渐隐省略），确保
 *   整条目含底部时间/展开栏和内边距后仍不超过 3.5cm，翻页时不再被超长条目撑爆视口。
 * - 溢出判定只比较正文自然渲染高度与统一上限（带 1px 亚像素容差），避免折叠态
 *   与展开态切换时因底栏变化产生临界抖动。
 * - 同一时刻最多展开一条；展开后滚动鼠标滚轮（非零位移）自动折叠。
 */

/** 单个条目折叠态最高高度（cm，CSS 物理长度单位）。 */
export const PICKER_ITEM_MAX_HEIGHT_CM = 3.5

/** CSS 标准参考分辨率：1 inch = 96 CSS px = 2.54 cm。 */
export const PICKER_CM_TO_PX = 96 / 2.54

/** 3.5cm 对应的 CSS 像素高度（约 132.28px）。 */
export const PICKER_ITEM_MAX_HEIGHT_PX = PICKER_ITEM_MAX_HEIGHT_CM * PICKER_CM_TO_PX

/**
 * 折叠态下正文区域的高度上限（px，对应 `6rem` = 96px）。
 * 整条目高度预算：12px 内边距 (`py-1.5`) + 96px 正文 + 22px 底栏 = 130px ≤ 3.5cm (132.28px)。
 */
export const PICKER_TEXT_COLLAPSED_MAX_HEIGHT_PX = 96

/**
 * 展开态下正文高度超过该阈值时，底部「收起」按钮大概率已被挤出 380px 弹窗可视区，
 * 此时在条目右上角同步提供小巧的「收起」按钮，避免用户在视野内找不到收起入口。
 */
export const PICKER_EXPANDED_TALL_THRESHOLD_PX = 220

/** 亚像素舍入容差：刚好贴合上限时不误判为溢出。 */
export const PICKER_OVERFLOW_EPSILON_PX = 1

/** 判断正文自然渲染高度是否超出折叠上限。 */
export function isTextOverflowing(
  naturalHeightPx: number,
  maxHeightPx: number = PICKER_TEXT_COLLAPSED_MAX_HEIGHT_PX,
  epsilonPx: number = PICKER_OVERFLOW_EPSILON_PX,
): boolean {
  if (!Number.isFinite(naturalHeightPx) || naturalHeightPx <= 0) {
    return false
  }
  return naturalHeightPx > maxHeightPx + epsilonPx
}

/** 判断展开后的正文高度是否已经长到需要右上角辅助「收起」按钮。 */
export function isExpandedTall(
  naturalHeightPx: number,
  thresholdPx: number = PICKER_EXPANDED_TALL_THRESHOLD_PX,
): boolean {
  return isTextOverflowing(naturalHeightPx, thresholdPx, 0)
}

/** 切换条目展开态：再次点击已展开条目则折叠，点击其他条目则展开目标条目。 */
export function toggleExpandedKey(currentKey: string | null, targetKey: string): string | null {
  return currentKey === targetKey ? null : targetKey
}

/** 滚轮自动折叠：仅当发生有效滚轮位移（deltaX 或 deltaY 非零）时收起展开态。 */
export function collapseOnWheel(
  currentKey: string | null,
  deltaX: number,
  deltaY: number,
): string | null {
  if (Math.abs(deltaX) > 0 || Math.abs(deltaY) > 0) {
    return null
  }
  return currentKey
}

type ViewportListener = () => void

const viewportListeners = new Set<ViewportListener>()
let detachViewportListeners: (() => void) | null = null

function notifyViewportListeners() {
  for (const listener of viewportListeners) {
    listener()
  }
}

/**
 * 共享单一 `window resize` + `document visibilitychange` 监听源：
 * 面板有多条历史时避免给每条 ItemRow 重复挂全局监听器，同时兜底隐藏预建窗
 * `show()` 前后尺寸未变或未触发单条 ResizeObserver 的重测场景。
 */
export function subscribePickerViewport(listener: ViewportListener): () => void {
  viewportListeners.add(listener)
  if (!detachViewportListeners && typeof window !== 'undefined') {
    window.addEventListener('resize', notifyViewportListeners)
    if (typeof document !== 'undefined') {
      document.addEventListener('visibilitychange', notifyViewportListeners)
    }
    detachViewportListeners = () => {
      window.removeEventListener('resize', notifyViewportListeners)
      if (typeof document !== 'undefined') {
        document.removeEventListener('visibilitychange', notifyViewportListeners)
      }
    }
  }
  return () => {
    viewportListeners.delete(listener)
    if (viewportListeners.size === 0 && detachViewportListeners) {
      detachViewportListeners()
      detachViewportListeners = null
    }
  }
}
