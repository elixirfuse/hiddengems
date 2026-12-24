// Sample data for working on the interface in a browser. Never part of a build.
// ?state= first | empty | plain | speakers | noanswers | cloud | othermodel | recording | quiet |
//         mic-only | blocked | gone | unwritten | folders | denied | broken

import type {
  Backend,
  Folder,
  FolderStatus,
  Handed,
  Ignored,
  IgnoreRule,
  Item,
  Line,
  Match,
  ModelName,
  Notes,
  PartSettings,
  Recording,
  Remembering,
  Settings,
  Setup,
  Space,
  Speaker,
} from '../lib/backend'
import { outsideHost } from '../lib/words'

const DAY = 86_400_000
const at = (days: number, hour: number, minute = 0) => {
  const date = new Date(Date.now() - days * DAY)
  return date.setHours(hour, minute, 0, 0)
}
const file = (id: string, name: string, folder: string, days: number, searchable = true): Item => ({
  id,
  eventId: null,
  name,
  place: `/Users/sam/Documents/${folder}`,
  at: at(days, 11),
  durationMs: null,
  searchable,
})
const meeting = (id: string, name: string, time: number, minutes: number): Item => ({
  id,
  eventId: id,
  name,
  place: null,
  at: time,
  durationMs: minutes * 60_000,
  searchable: true,
})

const ITEMS: Item[] = [
  meeting('meeting-pilot', 'Pilot pricing call', at(0, 9, 10), 24),
  file('pricing-9c1f', 'Pricing proposal v4.pdf', 'Pricing', 0),
  meeting('meeting-sync', 'Weekly product sync', at(3, 10), 41),
  file('finance-77ab', 'Finance notes, December.md', 'Finance', 3),
  file('vendor-01de', 'Vendor contract, signed.pdf', 'Contracts', 5, false),
  file('interviews-5b2e', 'Customer interviews.docx', 'Research', 6),
  meeting('meeting-onboard', 'Onboarding walkthrough', at(12, 14, 30), 52),
  file('support-aa10', 'Support themes Q4.xlsx', 'Support', 14),
  file('lease-41c7', 'Office lease 2024 to 2029, countersigned copy with annexes.pdf', 'Office', 20),
  file('handbook-3d90', 'Team handbook.epub', 'People', 31),
  file('launch-b7f2', 'Launch checklist.md', 'Launch', 40),
]

const line = (startMs: number, text: string, hit = false): Line => ({
  startMs,
  text,
  speaker: null,
  hit,
})
const PILOT = [
  line(4_000, 'So are we moving the pilot price or not?'),
  line(9_000, 'No. Keep it at eighteen a seat through March, then we look at usage.'),
  line(21_000, 'And annual?'),
  line(24_000, 'Leave that open. I want finance to answer first.'),
  line(33_000, 'Fine. I will tell the three teams that signed that nothing changes for them.'),
]
const TEXTS: Record<string, string> = {
  'pricing-9c1f':
    'Pricing proposal, version 4\n\n1. Pilot\nPilot teams pay 18 dollars per seat each month. Teams that sign before the end of January keep that rate for twelve months.\n\n2. After the pilot\nFrom April the list price is 24 dollars per seat. Volume terms start at fifty seats.\n\n3. Billing\nMonthly billing only at launch. Annual billing follows once finance has confirmed how tax is handled.',
  'finance-77ab':
    '# December\n\n- Annual billing: waiting on the tax adviser, answer expected in the second week of January.\n- Pilot revenue is small enough to report as other income this year.\n- Close the books on the 5th.',
}
const MATCHES: Match[] = [
  {
    documentId: 'meeting-pilot',
    ordinal: 0,
    text: PILOT.slice(0, 4).map((l) => l.text).join('\n'),
    scannedPage: null,
  },
  {
    documentId: 'pricing-9c1f',
    ordinal: 0,
    text: 'Pilot teams pay 18 dollars per seat each month. Teams that sign before the end of January keep that rate for twelve months.',
    scannedPage: null,
  },
  {
    documentId: 'finance-77ab',
    ordinal: 0,
    text: 'Annual billing: waiting on the tax adviser, answer expected in the second week of January.',
    scannedPage: null,
  },
  {
    documentId: 'meeting-sync',
    ordinal: 2,
    text: 'Pricing stays put until we see usage. The pilot group is still only three teams.',
    scannedPage: null,
  },
  {
    documentId: 'lease-41c7',
    ordinal: 3,
    text: 'Scanned page 3 of Office lease 2024 to 2029',
    scannedPage: 3,
  },
]
const ANSWER =
  'The pilot stays at $18 per seat through March. [doc: meeting-pilot]\n\nTeams that sign before the end of January keep that rate for a year. [doc: pricing-9c1f]\n\nAnnual billing was left open until finance replies. [doc: meeting-pilot] [doc: finance-77ab]'

