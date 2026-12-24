import type { ActionHistoryItem, ActionHistoryKind } from '@/shared/types'

export interface HistoryItem {
  id: string
  text: string
  timestamp: number
  duration?: number
  /** `selection` = 旧版选区动作替换前的原文快照（可回溯）；缺省 = 语音听写。 */
  source?: string
}

export interface DictationStats {
  totalSessions: number
  totalCharacters: number
  totalAudioMs: number
  recentCharacters: number
  recentAudioMs: number
  todaySessions: number
  todayDuration: number
  todayCharacters: number
  activeDays: number
  peakDayCharacters: number
  peakDayKey: string | null
  /** 当前连续天数（今天有听写则含今天；今天还没有则从昨天起算；都没有 = 0） */
  streakDays: number
  /** 历史最长连续天数（断签重起） */
  longestStreak: number
  /** 本地小时 0..23 -> 累计识别字符数（长度恒为 24，热力图输入） */
  hourly: number[]
  /** 累计语速（非空白字符/分钟 = characters ÷ audioMs）；无音频时长时 null */
  charsPerMinute: number | null
  /** 今日语速；今日无音频时长时 null */
  todayCharsPerMinute: number | null
  /** 平均单次会话字数；0 次会话时 null */
  avgCharsPerSession: number | null
  /** 平均单次会话音频毫秒；0 次会话时 null */
  avgAudioMsPerSession: number | null
  /**
   * 上一窗口（rangeDays 之前再往前 rangeDays 天）的字符数——周环比基准。
   * 「近 7 天 vs 上一窗 7 天」的对比项由此推导。
   */
  prevRecentCharacters: number
  /** 周环比百分比（(recent − prev) ÷ prev × 100，四舍五入）；prev 为 0 时 null */
  recentDeltaPercent: number | null
  /** 本地日键 `YYYY-MM-DD` -> 当日字符数（stored 权威 / 历史回退），活跃日历输入 */
  dailyCharacters: Record<string, number>
  /** 最活跃星期（ISO：周一 = 0 … 周日 = 6）；无数据 null */
  mostActiveWeekday: number | null
  /** 工作日（周一~周五）字符数占总字符比例 0..1；无数据 null */
  workdayShare: number | null
  /** AI 工具箱（翻译 / 润色 / 解释说明）使用次数与 Hub/总 Token 消耗统计 */
  actions: ActionSummary
}

export interface StoredDayStats {
  /** 当日成功识别会话数 */
  sessions: number
  /** 当日识别字符数（非空白，见 `countCharacters`） */
  characters: number
  /** 当日录音音频毫秒数（未知时长计 0） */
  audioMs: number
}

export interface StoredDictationStats {
  version: number
  backfilled: boolean
  totals: {
    sessions: number
    characters: number
    audioMs: number
  }
  /** 本地日键 `YYYY-MM-DD` -> 当日统计（次数 / 字符数 / 音频毫秒） */
  daily: Record<string, StoredDayStats>
  /** 本地小时键 `"0".."23"` -> 累计字符数（v3 迁移后恒有；serde BTreeMap<u8,_> 的键是字符串） */
  hourly: Record<string, number>
  /** AI 工具箱独立累计统计（v4 起；老文件可能缺省） */
  actions?: StoredActionStats
}

export interface StoredActionKindTotals {
  calls: number
  hubCalls: number
  characters: number
  totalTokens: number
  hubTokens: number
  promptTokens: number
  completionTokens: number
  hubPromptTokens: number
  hubCompletionTokens: number
  estimatedCalls: number
}

export interface StoredDailyActionStats {
  translateCalls: number
  polishCalls: number
  explainCalls: number
  translateTokens: number
  polishTokens: number
  explainTokens: number
  hubCalls: number
  hubTokens: number
  totalTokens: number
  characters: number
}

export interface StoredActionStats {
  translate?: Partial<StoredActionKindTotals>
  polish?: Partial<StoredActionKindTotals>
  explain?: Partial<StoredActionKindTotals>
  hourlyCalls?: Record<string, number>
  daily?: Record<string, Partial<StoredDailyActionStats>>
  backfilled?: boolean
}

export interface ActionKindSummary {
  calls: number
  hubCalls: number
  characters: number
  totalTokens: number
  hubTokens: number
  promptTokens: number
  completionTokens: number
  estimatedCalls: number
  todayCalls: number
  todayTokens: number
  recentCalls: number
  recentTokens: number
}

