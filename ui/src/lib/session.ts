// What someone asked, kept while the page is loaded again. `sessionStorage` is in memory and
// gone with the window: questions are never written to the disk.

import type { Turn } from './store.svelte'

export type Kept = { turns: Turn[]; shown: number | null }

const KEY = 'asked'
/** The passages of more would not fit. */
const MOST = 20

export function kept(): Kept {
  try {
    const saved = JSON.parse(globalThis.sessionStorage?.getItem(KEY) ?? 'null') as Kept | null
    if (Array.isArray(saved?.turns)) return saved
  } catch {
    // From another version, or no storage at all.
  }
  return { turns: [], shown: null }
}

export function keep({ turns, shown }: Kept) {
  const from = Math.max(0, turns.length - MOST)
  const last = shown === null || shown < from ? null : shown - from
  try {
    globalThis.sessionStorage?.setItem(KEY, JSON.stringify({ turns: turns.slice(from), shown: last }))
  } catch {
    // Too large. Better none than a list that does not match what was asked.
    globalThis.sessionStorage?.removeItem(KEY)
  }
}
