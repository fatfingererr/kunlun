/**
 * What the About dialog shows besides its texts: the copyright notice and the order of the
 * disclaimer's points.
 */
import type { MessageKey } from '@/i18n/translate'

/** The copyright notice of the App, as the repository's LICENSE states it; the same in both languages. */
export const COPYRIGHT =
  'Copyright (c) 2026 Ruei-Ci Wang (Ricky Wang) and kunlun contributors'

/**
 * The disclaimer's points, in order: simulation only, not investment advice, provided as is under
 * the MIT License, not for other people's money or a regulated business, no affiliation.
 */
export const DISCLAIMER_POINTS = [
  'about.disclaimer.simulation',
  'about.disclaimer.advice',
  'about.disclaimer.asIs',
  'about.disclaimer.regulated',
  'about.disclaimer.affiliation',
] as const satisfies readonly MessageKey[]