export interface DailyCombinedPoint {
  voiceCalls: number
  voiceCharacters: number
  translateCalls: number
  polishCalls: number
  explainCalls: number
  actionCalls: number
  translateTokens: number
  polishTokens: number
  explainTokens: number
  totalTokens: number
  hubCalls: number
  hubTokens: number
  actionCharacters: number
}

export interface ActionSummary {
  totalCalls: number
  hubTotalCalls: number
  totalTokens: number
  hubTotalTokens: number
  hasEstimatedTokens: boolean
  todayCalls: number
  todayHubCalls: number
  todayTokens: number
  todayHubTokens: number
  recentCalls: number
  recentHubCalls: number
  recentTokens: number
  recentHubTokens: number
  activeToolKinds: number
  byKind: Record<ActionHistoryKind, ActionKindSummary>
  /** 本地日键 -> 合并每日语音与工具次数/Token 数据，供趋势图与活跃日历使用 */
  daily: Record<string, DailyCombinedPoint>
  /** 本地小时 0..23 -> AI 工具调用次数（24 桶），供活跃时段热力图按工具维度切换 */
  hourlyCalls: number[]
}

export const ACTION_KINDS: readonly ActionHistoryKind[] = ['translate', 'polish', 'explain']

export function createEmptyActionKindSummary(): ActionKindSummary {
  return {
    calls: 0,
    hubCalls: 0,
    characters: 0,
    totalTokens: 0,
    hubTokens: 0,
    promptTokens: 0,
    completionTokens: 0,
    estimatedCalls: 0,
    todayCalls: 0,
    todayTokens: 0,
    recentCalls: 0,
    recentTokens: 0,
  }
}

export function createEmptyActionSummary(): ActionSummary {
  return {
    totalCalls: 0,
    hubTotalCalls: 0,
    totalTokens: 0,
    hubTotalTokens: 0,
    hasEstimatedTokens: false,
    todayCalls: 0,
    todayHubCalls: 0,
    todayTokens: 0,
    todayHubTokens: 0,
    recentCalls: 0,
    recentHubCalls: 0,
    recentTokens: 0,
    recentHubTokens: 0,
    activeToolKinds: 0,
    byKind: {
      translate: createEmptyActionKindSummary(),
      polish: createEmptyActionKindSummary(),
      explain: createEmptyActionKindSummary(),
    },
    daily: {},
    hourlyCalls: new Array<number>(24).fill(0),
  }
}

/**
 * Unicode **White_Space** 属性白名单，与 Rust `char::is_whitespace` 逐码点
 * 对齐。JS `/\s/u` 与它恰好差两个码点、分类相反：U+0085（NEL）Rust 算空白
 * 而 JS 不算、U+FEFF（BOM）JS 算空白而 Rust 不算——统计持久化在 Rust 侧，
 * 必须以 Rust 为基准（0.15 全库审计 HIGH）。回归锁定见 `stats.test.ts`。
 */
const RUST_WHITESPACE =
  /[\t\n\v\f\r \u0085\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]/u

/**
 * 非空白字符数，按 **Unicode 码点** 计数，与 Rust `src-tauri/src/stats.rs`
 * `count_characters`（`text.chars().filter(|c| !c.is_whitespace()).count()`）逐字对齐：
 * `Array.from` 把字符串拆成码点（emoji 等代理对计 1，而非 UTF-16 码元的 2），
 * 再剔除空白字符（`RUST_WHITESPACE`，非 JS `/\s/u`）。历史字数、图表趋势与
 * Rust 累计统计共用这一口径，任何改动必须同步两侧。回归锁定见 `stats.test.ts`
 * （镜像 Rust 单测 `count_characters_matches_frontend_whitespace_rule`）。
 */
export const countCharacters = (text: string): number =>
  Array.from(text).filter((c) => !RUST_WHITESPACE.test(c)).length

const sumValues = (values: number[]): number => values.reduce((total, value) => total + value, 0)

export const buildDateKey = (date: Date): string => {
  const year = date.getFullYear()
  const month = String(date.getMonth() + 1).padStart(2, '0')
  const day = String(date.getDate()).padStart(2, '0')
  return `${year}-${month}-${day}`
}

const safeNonNeg = (value: unknown): number =>
  typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : 0

