import { describe, expect, it } from 'vitest'
import {
  collapseOnWheel,
  isExpandedTall,
  isTextOverflowing,
  PICKER_ITEM_MAX_HEIGHT_CM,
  PICKER_ITEM_MAX_HEIGHT_PX,
  PICKER_TEXT_COLLAPSED_MAX_HEIGHT_PX,
  toggleExpandedKey,
} from './picker-collapse'

describe('picker collapse constants', () => {
  it('keeps collapsed text height budget strictly within 3.5cm item limit', () => {
    expect(PICKER_ITEM_MAX_HEIGHT_CM).toBe(3.5)
    expect(PICKER_ITEM_MAX_HEIGHT_PX).toBeCloseTo(132.2835, 3)
    // 12px 垂直内边距 + 96px 正文 + 24px 底栏余量 <= 3.5cm。
    expect(PICKER_TEXT_COLLAPSED_MAX_HEIGHT_PX + 12 + 24).toBeLessThanOrEqual(
      PICKER_ITEM_MAX_HEIGHT_PX,
    )
  })
})

describe('isTextOverflowing', () => {
  it('returns false for zero, negative, or non-finite heights', () => {
    expect(isTextOverflowing(0)).toBe(false)
    expect(isTextOverflowing(-10)).toBe(false)
    expect(isTextOverflowing(Number.NaN)).toBe(false)
    expect(isTextOverflowing(Number.POSITIVE_INFINITY)).toBe(false)
  })

  it('does not flag short or exact-fit entries (within 1px epsilon)', () => {
    expect(isTextOverflowing(18)).toBe(false)
    expect(isTextOverflowing(72)).toBe(false)
    expect(isTextOverflowing(PICKER_TEXT_COLLAPSED_MAX_HEIGHT_PX)).toBe(false)
    expect(isTextOverflowing(PICKER_TEXT_COLLAPSED_MAX_HEIGHT_PX + 0.5)).toBe(false)
    expect(isTextOverflowing(PICKER_TEXT_COLLAPSED_MAX_HEIGHT_PX + 1)).toBe(false)
  })

  it('flags entries that exceed the collapsed height limit', () => {
    expect(isTextOverflowing(PICKER_TEXT_COLLAPSED_MAX_HEIGHT_PX + 1.5)).toBe(true)
    expect(isTextOverflowing(180)).toBe(true)
    expect(isTextOverflowing(900)).toBe(true)
  })
})

describe('isExpandedTall', () => {
  it('returns false when expanded entry fits comfortably in view', () => {
    expect(isExpandedTall(0)).toBe(false)
    expect(isExpandedTall(96)).toBe(false)
    expect(isExpandedTall(220)).toBe(false)
  })

  it('returns true when expanded entry pushes bottom collapse button out of view', () => {
    expect(isExpandedTall(221)).toBe(true)
    expect(isExpandedTall(600)).toBe(true)
    expect(isExpandedTall(Number.NaN)).toBe(false)
  })
})

describe('toggleExpandedKey', () => {
  it('expands target when none is expanded', () => {
    expect(toggleExpandedKey(null, 'clipboard:0:100')).toBe('clipboard:0:100')
  })

  it('collapses when clicking the already expanded entry', () => {
    expect(toggleExpandedKey('clipboard:0:100', 'clipboard:0:100')).toBeNull()
  })

  it('switches to the newly clicked entry without keeping two open', () => {
    expect(toggleExpandedKey('clipboard:0:100', 'clipboard:2:200')).toBe('clipboard:2:200')
  })
})

describe('collapseOnWheel', () => {
  it('collapses any expanded entry on vertical or horizontal wheel movement', () => {
    expect(collapseOnWheel('clipboard:0:100', 0, 120)).toBeNull()
    expect(collapseOnWheel('clipboard:0:100', 0, -120)).toBeNull()
    expect(collapseOnWheel('clipboard:0:100', 40, 0)).toBeNull()
    expect(collapseOnWheel('clipboard:0:100', -1, 1)).toBeNull()
  })

  it('preserves expanded state on zero-delta wheel events', () => {
    expect(collapseOnWheel('clipboard:0:100', 0, 0)).toBe('clipboard:0:100')
    expect(collapseOnWheel(null, 0, 120)).toBeNull()
  })
})
