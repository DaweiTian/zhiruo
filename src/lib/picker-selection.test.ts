import { describe, expect, it } from 'vitest'
import {
  buildClipboardItemKeys,
  resolveSelectedIndex,
  shouldShowPickerActions,
} from './picker-selection'

describe('resolveSelectedIndex', () => {
  const items = [{ key: 'a' }, { key: 'b' }, { key: 'c' }, { key: 'd' }]

  it('returns 0 when list is empty or untouched', () => {
    expect(resolveSelectedIndex([], null)).toBe(0)
    expect(resolveSelectedIndex([], { index: 2, key: 'c' })).toBe(0)
    expect(resolveSelectedIndex(items, null)).toBe(0)
  })

  it('tracks exact item key when earlier items expire and shift up', () => {
    const selection = { index: 2, key: 'c' }
    const remaining = [{ key: 'b' }, { key: 'c' }, { key: 'd' }]
    expect(resolveSelectedIndex(remaining, selection)).toBe(1)
  })

  it('clamps to nearby slot when the selected item itself is deleted or expires', () => {
    const selection = { index: 3, key: 'd' }
    const remaining = [{ key: 'a' }, { key: 'b' }, { key: 'c' }]
    expect(resolveSelectedIndex(remaining, selection)).toBe(2)
    expect(resolveSelectedIndex([{ key: 'only' }], selection)).toBe(0)
  })

  it('clamps negative index safely when selected key disappears', () => {
    expect(resolveSelectedIndex(items, { index: -5, key: 'missing' })).toBe(0)
  })
})

describe('buildClipboardItemKeys', () => {
  it('keeps surviving item keys stable when an earlier item is removed', () => {
    const before = [
      { timestamp: 100, text: 'first' },
      { timestamp: 200, text: 'second' },
      { timestamp: 300, image: 'abc.png', text: '' },
    ]
    const after = [
      { timestamp: 200, text: 'second' },
      { timestamp: 300, image: 'abc.png', text: '' },
    ]
    const keysBefore = buildClipboardItemKeys(before)
    const keysAfter = buildClipboardItemKeys(after)
    expect(keysAfter[0]).toBe(keysBefore[1])
    expect(keysAfter[1]).toBe(keysBefore[2])
  })

  it('deduplicates identical timestamp and content without using array index', () => {
    const keys = buildClipboardItemKeys([
      { timestamp: 100, text: 'dup' },
      { timestamp: 100, text: 'dup' },
      { timestamp: 100, text: 'dup' },
    ])
    expect(new Set(keys).size).toBe(3)
    expect(keys[0]).toBe('clipboard:100:dup')
    expect(keys[1]).toBe('clipboard:100:dup:1')
    expect(keys[2]).toBe('clipboard:100:dup:2')
  })

  it('uses image filename as key when present so text and image with same placeholder do not collide', () => {
    const keys = buildClipboardItemKeys([
      { timestamp: 100, text: '图片' },
      { timestamp: 100, image: 'hash.png', text: '图片' },
    ])
    expect(new Set(keys).size).toBe(2)
  })
})

describe('shouldShowPickerActions', () => {
  it('shows actions only while hovering the row or when keyboard-selected', () => {
    expect(shouldShowPickerActions(false, false, false)).toBe(false)
    expect(shouldShowPickerActions(true, false, false)).toBe(false)
    expect(shouldShowPickerActions(true, false, true)).toBe(true)
    expect(shouldShowPickerActions(false, false, true)).toBe(true)
    expect(shouldShowPickerActions(true, true, false)).toBe(true)
    expect(shouldShowPickerActions(false, true, false)).toBe(false)
  })
})
