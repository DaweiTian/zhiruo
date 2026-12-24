import { describe, expect, it } from 'vitest'
import { resolveDurationParts, resolveDurationPreciseParts } from './useStatFormatters'

describe('useStatFormatters pure duration helpers', () => {
  it('keeps sub-minute durations in seconds and promotes 59.5s+ to minutes (never 60s)', () => {
    expect(resolveDurationPreciseParts(0)).toEqual({ unit: 'seconds', seconds: 0 })
    expect(resolveDurationPreciseParts(42_400)).toEqual({ unit: 'seconds', seconds: 42 })
    expect(resolveDurationPreciseParts(59_400)).toEqual({ unit: 'seconds', seconds: 59 })
    expect(resolveDurationPreciseParts(59_600)).toEqual({ unit: 'minutes', minutes: 1 })
    expect(resolveDurationPreciseParts(125_000)).toEqual({ unit: 'minutes', minutes: 2 })
  })

  it('handles hours, hours+minutes, and non-finite or negative inputs safely', () => {
    expect(resolveDurationParts(3_600_000)).toEqual({ unit: 'hours', hours: 1 })
    expect(resolveDurationParts(5_460_000)).toEqual({ unit: 'hoursMinutes', hours: 1, minutes: 31 })
    expect(resolveDurationParts(-500)).toEqual({ unit: 'minutes', minutes: 0 })
    expect(resolveDurationParts(Number.NaN)).toEqual({ unit: 'minutes', minutes: 0 })
    expect(resolveDurationPreciseParts(Number.POSITIVE_INFINITY)).toEqual({
      unit: 'seconds',
      seconds: 0,
    })
  })
})
