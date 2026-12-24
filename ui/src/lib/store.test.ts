import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { Backend, Folder, FolderStatus, Handed, ImportReport, Item, Settings, Setup } from './backend'
import { answerLanguage } from './language.svelte'
import { Store } from './store.svelte'

function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (error: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

const setup: Setup = {
  search: { ready: true, bytes: 0 },
  answers: { ready: true, bytes: 0 },
  speech: { ready: true, bytes: 0 },
  speakers: { ready: true, bytes: 0 },
  scans: null,
  services: [],
  speechService: null,
  liveSearch: false,
  dataDir: '/tmp',
}

const file = (id: string): Item => ({
  id,
  eventId: null,
  name: `${id}.txt`,
  place: '/tmp',
  at: 1,
  durationMs: null,
  searchable: true,
})

const baseSettings = (): Settings => ({
  search: { place: 'server', baseUrl: 'http://localhost:1234/v1', model: 'm1', hasKey: true, fixedBy: null },
  answers: { place: 'server', baseUrl: 'http://localhost:1234/v1', model: 'a1', hasKey: true, fixedBy: null },
  speech: { place: 'here', baseUrl: '', model: '', hasKey: false, fixedBy: null },
  offline: false,
  file: '/tmp/hiddengems.toml',
})

const folder = (path: string, documents = 0): Folder => ({
  path,
  shown: path,
  state: 'ready',
  documents,
  unreadable: 0,
  tooLarge: 0,
  onlineOnly: 0,
})

const following = (folders: Folder[] = [], left = 0): FolderStatus => ({
  folders,
  checking: false,
  left,
  problem: null,
  delayed: false,
})
const remembering = { choice: '' as const, ready: true, voices: 0, fixedBy: null }

const space = { models: [], library: 0, unused: 0 }
const idle = { adding: null, added: null, download: null, rebuilding: null }

function mockBackend(overrides: Partial<Backend> = {}): Backend {
  return {
    setup: vi.fn(async () => setup),
    download: vi.fn(async () => {}),
    stopDownload: vi.fn(async () => {}),
    settings: vi.fn(async () => baseSettings()),
    serverModels: vi.fn(async () => []),
    saveSettings: vi.fn(async () => baseSettings()),
    rebuildSearch: vi.fn(async () => true),
    library: vi.fn(async () => [file('a'), file('b')]),
    openItem: vi.fn(async () => ({ kind: 'meeting' as const, lines: [], speakers: [] })),
    openOriginal: vi.fn(async () => {}),
    removeItem: vi.fn(async () => {}),
    unreadPages: vi.fn(async () => []),
    translate: vi.fn(async () => true),
    stopWriting: vi.fn(async () => {}),
    meetingNotes: vi.fn(async () => null),
    saveNotes: vi.fn(async () => {}),
    completeNotes: vi.fn(async () => ({ text: '', completed: null })),
    space: vi.fn(async () => space),
    deletePart: vi.fn(async () => space),
    freeSpace: vi.fn(async () => space),
    work: vi.fn(async () => idle),
    onHanded: vi.fn(),
    handOver: vi.fn(async () => {}),
    closeQuick: vi.fn(async () => {}),
    search: vi.fn(async () => []),
    ask: vi.fn(async () => ({ basis: 'library' as const, text: 'Answer [doc: a] [doc: ghost].' })),
    stopAnswer: vi.fn(async () => {}),
    choose: vi.fn(async () => []),
    addPaths: vi.fn(async () => ({ added: 0, unchanged: 0, ignored: 0, failed: [], partly: [], stopped: false })),
    stopImport: vi.fn(async () => {}),
    onDrag: vi.fn(),
    suggestedFolders: vi.fn(async () => []),
    folders: vi.fn(async () => following()),
    watchFolders: vi.fn(async () => []),
    unwatchFolder: vi.fn(async () => {}),
    checkFolders: vi.fn(async () => {}),
    ignored: vi.fn(async () => []),
    ignorePreview: vi.fn(async (accepted) => ({ documents: 0, accepted, refused: [] })),
    ignore: vi.fn(async (accepted) => ({ documents: 0, accepted, refused: [] })),
    stopIgnoring: vi.fn(async () => {}),
    openFolderPermissions: vi.fn(async () => {}),
    onFolders: vi.fn(),
    startMeeting: vi.fn(async () => {}),
    recording: vi.fn(async () => null),
    pauseMeeting: vi.fn(async () => {}),
    stopMeeting: vi.fn(async () => null),
    renameMeeting: vi.fn(async () => {}),
    nameSpeaker: vi.fn(async () => {}),
    splitSpeaker: vi.fn(async () => {}),
    forgetSpeaker: vi.fn(async () => {}),
    voiceSample: vi.fn(async () => new ArrayBuffer(0)),
    remembering: vi.fn(async () => remembering),
    chooseRemembering: vi.fn(async () => remembering),
    forgetVoices: vi.fn(async () => remembering),
    catchUpMeetings: vi.fn(async () => ({ added: 0, problem: null })),
    indexWaitingMeetings: vi.fn(async () => ({ added: 0, problem: null })),
    ...overrides,
  }
}

describe('Store', () => {
  it('filters cited IDs to items present in the library', async () => {
    const store = new Store(mockBackend())
    await store.start()
    store.query = 'hello'
    await store.ask()
    expect(store.cited).toEqual(['a'])
  })

  it('shows who spoke while indexing waits for an import', async () => {
    const backend = mockBackend({
      stopMeeting: vi.fn(async () => ({ eventId: 'm', problem: null })),
      catchUpMeetings: vi.fn(async () => ({ added: 1, problem: null })),
      indexWaitingMeetings: vi.fn(() => new Promise<never>(() => {})),
    })
    const store = new Store(backend)
    await store.start()
    await store.stopRecording()
    expect(store.listening).toBe('m')
    await vi.waitFor(() => expect(store.listening).toBeNull())
  })

  it('transcribes waiting meetings without a search model', async () => {
    const backend = mockBackend()
    const setup = await backend.setup()
    backend.setup = async () => ({ ...setup, search: { ...setup.search, ready: false } })
    const store = new Store(backend)
    await store.start()
    expect(backend.catchUpMeetings).toHaveBeenCalledOnce()
  })

  it('clears otherModel when the library becomes empty', async () => {
    const library = vi.fn<() => Promise<Item[]>>().mockResolvedValueOnce([file('a')]).mockResolvedValueOnce([])
    const store = new Store(mockBackend({ library }))
    await store.start()
    store.otherModel = true
    await store.refresh()
    expect(store.otherModel).toBe(false)
  })

  it('does not crash when openOriginal fails after the sheet closes', async () => {
    const fail = deferred<void>()
    const store = new Store(mockBackend({ openOriginal: () => fail.promise }))
    await store.start()
    await store.open('a')
    const opening = store.openOriginal(false)
    store.close()
    fail.reject(new Error('missing file'))
    await opening
    expect(store.sheet).toBeNull()
  })

  it('does not close a different sheet when remove finishes late', async () => {
    const removal = deferred<void>()
    const store = new Store(mockBackend({ removeItem: () => removal.promise }))
    await store.start()
    await store.open('a')
    const removing = store.remove(store.byId.get('a')!)
    await store.open('b')
    removal.resolve()
    await removing
    expect(store.sheet?.item.id).toBe('b')
  })

  it('propagates sibling hasKey and clears stale matches on search settings save', async () => {
    const saved = baseSettings()
    saved.search.hasKey = false
    saved.answers.hasKey = false
    const store = new Store(mockBackend({ saveSettings: vi.fn(async () => saved) }))
    await store.start()
    await store.openSettings()
    store.matches = [{ documentId: 'a', ordinal: 0, text: 'old', scannedPage: null }]
    store.searched = 'old'
    store.searchError = { kind: 'other', message: 'boom' }
    await store.saveSettings('search', null)
    expect(store.matches).toEqual([])
    expect(store.searched).toBe('')
    expect(store.searchError).toBeNull()
    expect(store.settings?.answers.hasKey).toBe(false)
  })

  it('retries with the explicitly requested question even after input is cleared', async () => {
    const ask = vi
      .fn<Backend['ask']>()
      .mockRejectedValueOnce({ kind: 'stopped', message: 'Stopped.' })
      .mockResolvedValueOnce({ basis: 'general', text: 'Done.' })
    const store = new Store(mockBackend({ ask }))
    await store.start()
    store.query = 'first question'
    await store.ask()
    store.typed('')
    await store.ask('first question')
    expect(ask).toHaveBeenCalledTimes(2)
    expect(store.query).toBe('first question')
    expect(store.turn?.text).toBe('Done.')
  })

  it('names the chosen language unless the question decides it', async () => {
    vi.stubGlobal('localStorage', { setItem: vi.fn(), getItem: () => null })
    const ask = vi.fn<Backend['ask']>(async () => ({ basis: 'general', text: 'Done.' }))
    const store = new Store(mockBackend({ ask }))
    await store.start()
    await store.ask('When is rent due?')
    answerLanguage.value = 'German'
    await store.ask('Who is the landlord?')
    await store.ask('Translate lease.txt into French')
    answerLanguage.value = ''
    vi.unstubAllGlobals()
    expect(ask.mock.calls.map((call) => call[2])).toEqual([null, 'German', null])
  })

  it('does not refetch and overwrite settings when already on settings', async () => {
    const settings = vi.fn(async () => baseSettings())
    const store = new Store(mockBackend({ settings }))
    await store.start()
    await store.openSettings()
    await store.openSettings()
    expect(settings).toHaveBeenCalledTimes(1)
  })

  it('opens a citation at the passage the answer was written from', async () => {
    const search = vi.fn(async () => [])
    const openItem = vi.fn(async () => ({ kind: 'meeting' as const, lines: [], speakers: [] }))
    const ask: Backend['ask'] = async (_question, _history, _language, _documents, on) => {
      on({ type: 'passages', matches: [
        { documentId: 'a', ordinal: 1, text: 'Scanned page 2 of Rent due monthly.pdf', scannedPage: 2 },
        { documentId: 'a', ordinal: 0, text: 'Rent is due monthly.', scannedPage: null },
      ] })
      on({ type: 'text', text: 'Rent is due' })
      return { basis: 'library', text: 'Rent is due monthly [doc: a].' }
    }
    const store = new Store(mockBackend({ search, ask, openItem }))
    await store.start()
    await store.ask('When is rent due?')
    store.openSource(store.turn!, 'a', 'Rent is due monthly')
    expect(openItem).toHaveBeenCalledWith('a', null, 'Rent is due monthly.', ['Rent is due monthly.'])
    expect(search, 'one request for each question').not.toHaveBeenCalled()
  })

  it('opens a scanned page without its internal text', async () => {
    const openItem = vi.fn<Backend['openItem']>(async () => ({
      kind: 'file',
      exists: true,
      passage: { before: '', hit: '', after: '', cutBefore: false, cutAfter: false },
    }))
    const store = new Store(mockBackend({ openItem }))
    await store.start()
    store.openMatch({ documentId: 'a', ordinal: 1, text: 'Scanned page 2 of a.pdf', scannedPage: 2 }, 'rent')
    expect(openItem).toHaveBeenCalledWith('a', null, null, [])
    expect(store.sheet?.page).toBe(2)
  })

  it('searches when there is no answer model', async () => {
    const found = [{ documentId: 'a', ordinal: 0, text: 'Rent.', scannedPage: null }]
    const ask = vi.fn(async () => {
      throw { kind: 'needs_answers', message: '' }
    })
    const store = new Store(mockBackend({ search: async () => found, ask }))
    await store.start()
    await store.ask('rent')
    expect(store.turn?.matches).toEqual(found)
  })

  it('keeps the newest library when an older request answers last', async () => {
    const slow = deferred<Item[]>()
    const library = vi
      .fn<() => Promise<Item[]>>()
      .mockResolvedValueOnce([])
      .mockReturnValueOnce(slow.promise)
      .mockResolvedValueOnce([file('a'), file('new')])
    const store = new Store(mockBackend({ library }))
    await store.start()
    const older = store.refresh()
    await store.refresh()
    slow.resolve([file('a')])
    await older
    expect(store.items.map((item) => item.id)).toEqual(['a', 'new'])
  })

  // A watched folder is being read, so another refresh starts before the first has its answer.
  describe('while the library is refreshed often', () => {
    async function overtaken(change: (store: Store) => Promise<unknown>) {
      const old = { ...file('m'), eventId: 'm', name: 'Old' }
      const [first, second] = [deferred<Item[]>(), deferred<Item[]>()]
      const library = vi
        .fn<() => Promise<Item[]>>()
        .mockResolvedValueOnce([old])
        .mockReturnValueOnce(first.promise)
        .mockReturnValueOnce(second.promise)
      const stopMeeting = vi.fn(async () => ({ eventId: 'new', problem: null }))
      const backend = mockBackend({ library, stopMeeting })
      const store = new Store(backend)
      await store.start()
      await store.open('m')
      const changed = change(store)
      await vi.waitFor(() => expect(library).toHaveBeenCalledTimes(2))
      const other = store.refresh()
      const now = [{ ...old, name: 'Budget' }, { ...file('new'), eventId: 'new' }]
      first.resolve(now)
      // Long enough for whoever does not wait for the second answer.
      await new Promise((done) => setTimeout(done))
      second.resolve(now)
      await Promise.all([changed, other])
      return { store, backend }
    }

    it('opens the finished meeting', async () => {
      const { store, backend } = await overtaken((store) => store.stopRecording())
      expect(backend.openItem).toHaveBeenLastCalledWith('new', 'new', null, [])
      expect(store.sheet?.item.id).toBe('new')
    })

    it('shows the new name of an open meeting', async () => {
      const { store } = await overtaken((store) => store.rename('m', 'Budget'))
      expect(store.sheet?.item.name).toBe('Budget')
    })
  })

  it('says so when files arrive while others are being read', async () => {
    const reading = deferred<ImportReport>()
    const addPaths = vi.fn(() => reading.promise)
    const store = new Store(mockBackend({ addPaths }))
    await store.start()
    const first = store.add(['/one'])
    await store.add(['/two'])
    expect(store.notice?.kind).toBe('busy')
    reading.resolve({ added: 1, unchanged: 0, ignored: 0, failed: [], partly: [], stopped: false })
    await first
    expect(addPaths).toHaveBeenCalledTimes(1)
  })

  describe('while files are being read', () => {
    beforeEach(() => void vi.useFakeTimers())
    afterEach(() => void vi.useRealTimers())

    /** A store in the middle of an import, and the events the import sends. */
    async function importing(library: Backend['library']) {
      const report = deferred<ImportReport>()
      let send!: Parameters<Backend['addPaths']>[1]
      const addPaths: Backend['addPaths'] = (_, onEvent) => {
        send = onEvent
        return report.promise
      }
      const store = new Store(mockBackend({ library, addPaths }))
      const added = store.add(['/tmp/a.txt'])
      const finish = async () => {
        report.resolve({ added: 1, unchanged: 0, ignored: 0, failed: [], partly: [], stopped: false })
        await added
      }
      return { store, read: (done: number) => send({ type: 'file', done, next: null }), finish }
    }

    it('reads the library only after another file is done', async () => {
      const library = vi.fn(async () => [file('a')])
      const { store, read, finish } = await importing(library)
      await vi.advanceTimersByTimeAsync(20_000)
      expect(library).not.toHaveBeenCalled()
      read(1)
      await vi.advanceTimersByTimeAsync(20_000)
      expect(library).toHaveBeenCalledTimes(1)
      expect(store.items).toHaveLength(1)
      await finish()
      expect(library).toHaveBeenCalledTimes(2)
      await vi.advanceTimersByTimeAsync(60_000)
      expect(library).toHaveBeenCalledTimes(2)
    })

    it('shows a library that is slow to read, and reads it less often', async () => {
      const library = vi.fn(async () => {
        await new Promise((done) => setTimeout(done, 3000))
        return [file('a')]
      })
      const { store, read, finish } = await importing(library)
      const reading = setInterval(() => read(Date.now()), 500)
      await vi.advanceTimersByTimeAsync(6000)
      expect(store.items).toHaveLength(1)
      await vi.advanceTimersByTimeAsync(54_000)
      expect(library.mock.calls.length).toBeLessThanOrEqual(2)
      clearInterval(reading)
      const finished = finish()
      await vi.advanceTimersByTimeAsync(3000)
      await finished
    })
  })

  it('lists a recording even when stopping it failed', async () => {
    const library = vi.fn(async () => [file('a')])
    const stopMeeting = vi.fn(async () => {
      throw { kind: 'audio', message: 'The disk is full.' }
    })
    const store = new Store(mockBackend({ library, stopMeeting }))
    await store.start()
    library.mockResolvedValue([file('a'), file('meeting')])
    await store.stopRecording()
    expect(store.items).toHaveLength(2)
    expect(store.notice?.message).toBe('The disk is full.')
  })

  it('shows a new name at once, and then lets the index follow', async () => {
    const speaker = (name: string) => ({
      label: 'Speaker 1',
      name,
      you: false,
      named: false,
      remembered: true,
      talkMs: 1,
      maybe: null,
      sample: null,
    })
    let name = 'Blue Heron'
    const backend = mockBackend({
      library: vi.fn(async () => [{ ...file('m'), eventId: 'm' }]),
      openItem: vi.fn(async () => ({ kind: 'meeting' as const, lines: [], speakers: [speaker(name)] })),
      nameSpeaker: vi.fn(async (_event, _speaker, given) => {
        if (given === 'bad') throw { kind: 'config', message: 'No.' }
        name = given
      }),
    })
    const store = new Store(backend)
    await store.start()
    await store.open('m')
    expect(await store.nameSpeaker('Speaker 1', 'Ana')).toBe(true)
    expect(store.sheet?.opened).toMatchObject({ speakers: [{ name: 'Ana' }] })
    expect(backend.nameSpeaker).toHaveBeenCalledWith('m', 'Speaker 1', 'Ana')
    expect(backend.catchUpMeetings).toHaveBeenCalledTimes(2)
    expect(await store.nameSpeaker('Speaker 1', 'bad')).toBe(false)
    expect(store.sheet?.error?.message).toBe('No.')
  })
})

describe('watched folders', () => {
  it('follows a chosen folder instead of importing it, and imports files', async () => {
    const backend = mockBackend({ choose: async (folder) => [folder ? '/docs' : '/a.txt'] })
    const store = new Store(backend)
    await store.start()
    await store.choose(true)
    expect(backend.watchFolders).toHaveBeenCalledWith(['/docs'])
    expect(backend.addPaths).not.toHaveBeenCalled()
    await store.choose(false)
    expect(backend.addPaths).toHaveBeenCalledWith(['/a.txt'], expect.any(Function))
  })

  it('says which folder was refused', async () => {
    const refused = [{ name: '/', message: 'A whole drive cannot be watched.' }]
    const store = new Store(mockBackend({ watchFolders: async () => refused }))
    await store.start()
    expect(await store.folders.watch(['/'])).toBe(false)
    expect(store.notice?.message).toBe('/: A whole drive cannot be watched.')
  })

  it('knows what to offer also when the last folder goes', async () => {
    const suggestedFolders = vi.fn(async () => [
      { kind: 'documents' as const, path: '/docs', shown: '/docs' },
    ])
    const watched = [folder('/docs', 2)]
    const backend = mockBackend({
      suggestedFolders,
      folders: async () => following([...watched]),
      unwatchFolder: async () => void watched.pop(),
    })
    const store = new Store(backend)
    await store.start()
    await vi.waitFor(() => expect(store.folders.suggested).toHaveLength(1))
    await store.folders.unwatch(watched[0]!, true)
    expect(store.folders.list).toHaveLength(0)
    expect(store.folders.suggested).toHaveLength(1)
  })

  it('asks before documents leave the library, and only then', async () => {
    const csv = { kind: 'pattern' as const, rule: '*.csv' }
    const bad = { kind: 'pattern' as const, rule: 'a/b' }
    let documents = 12
    const backend = mockBackend({
      ignorePreview: async () => ({
        documents,
        accepted: [csv],
        refused: [{ name: 'a/b', message: 'Type one name.' }],
      }),
      ignored: async () => [{ ...csv, shown: '*.csv' }],
    })
    const store = new Store(backend)
    await store.start()
    const { folders } = store
    expect(await folders.considerIgnoring([csv, bad])).toBe(true)
    expect(store.notice?.message).toBe('a/b: Type one name.')
    expect(folders.toIgnore?.documents).toBe(12)
    expect(backend.ignore).not.toHaveBeenCalled()
    await folders.ignore(folders.toIgnore!.accepted)
    expect(backend.ignore).toHaveBeenCalledWith([csv])
    expect(folders.toIgnore).toBeNull()
    expect(folders.ignored).toHaveLength(1)

    documents = 0
    await folders.considerIgnoring([csv])
    expect(folders.toIgnore).toBeNull()
    expect(backend.ignore).toHaveBeenCalledTimes(2)
  })

  it('lists the library once for many changes in a row', async () => {
    vi.useFakeTimers()
    try {
      let changed = (_library: boolean) => {}
      const backend = mockBackend({
        folders: async () => following([folder('/docs', 2)], 5),
        onFolders: (on) => void (changed = on),
      })
      const store = new Store(backend)
      await store.start()
      await vi.advanceTimersByTimeAsync(0)
      expect(store.folders.working).toBe(true)
      const before = vi.mocked(backend.library).mock.calls.length
      for (let time = 0; time < 10; time++) changed(true)
      await vi.advanceTimersByTimeAsync(5_000)
      expect(vi.mocked(backend.library).mock.calls.length).toBe(before + 1)
    } finally {
      vi.useRealTimers()
    }
  })

  it('asks and searches only in the chosen documents', async () => {
    const backend = mockBackend({
      setup: vi.fn(async () => ({ ...setup, liveSearch: true })),
    })
    const store = new Store(backend)
    await store.start()
    store.toggleScope(store.byId.get('a')!)
    await store.ask('When is rent due?')
    expect(backend.ask).toHaveBeenCalledWith('When is rent due?', [], null, ['a'], expect.anything())
    expect(backend.search).toHaveBeenCalledWith('When is rent due?', ['a'])
    expect(store.turn?.only).toEqual(['a.txt'])
    backend.library = async () => [file('b')]
    await store.refresh()
    expect(store.scope, 'a removed document is not asked about').toEqual([])
  })

  it('looks for unread scans only in PDFs with text', async () => {
    const pdf = { ...file('p'), name: 'lease.PDF' }
    const unreadPages = vi.fn(async () => [2, 3])
    const library = async () => [file('a'), pdf, { ...pdf, id: 'scan', searchable: false }]
    const store = new Store(mockBackend({ library, unreadPages }))
    await store.start()
    await store.open('a')
    await store.open('scan')
    expect(unreadPages).not.toHaveBeenCalled()
    await store.open('p')
    expect(store.sheet?.unread).toEqual([2, 3])
  })

  it('opens what was chosen in the small search window', async () => {
    let hand!: (handed: Handed) => void
    const backend = mockBackend({ onHanded: (on) => (hand = on) })
    const store = new Store(backend)
    await store.start()
    store.page = 'settings'
    hand({ query: 'rent', match: { documentId: 'a', ordinal: 0, text: 'Rent is due.', scannedPage: null } })
    expect([store.page, store.query, store.sheet?.item.id]).toEqual(['search', 'rent', 'a'])
    hand({ query: 'When?', match: null })
    await vi.waitFor(() => expect(store.turn?.text).toContain('Answer'))
  })
})

describe('A page that is loaded again', () => {
  beforeEach(() => {
    const kept = new Map<string, string>()
    vi.stubGlobal('sessionStorage', {
      getItem: (key: string) => kept.get(key) ?? null,
      setItem: (key: string, value: string) => kept.set(key, value),
      removeItem: (key: string) => kept.delete(key),
    })
  })
  afterEach(() => {
    vi.unstubAllGlobals()
    vi.useRealTimers()
  })

  it('has the earlier questions, and says that the last answer was cut off', async () => {
    const first = new Store(mockBackend())
    await first.start()
    await first.ask('one')
    first.typed('two')
    const never = mockBackend({ ask: () => new Promise<never>(() => {}) })
    const second = new Store(never)
    await second.start()
    expect(second.turn?.text).toBe('Answer [doc: a] [doc: ghost].')
    void second.ask('two')

    const backend = mockBackend()
    const third = new Store(backend)
    await third.start()
    expect(third.turns.map((turn) => [turn.question, turn.error?.kind])).toEqual([
      ['one', undefined],
      ['two', 'stopped'],
    ])
    expect(backend.stopAnswer).toHaveBeenCalledOnce()
    expect(third.query).toBe('two')
  })

  it('follows an import until it ends', async () => {
    vi.useFakeTimers()
    const added = { added: 3, unchanged: 0, ignored: 0, failed: [], partly: [], stopped: false }
    const work = vi
      .fn<Backend['work']>()
      .mockResolvedValueOnce({ ...idle, adding: { done: 1, total: 3, name: 'b.txt' } })
      .mockResolvedValue({ ...idle, added })
    const backend = mockBackend({ work })
    const store = new Store(backend)
    await store.start()
    await vi.advanceTimersByTimeAsync(10)
    expect(store.adding).toEqual({ done: 1, total: 3, name: 'b.txt' })
    await vi.advanceTimersByTimeAsync(600)
    expect(store.adding).toBeNull()
    expect(store.added).toEqual(added)
    expect(backend.library).toHaveBeenCalledTimes(2)
  })
})