/** 峰值日：按 dayKey 升序遍历、严格大于 → 平局取最早的一天（与 Rust `BTreeMap` 序一致）。 */
function derivePeak(daily: Map<string, number> | Record<string, number>): {
  peakDayCharacters: number
  peakDayKey: string | null
} {
  const entries = daily instanceof Map ? [...daily.entries()] : Object.entries(daily)
  let peakDayCharacters = 0
  let peakDayKey: string | null = null
  entries
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
    .forEach(([key, chars]) => {
      if (chars > peakDayCharacters) {
        peakDayCharacters = chars
        peakDayKey = key
      }
    })
  return { peakDayCharacters, peakDayKey }
}

const DATE_KEY_PATTERN = /^(\d{4})-(\d{2})-(\d{2})$/

/** `YYYY-MM-DD` -> 自 Unix 纪元起的「日序号」（UTC 零点整除，不受夏令时影响）；非法日期返回 NaN。 */
function dayKeyToIndex(key: string): number {
  const match = DATE_KEY_PATTERN.exec(key)
  if (!match) return Number.NaN
  const y = Number(match[1])
  const m = Number(match[2])
  const d = Number(match[3])
  if (m < 1 || m > 12 || d < 1 || d > 31) return Number.NaN
  const ms = Date.UTC(y, m - 1, d)
  const check = new Date(ms)
  if (check.getUTCFullYear() !== y || check.getUTCMonth() !== m - 1 || check.getUTCDate() !== d) {
    return Number.NaN
  }
  return ms / 86_400_000
}

/**
 * 连续天数（current / longest）。活跃日集合取 `daily` 日期键（缺失时由历史聚合），
 * 相邻日序号差 1 即连续。当前连续：今天有活动从今天往回数；今天还没有、昨天有
 * （GitHub 贡献条口径）从昨天往回数；都没有 = 0。非法日键（解析不出整数日序号）
 * 直接丢弃，不参与任何 run。
 */
function deriveStreaks(
  dailyKeys: Iterable<string>,
  now: Date,
): {
  streakDays: number
  longestStreak: number
} {
  const indices = [...new Set([...dailyKeys].map(dayKeyToIndex))]
    .filter(Number.isInteger)
    .sort((a, b) => a - b)
  if (indices.length === 0) return { streakDays: 0, longestStreak: 0 }
  let longestStreak = 1
  let run = 1
  for (let i = 1; i < indices.length; i += 1) {
    run = indices[i] - indices[i - 1] === 1 ? run + 1 : 1
    if (run > longestStreak) longestStreak = run
  }
  const active = new Set(indices)
  const todayIndex = dayKeyToIndex(buildDateKey(now))
  let anchor = active.has(todayIndex)
    ? todayIndex
    : active.has(todayIndex - 1)
      ? todayIndex - 1
      : -1
  let streakDays = 0
  while (anchor >= 0 && active.has(anchor)) {
    streakDays += 1
    anchor -= 1
  }
  return { streakDays, longestStreak }
}

/**
 * 本地小时 0..23 的 24 桶字符数。`stored` 存在时**权威**（空桶就是 0，不回退
 * 历史——否则删除历史会缩水热力图）；仅 `stored` 整体缺失时由历史实时聚合
 * （入参须已是听写项）。键严格 `0`.."23"` 十进制（拒绝 `1e1`/`0x2` 等 Number
 * 可解析的旁路），值要求有限非负。
 */
function deriveHourly(historyItems: HistoryItem[], stored?: StoredDictationStats | null): number[] {
  const hourly = new Array<number>(24).fill(0)
  if (stored) {
    for (const [key, value] of Object.entries(stored.hourly ?? {})) {
      if (!/^\d{1,2}$/.test(key)) continue
      const hour = Number(key)
      if (hour <= 23 && Number.isFinite(value) && value >= 0) {
        hourly[hour] += value
      }
    }
    return hourly
  }
  historyItems.forEach((item) => {
    if (!Number.isFinite(item.timestamp)) return
    const hour = new Date(item.timestamp).getHours()
    hourly[hour] += countCharacters(item.text)
  })
  return hourly
}

/**
 * 近 `rangeDays` 个**日历日**（含今天）的窗口求和，按本地 dayKey 逐日取
 * `stored.daily`。持久化日粒度只到「天」，无法还原历史聚合原来的滑动毫秒窗，
 * 但日历日窗更直观，且与 dayKey 口径一致。`endDaysAgo` 把窗口右端后移
 * （0 = 今天截止；`rangeDays` = 上一同宽窗口，环比基准）。
 */