const within = (documents: string[]) =>
  documents.length ? MATCHES.filter((match) => documents.includes(match.documentId)) : MATCHES

const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms))

export function sample(): Backend {
  const params = new URLSearchParams(location.search)
  const state = params.get('state') ?? 'plain'
  let items = ['first', 'empty'].includes(state) ? [] : [...ITEMS]
  const setup: Setup = {
    search: { ready: state !== 'first', bytes: 1_090_000_000 },
    answers: { ready: !['first', 'noanswers'].includes(state), bytes: 2_489_894_016 },
    speech: { ready: !['first', 'noanswers'].includes(state), bytes: 192_328_509 },
    speakers: { ready: ['speakers', 'recording'].includes(state), bytes: 428_697_824 },
    scans: { ready: state === 'speakers', bytes: 195_000_000 },
    services: state === 'cloud' ? ['OpenAI'] : [],
    speechService: state === 'cloud' ? 'speech.example.com' : null,
    liveSearch: state !== 'cloud',
    dataDir: '/Users/sam/Library/Application Support/hiddengems',
  }
  const local: PartSettings = { place: 'here', baseUrl: '', model: '', hasKey: false, fixedBy: null }
  const settings: Settings = {
    search: { ...local },
    answers: { ...local, ...(state === 'cloud' && { place: 'other' }) },
    speech: {
      ...local,
      ...(state === 'cloud' && {
        place: 'server',
        baseUrl: 'https://speech.example.com/v1',
        model: 'whisper-1',
        hasKey: true,
      }),
    },
    offline: false,
    file: '/Users/sam/Library/Application Support/hiddengems/hiddengems.toml',
  }
  const folder = (name: string, more: Partial<Folder> = {}): Folder => ({
    path: `/Users/sam/${name}`,
    shown: `/Users/sam/${name}`,
    state: 'ready',
    documents: 0,
    unreadable: 0,
    tooLarge: 0,
    onlineOnly: 0,
    ...more,
  })
  const following: FolderStatus = {
    folders:
      state === 'folders'
        ? [folder('Documents', { documents: 1312, unreadable: 3, onlineOnly: 41 }), folder('Desktop')]
        : state === 'denied'
          ? [
              folder('Documents', { documents: 9 }),
              folder('Downloads', { state: 'notAllowed' }),
              folder('Papers', { path: '/Volumes/Papers', shown: '/Volumes/Papers', state: 'missing', documents: 212 }),
            ]
          : [],
    checking: false,
    left: state === 'folders' ? 208 : 0,
    problem: null,
    delayed: state === 'denied',
  }
  let changed = (_library: boolean) => {}
  let ignored: Ignored[] =
    state === 'folders'
      ? [
          { kind: 'path', rule: '/Users/sam/Documents/Old taxes', shown: '/Users/sam/Documents/Old taxes' },
          { kind: 'pattern', rule: '*.csv', shown: '*.csv' },
        ]
      : []
  /** Roughly what the app does. Patterns are only `*.ending` here. */
  const hidden = (rules: IgnoreRule[], item: Item) =>
    rules.some(({ kind, rule }) =>
      kind === 'path' ? !!item.place?.startsWith(rule) : item.name.endsWith(rule.replace('*', '')),
    )

  /** Reads the sample files into the library one by one, as if they were in the new folders. */
  async function read() {
    following.checking = true
    changed(false)
    await wait(600)
    following.checking = false
    for (const one of following.folders) one.state = 'ready'
    const files = ITEMS.filter((item) => !item.eventId && !items.some(({ id }) => id === item.id))
    for (const [index, item] of files.entries()) {
      following.left = files.length - index
      changed(true)
      await wait(700)
      if (!following.folders.length) break
      following.folders[0]!.documents++
      items = [item, ...items]
    }
    following.left = 0
    changed(true)
  }
  let remembering: Remembering = {
    choice: state === 'speakers' ? 'remember' : '',
    ready: setup.speakers.ready,
    voices: state === 'speakers' ? 3 : 0,
    fixedBy: null,
  }
  const speaker = (label: string, name: string, more: Partial<Speaker> = {}): Speaker => ({
    label,
    name,
    you: false,
    named: false,
    remembered: true,
    talkMs: 60_000,
    maybe: null,
    sample: null,
    ...more,
  })
  let speakers: Speaker[] =
    state === 'speakers'
      ? [
          speaker('You', 'You', { you: true, named: true }),
          speaker('Speaker 1', 'Ana Souza', { named: true }),
          speaker('Speaker 2', 'Blue Heron', { sample: 'heron', maybe: 'Ben' }),
        ]
      : []
  const change = (label: string, more: Partial<Speaker>) => {
    speakers = speakers.map((s) => (s.label === label ? { ...s, maybe: null, ...more } : s))
  }
  const notes: Record<string, Notes> = {
    'meeting-pilot': {
      text: 'pilot price until march\nannual: ask finance',
      completed: null,
    },
    'meeting-sync': {
      text: 'usage first\nwho tells support?',
      completed: {
        text: '## Pricing\n- Pricing stays as it is until there are usage numbers.\n- The pilot group has three teams.\n\n## Open\n- **Support**: nobody was named to tell them.',
        current: true,
      },
    },
  }
  const space: Space = {
    models: (['search', 'answers', 'speech', 'speakers', 'scans'] as const)
      .filter((part) => setup[part]?.ready)
      .map((part) => ({ part, bytes: { search: 1_090_000_000, answers: 2_489_894_016, speech: 192_328_509, speakers: 428_697_824, scans: 195_000_000 }[part] })),
    library: 412_000_000,
    unused: 126_000_000,
  }
  let handed = (_handed: Handed) => {}
  /** Word by word, like a model. */
  async function write(text: string, on: (piece: string) => void) {
    stopped = false
    await wait(500)
    for (const piece of text.match(/\S+\s*/g) ?? []) {
      if (stopped) throw { kind: 'stopped', message: 'Stopped.' }
      on(piece)
      await wait(params.has('slow') ? 400 : 18)
    }
  }
  const needAnswers = () => {
    if (!setup.answers.ready) {
      throw { kind: 'needs_answers', message: 'The answer model is not on this computer yet.' }
    }
  }
  let otherModel = state === 'othermodel'
  let stopped = false
  let paused = false
  let meetingName = 'Meeting, 21 December'
  let began = ['recording', 'quiet', 'mic-only', 'blocked', 'gone', 'unwritten'].includes(state) ? Date.now() - 724_000 : 0

  return {
    async setup() {
      if (state === 'broken') {
        throw { kind: 'config', message: 'hiddengems.toml, line 4: unknown key `retreival`' }
      }
      return structuredClone(setup)
    },
    async download(part: ModelName, on) {
      stopped = false
      const total = setup[part]!.bytes
      for (let step = 1; step <= 60; step++) {
        await wait(100)
        if (stopped) throw { kind: 'stopped', message: 'Download paused.' }
        on({ done: (total * step) / 60, total })
      }
      setup[part] = { ready: true, bytes: 0 }
    },
    async stopDownload() {
      stopped = true
    },
    settings: async () => structuredClone(settings),
    async serverModels(_part, { baseUrl }) {
      await wait(200)
      return baseUrl.includes('nolist') ? [] : ['gemma-3-4b-it', 'nomic-embed-text', 'whisper-1']
    },
    async saveSettings(part, server) {
      await wait(700)
      if (server?.baseUrl.includes('wrong')) {
        throw {
          kind: 'unreachable',
          message: `${new URL(server.baseUrl).host} did not answer. Check that the server is running and the address is right.`,
        }
      }
      const { hasKey } = settings[part]
      settings[part] = server
        ? {
            place: 'server',
            baseUrl: server.baseUrl,
            model: server.model,
            hasKey: server.key === null ? hasKey : !!server.key,
            fixedBy: null,
          }
        : { ...settings[part], place: 'here' }
      if (server) setup[part].ready = true
      const host = server && outsideHost(server.baseUrl)
      if (part === 'speech') setup.speechService = host
      else setup.services = host ? [host] : []
      return structuredClone(settings)
    },
    async rebuildSearch(on) {
      stopped = false
      for (let done = 0; done <= 1240; done += 40) {
        on({ done, total: 1240 })
        await wait(100)
        if (stopped) return false
      }
      otherModel = false
      return true
    },
    library: async () => [...items],
    async openItem(id, eventId, wanted, marks) {
      await wait(40)
      if (eventId) {
        return {
          kind: 'meeting',
          speakers: structuredClone(speakers),
          lines: PILOT.map((l, i) => ({ ...l, speaker: speakers[i % 3]?.name ?? null, hit: !!wanted?.includes(l.text) && (!marks.length || marks.some((mark) => l.text.includes(mark))) })),
        }
      }
      const text = TEXTS[id] ?? (id === 'lease-41c7' ? '' : 'This sample file has only this sentence in it.')
      const shown = marks.length ? marks.join(' ') : wanted
      const start = shown ? text.indexOf(shown) : -1
      const end = start < 0 ? 0 : start + shown!.length
      return {
        kind: 'file',
        exists: id !== 'finance-77ab',
        passage: {
          before: start < 0 ? '' : text.slice(0, start),
          hit: start < 0 ? '' : shown!,
          after: text.slice(end),
          cutBefore: false,
          cutAfter: false,
        },
      }
    },
    openOriginal: async () => {},
    async removeItem(id) {
      items = items.filter((item) => item.id !== id)
    },
    unreadPages: async (id) => (id === 'pricing-9c1f' && !setup.scans?.ready ? [3, 4, 5, 9] : []),
    async translate(id, language, on) {
      needAnswers()
      if (language === 'en') return false
      const original = TEXTS[id] ?? PILOT.map((l) => l.text).join('\n')
      await write(`(${language}) ${original}`, on)
      return true
    },
    async stopWriting() {
      stopped = true
    },
    meetingNotes: async (eventId) => structuredClone(notes[eventId] ?? null),
    async saveNotes(eventId, text) {
      const { completed = null } = notes[eventId] ?? {}
      notes[eventId] = { text, completed: completed && { ...completed, current: false } }
    },
    async completeNotes(eventId, on) {
      needAnswers()
      const text =
        '## Pilot price\n- The price stays at **18 dollars** a seat through March.\n- After that, usage decides.\n\n## Annual billing\n- Left open until finance has answered.'
      await write(text, on)
      return (notes[eventId] = { text: notes[eventId]!.text, completed: { text, current: true } })
    },
    space: async () => structuredClone(space),
    async deletePart(part) {
      await wait(300)
      space.models = space.models.filter((model) => model.part !== part)
      setup[part] = { ready: false, bytes: 1_000_000_000 }
      return structuredClone(space)
    },
    async freeSpace() {
      await wait(900)
      space.library -= space.unused
      space.unused = 0
      return structuredClone(space)
    },
    work: async () => ({ adding: null, added: null, download: null, rebuilding: null }),
    onHanded(on) {
      handed = on
    },
    handOver: async (chosen) => handed(chosen),
    closeQuick: async () => {},
    async search(query, documents) {
      await wait(30)
      if (otherModel) throw { kind: 'other_model', message: 'Another search model.' }
      return /zebra/.test(query) ? [] : within(documents)
    },
    async ask(question, _history, _language, documents, on) {
      stopped = false
      if (!setup.answers.ready) {
        throw { kind: 'needs_answers', message: 'The answer model is not on this computer yet.' }
      }
      await wait(500)
      on({ type: 'passages', matches: /zebra/.test(question) ? [] : within(documents) })
      if (/zebra/.test(question)) return { basis: 'none', text: '' }
      const general = /boil/.test(question)
      const text = general ? 'Water boils at 100 degrees Celsius at sea level.' : ANSWER
      for (const piece of text.match(/\S+\s*/g) ?? []) {
        if (stopped) throw { kind: 'stopped', message: 'Stopped.' }
        on({ type: 'text', text: piece })
        await wait(params.has('slow') ? 400 : 18)
      }
      return { basis: general ? 'general' : 'library', text }
    },
    async stopAnswer() {
      stopped = true
    },
    choose: async (folder) => [folder ? '/Users/sam/Documents' : '/Users/sam/lease.pdf'],
    async addPaths(_paths, on) {
      stopped = false
      on({ type: 'found', total: ITEMS.length })
      for (const [index, item] of ITEMS.entries()) {
        on({ type: 'file', done: index, next: item.name })
        await wait(350)
        if (stopped) break
        if (!items.some((known) => known.id === item.id)) items = [item, ...items]
      }
      items.sort((a, b) => b.at - a.at)
      return {
        added: items.length,
        unchanged: 0,
        ignored: 4,
        failed: [{ name: 'Old scan.pdf', message: 'the file is damaged' }],
        partly: setup.scans?.ready ? [] : [{ name: 'Pricing proposal v4.pdf', pages: 4 }],
        stopped,
      }
    },
    async stopImport() {
      stopped = true
    },
    onDrag: () => {},
    suggestedFolders: async () => [
      { kind: 'documents', path: '/Users/sam/Documents', shown: '/Users/sam/Documents' },
      { kind: 'desktop', path: '/Users/sam/Desktop', shown: '/Users/sam/Desktop' },
      { kind: 'downloads', path: '/Users/sam/Downloads', shown: '/Users/sam/Downloads' },
    ],
    folders: async () => structuredClone(following),
    async watchFolders(paths) {
      await wait(200)
      for (const path of paths) {
        if (following.folders.some((known) => known.path === path)) continue
        following.folders.push(folder('', { path, shown: path, state: 'waiting' }))
      }
      void read()
      return []
    },
    async unwatchFolder(path, removeDocuments) {
      await wait(200)
      following.folders = following.folders.filter((known) => known.path !== path)
      if (removeDocuments) items = items.filter((item) => !item.place?.startsWith(path))
    },
    async checkFolders() {
      void read()
    },
    ignored: async () => structuredClone(ignored),
    async ignorePreview(rules) {
      await wait(200)
      return { documents: items.filter((item) => hidden(rules, item)).length, accepted: rules, refused: [] }
    },
    async ignore(rules) {
      await wait(200)
      const before = items.length
      items = items.filter((item) => !hidden(rules, item))
      for (const one of rules) {
        if (!ignored.some((known) => known.rule === one.rule)) ignored.push({ ...one, shown: one.rule })
      }
      return { documents: before - items.length, accepted: rules, refused: [] }
    },
    async stopIgnoring({ rule }) {
      ignored = ignored.filter((known) => known.rule !== rule)
    },
    openFolderPermissions: async () => {},
    onFolders(on) {
      changed = on
    },
    async startMeeting(name) {
      await wait(600)
      meetingName = name
      began = Date.now()
    },
    async recording(): Promise<Recording | null> {
      if (!began) return null
      const elapsedMs = Date.now() - began
      const blocked = state === 'blocked'
      return {
        eventId: 'meeting-now',
        name: meetingName,
        elapsedMs,
        paused,
        level: paused || blocked || state === 'gone' ? 0 : 0.35 + 0.3 * Math.sin(elapsedMs / 180) ** 2,
        blocked,
        microphoneLost: state === 'gone',
        system: state === 'quiet' ? 'quiet' : state === 'mic-only' ? 'off' : 'on',
        ended: state === 'gone',
        failed: false,
        unwritten:
          state === 'unwritten'
            ? {
                kind: 'unreachable',
                message:
                  'localhost:8000 did not answer. Check that the server is running and the address is right. The recording goes on, and its audio stays on this computer until it is written down.',
              }
            : null,
        lines: blocked
          ? []
          : PILOT.filter((l) => l.startMs < elapsedMs).map((l, i) =>
              state === 'recording' ? { ...l, speaker: i % 3 ? 'Remote' : 'You' } : l,
            ),
      }
    },
    async pauseMeeting(value) {
      paused = value
    },
    async stopMeeting() {
      await wait(500)
      items = [{ ...meeting('meeting-now', meetingName, began, 12) }, ...items]
      began = 0
      return { eventId: 'meeting-now', problem: null }
    },
    async renameMeeting(eventId, name) {
      if (eventId === 'meeting-now') meetingName = name
      items = items.map((item) => (item.eventId === eventId ? { ...item, name } : item))
    },
    async nameSpeaker(_eventId, label, name) {
      await wait(100)
      change(label, { name: name.trim(), named: true, you: name === 'You', sample: null })
    },
    splitSpeaker: async (_eventId, label) =>
      change(label, { name: label, named: false, you: false, remembered: false }),
    forgetSpeaker: async (_eventId, label) => change(label, { remembered: false, sample: null }),
    async voiceSample() {
      // Half a second of a tone.
      const samples = new Int16Array(8_000).map((_, n) => Math.sin(n / 12) * 6_000)
      const header = new DataView(new ArrayBuffer(44))
      const text = (at: number, value: string) =>
        [...value].forEach((char, n) => header.setUint8(at + n, char.charCodeAt(0)))
      text(0, 'RIFF')
      header.setUint32(4, 36 + samples.byteLength, true)
      text(8, 'WAVEfmt ')
      header.setUint32(16, 16, true)
      header.setUint16(20, 1, true)
      header.setUint16(22, 1, true)
      header.setUint32(24, 16_000, true)
      header.setUint32(28, 32_000, true)
      header.setUint16(32, 2, true)
      header.setUint16(34, 16, true)
      text(36, 'data')
      header.setUint32(40, samples.byteLength, true)
      return new Blob([header, samples]).arrayBuffer()
    },
    remembering: async () => ({ ...remembering, ready: setup.speakers.ready }),
    async chooseRemembering(choice) {
      remembering = { ...remembering, choice }
      return remembering
    },
    async forgetVoices() {
      remembering = { ...remembering, voices: 0 }
      return remembering
    },
    catchUpMeetings: async () => ({ added: 0, problem: null }),
    indexWaitingMeetings: async () => ({ added: 0, problem: null }),
  }
}
