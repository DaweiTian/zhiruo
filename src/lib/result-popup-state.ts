import type { ResultUpdatePayload } from '@/lib/tauri-api'

export type ResultPhase = NonNullable<ResultUpdatePayload['phase']>

export interface ResultState {
  phase: ResultPhase
  jobId: number
  action: string
  targetLanguage: string
  original: string
  content: string
  message: string
  note: string
  canInsert: boolean
  processingInBackground: boolean
}

export const INITIAL_RESULT_STATE: ResultState = {
  phase: 'hidden',
  jobId: 0,
  action: '',
  targetLanguage: '',
  original: '',
  content: '',
  message: '',
  note: '',
  canInsert: false,
  processingInBackground: false,
}

function toPhase(value: unknown): ResultPhase {
  return value === 'processing' || value === 'ready' || value === 'error' ? value : 'hidden'
}

function toNonEmptyString(value: unknown): string {
  return typeof value === 'string' ? value : ''
}

/** 命令/事件边界不可信：把原始载荷清洗成确定的前端状态对象。 */
export function readResultPayload(payload: ResultUpdatePayload | null | undefined): ResultState {
  if (!payload || typeof payload !== 'object') {
    return INITIAL_RESULT_STATE
  }
  return {
    phase: toPhase(payload.phase),
    jobId: typeof payload.jobId === 'number' && Number.isFinite(payload.jobId) ? payload.jobId : 0,
    action: toNonEmptyString(payload.action),
    targetLanguage: toNonEmptyString(payload.targetLanguage),
    original: toNonEmptyString(payload.original),
    content: toNonEmptyString(payload.content),
    message: toNonEmptyString(payload.message),
    note: toNonEmptyString(payload.note),
    canInsert: payload.canInsert === true,
    processingInBackground: payload.processingInBackground === true,
  }
}

/** 判断新到达的状态是否比当前状态更新（消除挂载 `getResultState` 与事件交错竞态）。 */
export function shouldAcceptResultState(prev: ResultState, next: ResultState): boolean {
  if (next.jobId > prev.jobId) return true
  if (next.jobId < prev.jobId) return false
  if (prev.phase === 'hidden' && next.phase !== 'hidden') return true
  return true
}