function sumRecentCalendarDays(
  daily: Record<string, StoredDayStats>,
  rangeDays: number,
  now: Date,
  endDaysAgo = 0,
): { sessions: number; characters: number; audioMs: number } {
  let sessions = 0
  let characters = 0
  let audioMs = 0
  const safeRange = Number.isFinite(rangeDays) ? Math.max(0, Math.floor(rangeDays)) : 0
  for (let i = 0; i < safeRange; i += 1) {
    const entry =
      daily[
        buildDateKey(new Date(now.getFullYear(), now.getMonth(), now.getDate() - endDaysAgo - i))
      ]
    if (!entry) continue
    sessions += safeNonNeg(entry.sessions)
    characters += safeNonNeg(entry.characters)
    audioMs += safeNonNeg(entry.audioMs)
  }
  return { sessions, characters, audioMs }
}

/** 字符 ÷ 音频时长 → 字/分钟；时长为 0（无数据 / 旧记录缺 duration）时 null。 */
function charsPerMinute(characters: number, audioMs: number): number | null {
  if (audioMs <= 0) return null
  return Math.round((characters * 60_000) / audioMs)
}

/**
 * 星期分布（ISO：周一 = 0 … 周日 = 6）。返回最活跃星期与工作日字符占比；
 * 总字符为 0 时两者皆 null。占比 = 周一~周五字符 ÷ 总字符。
 */
function deriveWeekdayStats(dailyCharacters: Record<string, number>): {
  mostActiveWeekday: number | null
  workdayShare: number | null
} {
  const byWeekday = new Array<number>(7).fill(0)
  let total = 0
  for (const [key, chars] of Object.entries(dailyCharacters)) {
    if (!Number.isFinite(chars) || chars <= 0) continue
    const [y, m, d] = key.split('-').map(Number)
    if (!Number.isInteger(y) || !Number.isInteger(m) || !Number.isInteger(d)) continue
    const jsDay = new Date(Date.UTC(y, m - 1, d)).getUTCDay()
    const iso = (jsDay + 6) % 7
    byWeekday[iso] += chars
    total += chars
  }
  if (total <= 0) return { mostActiveWeekday: null, workdayShare: null }
  let mostActiveWeekday = 0
  byWeekday.forEach((chars, iso) => {
    if (chars > byWeekday[mostActiveWeekday]) mostActiveWeekday = iso
  })
  const workdayShare = byWeekday.slice(0, 5).reduce((a, b) => a + b, 0) / total
  return { mostActiveWeekday, workdayShare }
}

function ensureDailyCombined(
  map: Record<string, DailyCombinedPoint>,
  key: string,
): DailyCombinedPoint {
  let entry = map[key]
  if (!entry) {
    entry = {
      voiceCalls: 0,
      voiceCharacters: 0,
      translateCalls: 0,
      polishCalls: 0,
      explainCalls: 0,
      actionCalls: 0,
      translateTokens: 0,
      polishTokens: 0,
      explainTokens: 0,
      totalTokens: 0,
      hubCalls: 0,
      hubTokens: 0,
      actionCharacters: 0,
    }
    map[key] = entry
  }
  return entry
}

