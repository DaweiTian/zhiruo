export type SettingsSectionId =
  | 'general'
  | 'appearance'
  | 'asr'
  | 'refine'
  | 'inject'
  | 'hotkey'
  | 'mouse'
  | 'picker'
  | 'linux'
  | 'troubleshooting'
  | 'history'
  | 'storage'

export type SettingsPlatform = 'win32' | 'darwin' | 'linux' | string

export interface SettingsSectionMeta {
  id: SettingsSectionId
  title: string
  description: string
  keywords: readonly string[]
  platform?: 'win32' | 'linux'
}

export interface SettingsSearchEntry {
  id: string
  sectionId: SettingsSectionId
  title: string
  description: string
  sectionTitle: string
  sectionDescription: string
  keywords: readonly string[]
  platform?: 'win32' | 'linux'
}

export interface SettingsSearchMatch {
  entry: SettingsSearchEntry
  score: number
}

export interface SettingsSectionMatchSummary {
  matchedSectionIds: Set<SettingsSectionId>
  matchesBySection: Map<SettingsSectionId, SettingsSearchEntry[]>
}

export interface HighlightSegment {
  text: string
  matched: boolean
}

export function isSectionVisibleOnPlatform(
  platformReq: 'win32' | 'linux' | undefined,
  currentPlatform: SettingsPlatform,
): boolean {
  if (!platformReq) return true
  return currentPlatform === platformReq
}

function tokenizeQuery(query: string): string[] {
  return query
    .trim()
    .toLowerCase()
    .split(/\s+/)
    .filter((token) => token.length > 0)
}

function isSingleAsciiLetter(token: string): boolean {
  return token.length === 1 && /^[a-z0-9]$/i.test(token)
}

function scoreField(
  text: string,
  tokens: readonly string[],
  exactBase: number,
  partialBase: number,
): number {
  const normalized = text.toLowerCase()
  let total = 0
  for (const token of tokens) {
    if (normalized === token) {
      total += exactBase + 30
    } else if (normalized.startsWith(token)) {
      total += exactBase + 15
    } else if (normalized.includes(token)) {
      total += partialBase
    }
  }
  return total
}

/**
 * 在可见设置索引中按多关键词检索并排序：所有空格分词均命中标题、说明、分区标题或关键词别名
 * 才视为匹配，按标题精确命中 > 标题包含 > 关键词别名 > 说明/分区匹配降序排列。
 */
export function searchSettingsEntries(
  entries: readonly SettingsSearchEntry[],
  query: string,
): SettingsSearchMatch[] {
  const tokens = tokenizeQuery(query)
  if (tokens.length === 0) return []

  const results: SettingsSearchMatch[] = []
  for (const entry of entries) {
    const titleLower = entry.title.toLowerCase()
    const descLower = entry.description.toLowerCase()
    const sectionTitleLower = entry.sectionTitle.toLowerCase()
    const sectionDescLower = entry.sectionDescription.toLowerCase()
    const keywordsLower = entry.keywords.map((kw) => kw.toLowerCase())
    const idLower = entry.id.toLowerCase()

    let allMatched = true
    let score = 0

    for (const token of tokens) {
      const allowDesc = !isSingleAsciiLetter(token)
      const inTitle = titleLower.includes(token)
      const inKeywords = keywordsLower.some((kw) => kw.includes(token))
      const inDesc = allowDesc && descLower.includes(token)
      const inSectionTitle = allowDesc && sectionTitleLower.includes(token)
      const inSectionDesc = allowDesc && sectionDescLower.includes(token)
      const inId = allowDesc && idLower.includes(token)

      if (!inTitle && !inKeywords && !inDesc && !inSectionTitle && !inSectionDesc && !inId) {
        allMatched = false
        break
      }

      score += scoreField(entry.title, [token], 120, 85)
      if (keywordsLower.some((kw) => kw === token)) {
        score += 70
      } else if (inKeywords) {
        score += 48
      }
      if (inDesc) score += 32
      if (inSectionTitle) score += 24
      if (inSectionDesc) score += 12
      if (inId) score += 10
    }

    if (allMatched) {
      results.push({ entry, score })
    }
  }

  results.sort((a, b) => {
    if (b.score !== a.score) return b.score - a.score
    return a.entry.title.localeCompare(b.entry.title)
  })
  return results
}

