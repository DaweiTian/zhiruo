import { describe, expect, it } from 'vitest'
import {
  buildSettingsSearchIndex,
  searchSettingsEntries,
  splitHighlightSegments,
  summarizeMatchedSections,
  type SettingsSectionMeta,
} from './settings-search'

const MOCK_SECTIONS: SettingsSectionMeta[] = [
  {
    id: 'general',
    title: '应用偏好',
    description: '界面语言与启动方式',
    keywords: ['通用', 'general', 'language', '启动'],
  },
  {
    id: 'asr',
    title: '语音识别',
    description: '云端识别：音频会上传到所配置的服务商。',
    keywords: ['asr', '语音', '听写', '麦克风'],
  },
  {
    id: 'hotkey',
    title: '快捷键设置',
    description: '配置全局快捷键以控制录音和打开设置',
    keywords: ['hotkey', '快捷键', 'ptt', '热键'],
  },
  {
    id: 'picker',
    title: '快速插入面板',
    description: '鼠标侧键 X1/X2 单击弹出',
    keywords: ['侧键', 'x1', 'x2', 'picker', '剪贴板'],
    platform: 'win32',
  },
]

const MOCK_ITEMS = [
  {
    id: 'appLanguage',
    sectionId: 'general' as const,
    title: '界面语言',
    description: '选择中文、英文或跟随系统',
    keywords: ['语言', '中文', '英文', 'language'],
  },
  {
    id: 'hotwords',
    sectionId: 'asr' as const,
    title: '自定义热词表',
    description: '每行一个正词（人名/产品名/术语）',
    keywords: ['热词', '热词表', 'hotword'],
  },
  {
    id: 'streamTyping',
    sectionId: 'general' as const,
    title: '流式输入（打字机）',
    description: '识别出的文字边生成边打进目标应用',
    keywords: ['流式', '打字机', 'typewriter'],
  },
  {
    id: 'pickerSideButtons',
    sectionId: 'picker' as const,
    title: '侧键 X1 / X2 落点',
    description: '可设为常用词、最近剪贴板或快捷 Hub',
    keywords: ['侧键', 'x1', 'x2', 'hub'],
    platform: 'win32' as const,
  },
]

describe('settings-search', () => {
  it('filters sections and items by current platform', () => {
    const winIndex = buildSettingsSearchIndex(MOCK_SECTIONS, MOCK_ITEMS, 'win32')
    expect(winIndex.visibleSections.map((s) => s.id)).toContain('picker')
    expect(winIndex.entries.some((e) => e.id === 'pickerSideButtons')).toBe(true)

    const macIndex = buildSettingsSearchIndex(MOCK_SECTIONS, MOCK_ITEMS, 'darwin')
    expect(macIndex.visibleSections.map((s) => s.id)).not.toContain('picker')
    expect(macIndex.entries.some((e) => e.id === 'pickerSideButtons')).toBe(false)
  })

  it('ranks exact title matches higher without polluting sibling items via parent keywords', () => {
    const { entries } = buildSettingsSearchIndex(MOCK_SECTIONS, MOCK_ITEMS, 'win32')
    const matches = searchSettingsEntries(entries, '热词')
    expect(matches.map((m) => m.entry.id)).toEqual(['hotwords'])
    expect(matches[0].entry.sectionId).toBe('asr')
  })

  it('supports multi-keyword queries across title and section', () => {
    const { entries } = buildSettingsSearchIndex(MOCK_SECTIONS, MOCK_ITEMS, 'win32')
    const matches = searchSettingsEntries(entries, '流式 打字机')
    expect(matches.map((m) => m.entry.id)).toContain('streamTyping')

    const scoped = searchSettingsEntries(entries, '语音 热词')
    expect(scoped[0].entry.id).toBe('hotwords')

    const singleCjk = searchSettingsEntries(entries, '词')
    expect(singleCjk.map((m) => m.entry.id)).toContain('hotwords')

    const singleAsciiNoise = searchSettingsEntries(entries, 'z')
    expect(singleAsciiNoise).toEqual([])
  })

  it('summarizes matched sections cleanly', () => {
    const { entries } = buildSettingsSearchIndex(MOCK_SECTIONS, MOCK_ITEMS, 'win32')
    const matches = searchSettingsEntries(entries, '侧键')
    const summary = summarizeMatchedSections(matches)
    expect(summary.matchedSectionIds.has('picker')).toBe(true)
    expect(summary.matchesBySection.get('picker')?.some((e) => e.id === 'pickerSideButtons')).toBe(
      true,
    )
  })

  it('splits highlight segments case-insensitively without dropping text', () => {
    expect(splitHighlightSegments('界面语言设置', '')).toEqual([
      { text: '界面语言设置', matched: false },
    ])
    const parts = splitHighlightSegments('ASR 语音识别 API Key', '语音 api')
    expect(parts.map((p) => p.text).join('')).toBe('ASR 语音识别 API Key')
    expect(parts.filter((p) => p.matched).map((p) => p.text)).toEqual(['语音', 'API'])
  })
})
