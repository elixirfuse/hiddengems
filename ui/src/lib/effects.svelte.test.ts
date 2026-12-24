import { flushSync } from 'svelte'
import { expect, it, vi } from 'vitest'
import type { Backend, Item } from './backend'
import { onOpened, onServerChosen } from './effects.svelte'
import { Store } from './store.svelte'

/** Runs `effect` the way a component does, and `work` while it is there. */
async function mounted(effect: () => void, work: () => void | Promise<void>) {
  const unmount = $effect.root(effect)
  flushSync()
  try {
    await work()
  } finally {
    unmount()
  }
}

it('does not send the key to every address on the way to the right one', async () => {
  let place = $state('server')
  let address = $state('http://localhost:1234/v1')
  const [chosen, left] = [vi.fn(), vi.fn()]
  await mounted(
    () => onServerChosen(() => place, () => address, { chosen, left }),
    () => {
      expect(chosen).toHaveBeenCalledOnce()
      for (const typed of ['https://api.example.c', 'https://api.example.co', 'https://api.example.com']) {
        address = typed
        flushSync()
      }
      expect(chosen).toHaveBeenCalledOnce()
      place = 'here'
      flushSync()
      expect(left).toHaveBeenCalledOnce()
      place = 'server'
      flushSync()
      expect(chosen).toHaveBeenCalledTimes(2)
    },
  )
})

it('asks nobody while there is no address', async () => {
  const chosen = vi.fn()
  await mounted(
    () => onServerChosen(() => 'server', () => ' ', { chosen, left: () => {} }),
    () => expect(chosen).not.toHaveBeenCalled(),
  )
})

it('leaves the keyboard where it is while the open meeting changes', async () => {
  const meeting = (name: string): Item => ({
    id: 'm',
    eventId: 'm',
    name,
    place: '',
    at: 1,
    durationMs: 1,
    searchable: true,
  })
  const library = vi.fn(async () => [meeting('Call')])
  const backend: Partial<Backend> = {
    library,
    openItem: async () => ({ kind: 'meeting', lines: [], speakers: [] }),
    nameSpeaker: async () => {},
    renameMeeting: async () => {},
    catchUpMeetings: async () => ({ added: 0, problem: null }),
    indexWaitingMeetings: async () => ({ added: 0, problem: null }),
  }
  const store = new Store(backend as Backend)
  await store.refresh()
  await store.open('m')
  const opened = vi.fn()
  await mounted(
    () => onOpened(() => store.sheet!, opened),
    async () => {
      expect(opened).toHaveBeenCalledOnce()
      expect(await store.nameSpeaker('Speaker 1', 'Ana')).toBe(true)
      flushSync()
      library.mockResolvedValue([meeting('Budget')])
      expect(await store.rename('m', 'Budget')).toBe(true)
      flushSync()
      expect(store.sheet?.item.name).toBe('Budget')
      expect(opened).toHaveBeenCalledOnce()

      // Another passage of the same source.
      await store.open('m', 'words')
      flushSync()
      expect(opened).toHaveBeenCalledTimes(2)
    },
  )
})
