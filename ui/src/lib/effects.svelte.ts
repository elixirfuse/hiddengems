// What components do when something changes, and not at every change of what they read. Here
// and not in the components, so that tests can run it.

import { untrack } from 'svelte'
import type { Sheet } from './store.svelte'

/**
 * When a source is opened, also when it is the same one at another passage. The store gives an
 * open sheet a new `item` each time the meeting changes, and that must not count: `opened`
 * moves the keyboard, and a half-typed name would be saved.
 */
export function onOpened(sheet: () => Sheet, opened: () => void) {
  $effect(() => {
    void sheet()
    opened()
  })
}

/**
 * When a server is chosen that already has an address. The address is not followed while it is
 * typed: the key goes to it, and `https://api.example.co` on the way to `.com` is someone else's.
 */
export function onServerChosen(
  place: () => string,
  address: () => string,
  { chosen, left }: { chosen: () => void; left: () => void },
) {
  $effect(() => {
    if (place() !== 'server') left()
    else {
      untrack(() => {
        if (address().trim()) chosen()
      })
    }
  })
}