/** 计算 AI 工具箱（翻译 / 润色 / 解释说明）与 Hub Token 消耗统计。 */
function deriveActionSummary(
  voiceDaily: Record<string, StoredDayStats> | null,
  fallbackVoiceDaily: Map<string, { sessions: number; characters: number }>,
  stored: StoredDictationStats | null | undefined,
  actionHistoryItems: readonly ActionHistoryItem[],
  rangeDays: number,
  now: Date,
): ActionSummary {
  const todayKey = buildDateKey(now)
  const recentKeys: string[] = []
  for (let i = 0; i < rangeDays; i += 1) {
    recentKeys.push(buildDateKey(new Date(now.getFullYear(), now.getMonth(), now.getDate() - i)))
  }
  const recentKeySet = new Set(recentKeys)

  const daily: Record<string, DailyCombinedPoint> = {}
  if (voiceDaily) {
    for (const [key, day] of Object.entries(voiceDaily)) {
      const pt = ensureDailyCombined(daily, key)
      pt.voiceCalls = safeNonNeg(day.sessions)
      pt.voiceCharacters = safeNonNeg(day.characters)
    }
  } else {
    for (const [key, day] of fallbackVoiceDaily.entries()) {
      const pt = ensureDailyCombined(daily, key)
      pt.voiceCalls = safeNonNeg(day.sessions)
      pt.voiceCharacters = safeNonNeg(day.characters)
    }
  }

  const byKind: Record<ActionHistoryKind, ActionKindSummary> = {
    translate: createEmptyActionKindSummary(),
    polish: createEmptyActionKindSummary(),
    explain: createEmptyActionKindSummary(),
  }
  const hourlyCalls = new Array<number>(24).fill(0)

  if (stored?.actions) {
    const sa = stored.actions
    for (const kind of ACTION_KINDS) {
      const raw = sa[kind]
      byKind[kind].calls = safeNonNeg(raw?.calls)
      byKind[kind].hubCalls = safeNonNeg(raw?.hubCalls)
      byKind[kind].characters = safeNonNeg(raw?.characters)
      byKind[kind].totalTokens = safeNonNeg(raw?.totalTokens)
      byKind[kind].hubTokens = safeNonNeg(raw?.hubTokens)
      byKind[kind].promptTokens = safeNonNeg(raw?.promptTokens)
      byKind[kind].completionTokens = safeNonNeg(raw?.completionTokens)
      byKind[kind].estimatedCalls = safeNonNeg(raw?.estimatedCalls)
    }

    for (const [key, rawDay] of Object.entries(sa.daily ?? {})) {
      if (!rawDay) continue
      const pt = ensureDailyCombined(daily, key)
      const tc = safeNonNeg(rawDay.translateCalls)
      const pc = safeNonNeg(rawDay.polishCalls)
      const ec = safeNonNeg(rawDay.explainCalls)
      const tt = safeNonNeg(rawDay.translateTokens)
      const ptk = safeNonNeg(rawDay.polishTokens)
      const etk = safeNonNeg(rawDay.explainTokens)
      const hc = safeNonNeg(rawDay.hubCalls)
      const htk = safeNonNeg(rawDay.hubTokens)
      const ac = safeNonNeg(rawDay.characters)

      pt.translateCalls += tc
      pt.polishCalls += pc
      pt.explainCalls += ec
      pt.actionCalls += tc + pc + ec
      pt.translateTokens += tt
      pt.polishTokens += ptk
      pt.explainTokens += etk
      pt.totalTokens += Math.max(safeNonNeg(rawDay.totalTokens), tt + ptk + etk)
      pt.hubCalls += hc
      pt.hubTokens += htk
      pt.actionCharacters += ac

      if (key === todayKey) {
        byKind.translate.todayCalls += tc
        byKind.translate.todayTokens += tt
        byKind.polish.todayCalls += pc
        byKind.polish.todayTokens += ptk
        byKind.explain.todayCalls += ec
        byKind.explain.todayTokens += etk
      }
      if (recentKeySet.has(key)) {
        byKind.translate.recentCalls += tc
        byKind.translate.recentTokens += tt
        byKind.polish.recentCalls += pc
        byKind.polish.recentTokens += ptk
        byKind.explain.recentCalls += ec
        byKind.explain.recentTokens += etk
      }
    }

    for (const [key, value] of Object.entries(sa.hourlyCalls ?? {})) {
      if (!/^\d{1,2}$/.test(key)) continue
      const hour = Number(key)
      if (hour <= 23 && Number.isFinite(value) && value >= 0) {
        hourlyCalls[hour] += value
      }
    }
  } else if (actionHistoryItems.length > 0) {
    // stored 缺失（老版本回退 / get_stats 失败）时由动作历史实时聚合
    for (const item of actionHistoryItems) {
      if (!ACTION_KINDS.includes(item.kind) || !Number.isFinite(item.timestamp)) continue
      if (!item.original || !item.original.trim()) continue
      const summary = byKind[item.kind]
      const isHub = item.source === 'hub'
      const origChars = countCharacters(item.original)
      const usage = item.usage
      const totalTok = safeNonNeg(usage?.totalTokens)
      const promptTok = safeNonNeg(usage?.promptTokens)
      const completionTok = safeNonNeg(usage?.completionTokens)
      const isEst = Boolean(usage?.estimated && totalTok > 0)
      const itemDate = new Date(item.timestamp)
      const key = buildDateKey(itemDate)
      const hour = itemDate.getHours()

      summary.calls += 1
      summary.characters += origChars
      summary.totalTokens += totalTok
      summary.promptTokens += promptTok
      summary.completionTokens += completionTok
      if (isEst) summary.estimatedCalls += 1
      if (isHub) {
        summary.hubCalls += 1
        summary.hubTokens += totalTok
      }
      if (key === todayKey) {
        summary.todayCalls += 1
        summary.todayTokens += totalTok
      }
      if (recentKeySet.has(key)) {
        summary.recentCalls += 1
        summary.recentTokens += totalTok
      }
      if (hour >= 0 && hour <= 23) {
        hourlyCalls[hour] += 1
      }

      const pt = ensureDailyCombined(daily, key)
      pt.actionCalls += 1
      pt.totalTokens += totalTok
      pt.actionCharacters += origChars
      if (isHub) {
        pt.hubCalls += 1
        pt.hubTokens += totalTok
      }
      if (item.kind === 'translate') {
        pt.translateCalls += 1
        pt.translateTokens += totalTok
      } else if (item.kind === 'polish') {
        pt.polishCalls += 1
        pt.polishTokens += totalTok
      } else {
        pt.explainCalls += 1
        pt.explainTokens += totalTok
      }
    }
  }

  let totalCalls = 0
  let hubTotalCalls = 0
  let totalTokens = 0
  let hubTotalTokens = 0
  let hasEstimatedTokens = false
  let todayCalls = 0
  let todayHubCalls = 0
  let todayTokens = 0
  let todayHubTokens = 0
  let recentCalls = 0
  let recentHubCalls = 0
  let recentTokens = 0
  let recentHubTokens = 0
  let activeToolKinds = 0

  for (const kind of ACTION_KINDS) {
    const s = byKind[kind]
    totalCalls += s.calls
    hubTotalCalls += s.hubCalls
    totalTokens += s.totalTokens
    hubTotalTokens += s.hubTokens
    if (s.estimatedCalls > 0) hasEstimatedTokens = true
    todayCalls += s.todayCalls
    todayTokens += s.todayTokens
    recentCalls += s.recentCalls
    recentTokens += s.recentTokens
    if (s.calls > 0) activeToolKinds += 1
  }

  const todayPoint = daily[todayKey]
  if (todayPoint) {
    todayHubCalls = todayPoint.hubCalls
    todayHubTokens = todayPoint.hubTokens
  }
  for (const key of recentKeys) {
    const pt = daily[key]
    if (!pt) continue
    recentHubCalls += pt.hubCalls
    recentHubTokens += pt.hubTokens
  }

  return {
    totalCalls,
    hubTotalCalls,
    totalTokens,
    hubTotalTokens,
    hasEstimatedTokens,
    todayCalls,
    todayHubCalls,
    todayTokens,
    todayHubTokens,
    recentCalls,
    recentHubCalls,
    recentTokens,
    recentHubTokens,
    activeToolKinds,
    byKind,
    daily,
    hourlyCalls,
  }
}

