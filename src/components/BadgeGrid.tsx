import {
  BookOpen,
  Crown,
  Cpu,
  Flame,
  Gem,
  Hash,
  Headphones,
  Languages,
  Library,
  Lightbulb,
  Medal,
  Mic,
  Moon,
  Radio,
  Sparkles,
  Sunrise,
  TrendingUp,
  Trophy,
  Wand2,
  Zap,
} from 'lucide-react'
import type { ReactNode } from 'react'
import { ACTION_BADGE_IDS, ALL_BADGE_IDS, type AllBadgeId } from '@/lib/stats'
import { useStatFormatters } from '@/lib/useStatFormatters'

interface BadgeGridProps {
  /** `computeBadges` 产出的全集点亮态 */
  badges: Record<AllBadgeId, boolean>
}

const BADGE_ICONS: Record<AllBadgeId, ReactNode> = {
  'first-dictation': <Mic className="h-4 w-4" />,
  'chars-1k': <Hash className="h-4 w-4" />,
  'chars-10k': <BookOpen className="h-4 w-4" />,
  'chars-100k': <Library className="h-4 w-4" />,
  'chars-1m': <Gem className="h-4 w-4" />,
  'day-1k': <Zap className="h-4 w-4" />,
  'day-5k': <TrendingUp className="h-4 w-4" />,
  'streak-7': <Flame className="h-4 w-4" />,
  'streak-30': <Trophy className="h-4 w-4" />,
  'streak-100': <Medal className="h-4 w-4" />,
  'audio-1h': <Headphones className="h-4 w-4" />,
  'audio-10h': <Radio className="h-4 w-4" />,
  'early-bird': <Sunrise className="h-4 w-4" />,
  'night-owl': <Moon className="h-4 w-4" />,
  'first-translate': <Languages className="h-4 w-4" />,
  'first-polish': <Sparkles className="h-4 w-4" />,
  'first-explain': <Lightbulb className="h-4 w-4" />,
  'hub-all-rounder': <Wand2 className="h-4 w-4" />,
  'action-pro': <Crown className="h-4 w-4" />,
  'token-10k': <Cpu className="h-4 w-4" />,
}

const ACTION_BADGE_SET = new Set<AllBadgeId>(ACTION_BADGE_IDS)

function unlockedToneClass(id: AllBadgeId): string {
  if (id === 'first-translate') return 'bg-tool-translate/15 text-tool-translate'
  if (id === 'first-polish') return 'bg-tool-polish/16 text-tool-polish'
  if (id === 'first-explain') return 'bg-tool-explain/15 text-tool-explain'
  if (ACTION_BADGE_SET.has(id)) return 'bg-primary/18 text-primary'
  return 'bg-primary/15 text-primary'
}

export default function BadgeGrid({ badges }: BadgeGridProps) {
  const { t } = useStatFormatters()
  const unlockedCount = ALL_BADGE_IDS.filter((id) => badges[id]).length

  return (
    <section className="overflow-hidden rounded-2xl border bg-border/60">
      <div className="flex items-baseline justify-between gap-3 bg-card px-5 pb-3 pt-5">
        <h3 className="text-[11px] font-medium text-muted-foreground">
          {t('home.section.badges')}
        </h3>
        <div className="tnum text-[11px] text-muted-foreground">
          {t('home.badge.progress', {
            unlocked: unlockedCount,
            total: ALL_BADGE_IDS.length,
          })}
        </div>
      </div>
      <div className="mt-px grid grid-cols-2 gap-px sm:grid-cols-4">
        {ALL_BADGE_IDS.map((id) => {
          const unlocked = badges[id]
          const hint = t(`home.badge.${id}Hint`)
          return (
            <div
              key={id}
              title={hint}
              className={`flex items-center gap-2.5 bg-card px-3.5 py-3 transition-opacity ${
                unlocked ? '' : 'opacity-45'
              }`}
            >
              <span
                className={`flex h-8 w-8 shrink-0 items-center justify-center rounded-full ${
                  unlocked ? unlockedToneClass(id) : 'bg-muted text-muted-foreground'
                }`}
              >
                {BADGE_ICONS[id]}
              </span>
              <div className="min-w-0 flex-1">
                <div
                  className={`truncate text-[11.5px] font-medium leading-tight ${
                    unlocked ? 'text-foreground' : 'text-muted-foreground'
                  }`}
                >
                  {t(`home.badge.${id}`)}
                </div>
                <div className="mt-0.5 line-clamp-2 text-[10px] leading-snug text-muted-foreground/80">
                  {hint}
                </div>
              </div>
            </div>
          )
        })}
      </div>
    </section>
  )
}
