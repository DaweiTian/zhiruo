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