/** 汇总搜索命中涉及的分区 ID 及各分区下的命中子项。 */
export function summarizeMatchedSections(
  matches: readonly SettingsSearchMatch[],
): SettingsSectionMatchSummary {
  const matchedSectionIds = new Set<SettingsSectionId>()
  const matchesBySection = new Map<SettingsSectionId, SettingsSearchEntry[]>()
  for (const { entry } of matches) {
    matchedSectionIds.add(entry.sectionId)
    const list = matchesBySection.get(entry.sectionId)
    if (list) list.push(entry)
    else matchesBySection.set(entry.sectionId, [entry])
  }
  return { matchedSectionIds, matchesBySection }
}

/**
 * 把文本按搜索词（可多词）切分为高亮/非高亮片段，纯数据输出，供 React 安全渲染 `<mark>`。
 */
export function splitHighlightSegments(text: string, query: string): HighlightSegment[] {
  const tokens = tokenizeQuery(query)
  if (!text || tokens.length === 0) return [{ text, matched: false }]

  const lower = text.toLowerCase()
  const ranges: Array<[number, number]> = []
  for (const token of tokens) {
    let from = 0
    while (from < lower.length) {
      const idx = lower.indexOf(token, from)
      if (idx === -1) break
      ranges.push([idx, idx + token.length])
      from = idx + token.length
    }
  }
  if (ranges.length === 0) return [{ text, matched: false }]

  ranges.sort((a, b) => a[0] - b[0])
  const merged: Array<[number, number]> = []
  for (const [start, end] of ranges) {
    const last = merged[merged.length - 1]
    if (last && start <= last[1]) {
      last[1] = Math.max(last[1], end)
    } else {
      merged.push([start, end])
    }
  }

  const segments: HighlightSegment[] = []
  let cursor = 0
  for (const [start, end] of merged) {
    if (start > cursor) {
      segments.push({ text: text.slice(cursor, start), matched: false })
    }
    segments.push({ text: text.slice(start, end), matched: true })
    cursor = end
  }
  if (cursor < text.length) {
    segments.push({ text: text.slice(cursor), matched: false })
  }
  return segments
}

export interface SettingsSearchItemSpec {
  id: string
  sectionId: SettingsSectionId
  title: string
  description?: string
  keywords?: readonly string[]
  platform?: 'win32' | 'linux'
}

/** 合并分区元信息与子项定义，生成按当前平台过滤后的完整可搜索索引。 */
export function buildSettingsSearchIndex(
  sections: readonly SettingsSectionMeta[],
  items: readonly SettingsSearchItemSpec[],
  platform: SettingsPlatform,
): { visibleSections: SettingsSectionMeta[]; entries: SettingsSearchEntry[] } {
  const visibleSections = sections.filter((section) =>
    isSectionVisibleOnPlatform(section.platform, platform),
  )
  const sectionMap = new Map<SettingsSectionId, SettingsSectionMeta>()
  for (const section of visibleSections) {
    sectionMap.set(section.id, section)
  }

  const entries: SettingsSearchEntry[] = []
  // 先纳入每个可见分区本身（搜分区名也能直达）
  for (const section of visibleSections) {
    entries.push({
      id: `section:${section.id}`,
      sectionId: section.id,
      title: section.title,
      description: section.description,
      sectionTitle: section.title,
      sectionDescription: section.description,
      keywords: section.keywords,
      platform: section.platform,
    })
  }

  for (const item of items) {
    const parent = sectionMap.get(item.sectionId)
    if (!parent) continue
    if (!isSectionVisibleOnPlatform(item.platform, platform)) continue
    entries.push({
      id: item.id,
      sectionId: item.sectionId,
      title: item.title,
      description: item.description ?? '',
      sectionTitle: parent.title,
      sectionDescription: parent.description,
      keywords: item.keywords ?? [],
      platform: item.platform ?? parent.platform,
    })
  }

  return { visibleSections, entries }
}