/**
 * 从听写历史、动作历史与 Rust 持久化统计计算概览（今日 / 近 N 天 / 累计 / 活跃天数 / 峰值日 / AI 工具与 Token）。
 *
 * 合并语义：`stored` 存在时**所有字段**均取 `stored`（Rust 侧独立持久化、只增不减，
 * 历史删除 / 裁剪不影响）——累计类直接读 `totals` 与 `actions`；今日读 `daily[todayKey]`；
 * 近 N 天按日历日求和 `daily`。`stored` 缺失（老版本回退 / `get_stats` 失败）时
 * 整体降级为纯历史实时聚合，不抛错（此时窗口字段才会随历史删除而缩水）。
 */
export function computeStats(
  historyItems: HistoryItem[],
  stored?: StoredDictationStats | null,
  rangeDays = 7,
  actionHistoryItems: readonly ActionHistoryItem[] = [],
): DictationStats {
  // 统计口径 = 语音听写：选区动作原文（source: "selection"）只入史供回溯，
  // 从不走 Rust `record_add`，回退聚合必须同步排除（与 Rust 回填过滤一致）。
  const dictationItems = historyItems.filter(
    (item) => item.source === undefined || item.source === null,
  )
  const historyTotalCharacters = sumValues(dictationItems.map((item) => countCharacters(item.text)))
  const historyTotalAudioMs = sumValues(dictationItems.map((item) => item.duration ?? 0))

  const now = new Date()
  // 回退口径（仅 stored 缺失时使用）：滑动毫秒窗 + 当日时间戳过滤。
  const cutoff = new Date(now.getTime() - rangeDays * 24 * 60 * 60 * 1000)
  const recentItems = dictationItems.filter((item) => item.timestamp >= cutoff.getTime())
  const todayStart = new Date(
    now.getFullYear(),
    now.getMonth(),
    now.getDate(),
    0,
    0,
    0,
    0,
  ).getTime()
  const todayEnd = new Date(
    now.getFullYear(),
    now.getMonth(),
    now.getDate(),
    23,
    59,
    59,
    999,
  ).getTime()
  const todayItems = dictationItems.filter(
    (item) => item.timestamp >= todayStart && item.timestamp <= todayEnd,
  )

  const historyDailyMap = new Map<string, number>()
  const fallbackVoiceDaily = new Map<string, { sessions: number; characters: number }>()
  dictationItems.forEach((item) => {
    if (!Number.isFinite(item.timestamp)) return
    const key = buildDateKey(new Date(item.timestamp))
    const chars = countCharacters(item.text)
    historyDailyMap.set(key, (historyDailyMap.get(key) ?? 0) + chars)
    const day = fallbackVoiceDaily.get(key) ?? { sessions: 0, characters: 0 }
    day.sessions += 1
    day.characters += chars
    fallbackVoiceDaily.set(key, day)
  })

  const storedToday = stored?.daily[buildDateKey(now)]
  const storedRecent = stored ? sumRecentCalendarDays(stored.daily, rangeDays, now) : null
  const storedPrev = stored ? sumRecentCalendarDays(stored.daily, rangeDays, now, rangeDays) : null
  // 回退口径（仅 stored 缺失时）：上一同宽毫秒窗。
  const prevCutoff = now.getTime() - 2 * rangeDays * 24 * 60 * 60 * 1000
  const prevItems = dictationItems.filter(
    (item) =>
      Number.isFinite(item.timestamp) &&
      item.timestamp >= prevCutoff &&
      item.timestamp < cutoff.getTime(),
  )
  const dailyCharacters: Record<string, number> = stored
    ? Object.fromEntries(
        Object.entries(stored.daily).map(
          ([key, day]) => [key, safeNonNeg(day.characters)] as const,
        ),
      )
    : Object.fromEntries(historyDailyMap)
  const activeDayKeys = stored
    ? Object.entries(stored.daily)
        .filter(
          ([key, day]) =>
            Number.isInteger(dayKeyToIndex(key)) &&
            (safeNonNeg(day.sessions) > 0 || safeNonNeg(day.characters) > 0),
        )
        .map(([key]) => key)
    : [...fallbackVoiceDaily.entries()]
        .filter(
          ([key, day]) =>
            Number.isInteger(dayKeyToIndex(key)) && (day.sessions > 0 || day.characters > 0),
        )
        .map(([key]) => key)
  const { peakDayCharacters, peakDayKey } = derivePeak(dailyCharacters)
  const { streakDays, longestStreak } = deriveStreaks(activeDayKeys, now)
  const { mostActiveWeekday, workdayShare } = deriveWeekdayStats(dailyCharacters)

  const recentCharacters = storedRecent
    ? storedRecent.characters
    : sumValues(recentItems.map((item) => countCharacters(item.text)))
  const prevRecentCharacters = storedPrev
    ? storedPrev.characters
    : sumValues(prevItems.map((item) => countCharacters(item.text)))
  const todayCharacters = stored
    ? (storedToday?.characters ?? 0)
    : sumValues(todayItems.map((item) => countCharacters(item.text)))
  const todayAudioMs = stored
    ? (storedToday?.audioMs ?? 0)
    : sumValues(todayItems.map((item) => item.duration ?? 0))
  const totalCharacters = stored ? stored.totals.characters : historyTotalCharacters
  const totalAudioMs = stored ? stored.totals.audioMs : historyTotalAudioMs
  const totalSessions = stored ? stored.totals.sessions : dictationItems.length
  const actions = deriveActionSummary(
    stored ? stored.daily : null,
    fallbackVoiceDaily,
    stored,
    actionHistoryItems,
    rangeDays,
    now,
  )

  return {
    totalSessions,
    totalCharacters,
    totalAudioMs,
    recentCharacters,
    recentAudioMs: storedRecent
      ? storedRecent.audioMs
      : sumValues(recentItems.map((item) => item.duration ?? 0)),
    todaySessions: stored ? (storedToday?.sessions ?? 0) : todayItems.length,
    todayDuration: todayAudioMs,
    todayCharacters,
    activeDays: activeDayKeys.length,
    peakDayCharacters,
    peakDayKey,
    streakDays,
    longestStreak,
    hourly: deriveHourly(dictationItems, stored),
    charsPerMinute: charsPerMinute(totalCharacters, totalAudioMs),
    todayCharsPerMinute: charsPerMinute(todayCharacters, todayAudioMs),
    avgCharsPerSession: totalSessions > 0 ? totalCharacters / totalSessions : null,
    // 旧记录全无 duration 时 audioMs 合计为 0：按「无时长」约定返 null（显示 —），
    // 不是 0 秒/次。
    avgAudioMsPerSession:
      totalSessions > 0 && totalAudioMs > 0 ? totalAudioMs / totalSessions : null,
    prevRecentCharacters,
    recentDeltaPercent:
      prevRecentCharacters > 0
        ? Math.round(((recentCharacters - prevRecentCharacters) / prevRecentCharacters) * 100)
        : null,
    dailyCharacters,
    mostActiveWeekday,
    workdayShare,
    actions,
  }
}

