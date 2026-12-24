import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { Backend } from './backend'
import { MeetingNotes } from './meeting-notes.svelte'
import { Quick } from './quick.svelte'
import { firstChoice, Translation } from './translation.svelte'

const backend = (parts: Partial<Backend>) => parts as Backend

describe('Translation', () => {
  it('starts with the last language, or the one of the system', () => {
    expect(firstChoice('fr', 'de-AT')).toBe('fr')
    expect(firstChoice(null, 'de-AT')).toBe('de')
    expect(firstChoice('xx', 'sv')).toBe('en')
  })

  it('drops words that arrive after the original is shown again', async () => {
    let write!: (text: string) => void
    let fail!: (error: unknown) => void
    const translate: Backend['translate'] = (_id, _language, on) => {
      write = on
      return new Promise((_, reject) => (fail = reject))
    }
    const stopWriting = vi.fn(async () => fail({ kind: 'stopped', message: 'Stopped.' }))
    const translation = new Translation(backend({ translate, stopWriting }))
    const done = translation.start('a', 'de')
    await Promise.resolve()
    write('Die Kaution')
    expect(translation.text).toBe('Die Kaution')
    translation.close()
    write(' beträgt')
    await done
    expect(stopWriting).toHaveBeenCalledOnce()
    expect([translation.of, translation.text, translation.error]).toEqual([null, '', null])
  })
})

describe('MeetingNotes', () => {
  beforeEach(() => void vi.useFakeTimers())
  afterEach(() => void vi.useRealTimers())

  it('saves after a pause, and before completing', async () => {
    const saveNotes = vi.fn(async () => {})
    const completeNotes = vi.fn(async () => ({
      text: 'ship date, sales',
      completed: { text: '- Ships on Friday', current: true },
    }))
    const meetingNotes = async () => ({ text: 'ship', completed: null })
    const notes = new MeetingNotes(backend({ saveNotes, completeNotes, meetingNotes }), 'm')
    await notes.read()
    notes.typed('ship d')
    notes.typed('ship date')
    await vi.advanceTimersByTimeAsync(700)
    expect(saveNotes.mock.calls).toEqual([['m', 'ship date']])
    notes.typed('ship date, sales')
    await notes.complete()
    expect(saveNotes).toHaveBeenLastCalledWith('m', 'ship date, sales')
    expect(notes.completed?.current).toBe(true)
    notes.typed('other')
    expect(notes.completed?.current).toBe(false)
  })

  it('completes nothing from notes that could not be saved, and keeps them', async () => {
    const saveNotes = vi.fn().mockRejectedValueOnce(new Error('disk full')).mockResolvedValue(undefined)
    const completeNotes = vi.fn()
    const notes = new MeetingNotes(backend({ saveNotes, completeNotes }), 'm')
    notes.typed('ship date')
    await notes.complete()
    expect(completeNotes).not.toHaveBeenCalled()
    expect([notes.text, notes.error?.message, notes.writing]).toEqual(['ship date', 'disk full', null])
    await notes.save()
    expect(saveNotes).toHaveBeenCalledTimes(2)
    expect(notes.error).toBeNull()
  })
})

describe('Quick', () => {
  beforeEach(() => void vi.useFakeTimers())
  afterEach(() => void vi.useRealTimers())

  it('finds while typing and hands over what is chosen', async () => {
    const match = { documentId: 'a', ordinal: 0, text: 'Rent is due.', scannedPage: null }
    const gone = { ...match, documentId: 'gone' }
    const item = { id: 'a', eventId: null, name: 'a.txt', place: null, at: 1, durationMs: null, searchable: true }
    const search = vi.fn(async () => [gone, match])
    const handOver = vi.fn(async () => {})
    const part = { ready: true, bytes: 0 }
    const quick = new Quick(
      backend({
        setup: async () => ({
          search: part, answers: part, speech: part, speakers: part, scans: null,
          services: [], speechService: null, liveSearch: true, dataDir: '',
        }),
        library: async () => [item],
        search,
        handOver,
      }),
    )
    // Someone types before the library is read.
    quick.typed('rent')
    await quick.start()
    await vi.advanceTimersByTimeAsync(200)
    expect(search).toHaveBeenCalledExactlyOnceWith('rent', [])
    expect(quick.matches).toEqual([match])
    await quick.choose(match)
    await quick.choose(null)
    expect(handOver.mock.calls).toEqual([[{ query: 'rent', match }], [{ query: 'rent', match: null }]])
  })
})
