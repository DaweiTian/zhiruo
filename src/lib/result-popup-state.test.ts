import { describe, expect, it } from 'vitest'
import {
  INITIAL_RESULT_STATE,
  readResultPayload,
  shouldAcceptResultState,
} from './result-popup-state'

describe('result-popup-state', () => {
  it('normalizes valid translate / polish / explain payloads', () => {
    const ready = readResultPayload({
      phase: 'ready',
      jobId: 4,
      processingJobId: 0,
      action: 'translate',
      targetLanguage: '中文',
      original: 'Hello world',
      content: '你好，世界',
      canInsert: true,
      processingInBackground: false,
    })
    expect(ready).toEqual({
      phase: 'ready',
      jobId: 4,
      processingJobId: 0,
      action: 'translate',
      targetLanguage: '中文',
      original: 'Hello world',
      content: '你好，世界',
      message: '',
      note: '',
      canInsert: true,
      processingInBackground: false,
    })

    const explain = readResultPayload({
      phase: 'ready',
      jobId: 5,
      action: 'explain',
      original: 'async/await',
      content: '### 说明\n异步语法糖',
      canInsert: false,
    })
    expect(explain.canInsert).toBe(false)
    expect(explain.targetLanguage).toBe('')
    expect(explain.content).toContain('异步语法糖')
  })

  it('safely handles null, undefined, and malformed boundary payloads', () => {
    expect(readResultPayload(null)).toEqual(INITIAL_RESULT_STATE)
    expect(readResultPayload(undefined)).toEqual(INITIAL_RESULT_STATE)
    const dirty = readResultPayload({
      phase: 'bogus' as unknown as 'ready',
      jobId: Number.NaN,
      action: 123 as unknown as string,
      targetLanguage: null,
      original: undefined,
      content: 42 as unknown as string,
      canInsert: 'yes' as unknown as boolean,
      processingInBackground: 1 as unknown as boolean,
    })
    expect(dirty).toEqual(INITIAL_RESULT_STATE)
  })

  it('accepts newer jobId and rejects stale out-of-order payloads', () => {
    const current = {
      ...INITIAL_RESULT_STATE,
      phase: 'ready' as const,
      jobId: 3,
      content: '新译文',
    }
    const stale = { ...INITIAL_RESULT_STATE, phase: 'ready' as const, jobId: 2, content: '旧译文' }
    const newer = { ...INITIAL_RESULT_STATE, phase: 'processing' as const, jobId: 4 }

    expect(shouldAcceptResultState(current, stale)).toBe(false)
    expect(shouldAcceptResultState(current, newer)).toBe(true)
  })

  it('accepts hidden -> ready transition for the same jobId and always accepts hidden close', () => {
    const prev = { ...INITIAL_RESULT_STATE, phase: 'hidden' as const, jobId: 0 }
    const next = { ...INITIAL_RESULT_STATE, phase: 'ready' as const, jobId: 0, content: 'ok' }
    expect(shouldAcceptResultState(prev, next)).toBe(true)

    const active = { ...INITIAL_RESULT_STATE, phase: 'ready' as const, jobId: 5, content: '译文' }
    const closed = { ...INITIAL_RESULT_STATE, phase: 'hidden' as const, jobId: 0 }
    expect(shouldAcceptResultState(active, closed)).toBe(true)
  })

  it('preserves processingJobId when a new background job runs over an existing result', () => {
    const bg = readResultPayload({
      phase: 'ready',
      jobId: 2,
      processingJobId: 3,
      action: 'explain',
      content: '已有解释',
      canInsert: false,
      processingInBackground: true,
    })
    expect(bg.jobId).toBe(2)
    expect(bg.processingJobId).toBe(3)
    expect(bg.processingInBackground).toBe(true)
  })
})