/** 听写成就徽章清单（id 稳定，文案在 i18n `home.badge*`；可逐步扩，勿改已有 id）。 */
export const DICTATION_BADGE_IDS = [
  'first-dictation',
  'chars-1k',
  'chars-10k',
  'chars-100k',
  'chars-1m',
  'day-1k',
  'day-5k',
  'streak-7',
  'streak-30',
  'streak-100',
  'audio-1h',
  'audio-10h',
  'early-bird',
  'night-owl',
] as const
export type DictationBadgeId = (typeof DICTATION_BADGE_IDS)[number]

/** AI 工具箱（翻译 / 润色 / 解释说明 / Hub / Token）成就徽章清单。 */
export const ACTION_BADGE_IDS = [
  'first-translate',
  'first-polish',
  'first-explain',
  'hub-all-rounder',
  'action-pro',
  'token-10k',
] as const
export type ActionBadgeId = (typeof ACTION_BADGE_IDS)[number]

export const ALL_BADGE_IDS = [...DICTATION_BADGE_IDS, ...ACTION_BADGE_IDS] as const
export type AllBadgeId = DictationBadgeId | ActionBadgeId

/** 热力图口径的峰值小时（严格大于取首个最大；全 0 时 -1）。 */
function peakHourOf(hourly: number[]): number {
  let peak = -1
  let best = 0
  hourly.forEach((value, hour) => {
    if (value > best) {
      best = value
      peak = hour
    }
  })
  return peak
}

/**
 * 纯前端推导成就点亮态（[`ALL_BADGE_IDS`] 全集两态：14 枚听写成就 + 6 枚 AI 工具箱/Hub 成就）。
 * 由累计听写指标与 `actions` 工具/Token 指标推导，无独立存储。
 * 「早起鸟 / 夜猫子」按听写峰值小时落点判定（05–08 / 22–04），互斥。
 */
export function computeBadges(stats: DictationStats): Record<AllBadgeId, boolean> {
  const peakHour = peakHourOf(stats.hourly)
  const actions = stats.actions ?? createEmptyActionSummary()
  const translateCalls = actions.byKind.translate.calls
  const polishCalls = actions.byKind.polish.calls
  const explainCalls = actions.byKind.explain.calls
  return {
    'first-dictation': stats.totalSessions > 0,
    'chars-1k': stats.totalCharacters >= 1_000,
    'chars-10k': stats.totalCharacters >= 10_000,
    'chars-100k': stats.totalCharacters >= 100_000,
    'chars-1m': stats.totalCharacters >= 1_000_000,
    'day-1k': stats.peakDayCharacters >= 1_000,
    'day-5k': stats.peakDayCharacters >= 5_000,
    'streak-7': stats.longestStreak >= 7,
    'streak-30': stats.longestStreak >= 30,
    'streak-100': stats.longestStreak >= 100,
    'audio-1h': stats.totalAudioMs >= 3_600_000,
    'audio-10h': stats.totalAudioMs >= 36_000_000,
    'early-bird': peakHour >= 5 && peakHour <= 8,
    'night-owl': peakHour >= 22 || (peakHour >= 0 && peakHour <= 4),
    'first-translate': translateCalls >= 1,
    'first-polish': polishCalls >= 1,
    'first-explain': explainCalls >= 1,
    'hub-all-rounder': translateCalls >= 1 && polishCalls >= 1 && explainCalls >= 1,
    'action-pro': actions.totalCalls >= 30,
    'token-10k': actions.hubTotalTokens >= 10_000,
  }
}
