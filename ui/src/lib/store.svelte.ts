import type {
  Answer,
  Backend,
  Drag,
  Failure,
  Handed,
  ImportReport,
  Item,
  Match,
  ModelName,
  Opened,
  PartName,
  Progress,
  Recording,
  Remember,
  Remembering,
  Server,
  Settings,
  Setup,
  Space,
  Work,
} from './backend'
import { failure } from './backend'
import { Folders } from './folders.svelte'
import { citedIds, plain } from './answer'
import { answerLanguage } from './language.svelte'
import { MeetingNotes } from './meeting-notes.svelte'
import { kept, keep } from './session'
import { Translation } from './translation.svelte'
import { support } from './words'

export type Turn = {
  question: string
  text: string
  basis: Answer['basis'] | null
  streaming: boolean
  matches: Match[]
  /** The names of the only documents that were read, or empty. */
  only: string[]
  error: Failure | null
}
export type Sheet = {
  item: Item
  /** The scanned page that was found. */
  page: number | null
  /** Pages of a PDF that are scans which nothing has read. */
  unread: number[]
  opened: Opened | null
  error: Failure | null
}
export type View = 'All' | 'Files' | 'Meetings'
type Download = { part: ModelName; done: number; total: number }

const TYPING_PAUSE_MS = 160
const FOLLOW_MS = 2000
const REMEMBERED_TURNS = 3
const PROGRESS_MS = 500

export class Store {
  setup = $state<Setup | null>(null)
  items = $state.raw<Item[]>([])
  loaded = $state(false)
  /** Something that stops the whole app, such as a broken settings file. */
  broken = $state<Failure | null>(null)
  /** Something that went wrong with the last thing done outside an answer. */
  notice = $state<Failure | null>(null)

  page = $state<'search' | 'library' | 'settings'>('search')
  /** What the library page lists. */
  view = $state<View>('All')
  query = $state('')
  matches = $state.raw<Match[]>([])
  searched = $state('')
  searchError = $state<Failure | null>(null)
  turns = $state<Turn[]>([])
  shown = $state<number | null>(null)
  /** Questions and searches are only about these. Empty for the whole library. */
  scope = $state.raw<Item[]>([])

  sheet = $state<Sheet | null>(null)

  adding = $state<{ done: number; total: number | null; name: string } | null>(null)
  added = $state<ImportReport | null>(null)
  dragging = $state(false)

  download = $state<Download | null>(null)
  downloadError = $state<(Failure & { part: ModelName }) | null>(null)

  settings = $state.raw<Settings | null>(null)
  /** The index is from another search model, so nothing can be found until it is rebuilt. */
  otherModel = $state(false)
  space = $state.raw<Space | null>(null)
  /** Models are being deleted, or the library file made smaller. */
  freeing = $state(false)
  rebuilding = $state<Progress | null>(null)

  recording = $state.raw<Recording | null>(null)
  watching = $state(false)
  recordingBusy = $state<'starting' | 'saving' | null>(null)
  wantsSpeech = $state(false)
  /** The meeting whose speakers are being worked out. */
  listening = $state<string | null>(null)
  remembering = $state.raw<Remembering | null>(null)

  byId = $derived(new Map(this.items.map((item) => [item.id, item])))
  turn = $derived(this.shown === null ? null : (this.turns[this.shown] ?? null))
  cited = $derived(this.turn ? citedIds(this.turn.text).filter((id) => this.byId.has(id)) : [])
  ready = $derived(!!this.setup?.search.ready && this.items.length > 0)
  /** Nothing asked and nothing to read: only the field. */
  home = $derived(
    this.ready && this.page === 'search' && !this.watching && !this.turn && !this.query.trim(),
  )

  readonly folders: Folders
  readonly translation: Translation

  #backend: Backend
  #typing: ReturnType<typeof setTimeout> | undefined
  #search = 0
  #open = 0
  /** The `#open` that shows an answer's source, as opposed to one picked from a list. */
  #source = -1
  #settingsReq = 0
  #refresh = 0
  #newest: Promise<void> = Promise.resolve()
  #removing = new Set<string>()
  #notes: MeetingNotes | null = null
  #watchTimer: ReturnType<typeof setInterval> | undefined

  constructor(backend: Backend) {
    this.#backend = backend
    this.folders = new Folders(
      backend,
      (error) => this.#tell(error),
      () => this.refresh(),
    )
    this.translation = new Translation(backend)
  }

  async start() {
    try {
      this.setup = await this.#backend.setup()
      await this.refresh()
    } catch (error) {
      this.broken = failure(error)
      return
    } finally {
      this.loaded = true
    }
    this.#restore()
    this.#backend.onDrag((drag) => this.#drag(drag))
    this.#backend.onHanded((handed) => this.#take(handed))
    void this.#resume()
    void this.folders.start()
    // The page can be reloaded while the app keeps recording.
    try {
      this.recording = await this.#backend.recording()
      if (this.recording) this.#watch()
    } catch (error) {
      this.#tell(error)
    }
    void this.#indexWaiting()
  }

  /** The questions from before the page was loaded again. */
  #restore() {
    const { turns, shown } = kept()
    if (!turns.length) return
    // Its answer goes on in the app, but nobody receives it anymore.
    if (turns.some((turn) => turn.streaming)) this.stop()
    this.turns = turns.map((turn) =>
      turn.streaming
        ? { ...turn, streaming: false, error: { kind: 'stopped', message: 'Stopped.' } }
        : turn,
    )
    if (shown !== null && this.turns[shown]) this.show(shown)
  }

  #keep() {
    keep({ turns: this.turns, shown: this.shown })
  }

  /** Shows long work that began before the page was loaded again, until it ends. */
  async #resume() {
    try {
      let now: Work = await this.#backend.work()
      const [adding, download, rebuilding] = [!!now.adding, !!now.download, !!now.rebuilding]
      while (now.adding || now.download || now.rebuilding) {
        if (adding) this.adding = now.adding
        if (download) this.download = now.download
        if (rebuilding) this.rebuilding = now.rebuilding
        await new Promise((resolve) => setTimeout(resolve, PROGRESS_MS))
        now = await this.#backend.work()
      }
      if (adding) [this.adding, this.added] = [null, now.added]
      if (download) this.download = null
      if (rebuilding) this.rebuilding = null
      if (!adding && !download && !rebuilding) return
      this.setup = await this.#backend.setup()
      await this.refresh()
      void this.#indexWaiting()
    } catch (error) {
      ;[this.adding, this.download, this.rebuilding] = [null, null, null]
      this.#tell(error)
    }
  }

  /** From the small search window. */
  #take({ query, match }: Handed) {
    this.page = 'search'
    this.scope = []
    if (!match) return void this.ask(query)
    this.typed(query)
    this.openMatch(match, query)
  }

  /** When this is done, `items` holds what was in the library when it was called, or later. */
  refresh(): Promise<void> {
    this.#newest = this.#readLibrary(++this.#refresh)
    return this.#newest
  }

  async #readLibrary(refresh: number) {
    const items = await this.#backend.library()
    // Out of date by now. The one after it began later, so its list has the same changes.
    if (refresh !== this.#refresh) return this.#newest
    this.items = items
    if (!this.items.length) this.otherModel = false
    // Also what another program or a folder took out.
    if (this.scope.some((item) => !this.byId.has(item.id))) {
      this.#limit(this.scope.filter((item) => this.byId.has(item.id)))
    }
  }

  /** Is done when the speakers are known. Indexing can wait for a long import after that. */
  async #indexWaiting() {
    await this.#addToMeetings(() => this.#backend.catchUpMeetings())
    void this.#addToMeetings(() => this.#backend.indexWaitingMeetings())
  }

  async #addToMeetings(work: Backend['indexWaitingMeetings']) {
    try {
      const { added, problem } = await work()
      if (added) {
        await this.refresh()
        await this.#reopen()
      }
      if (problem) this.#tell(problem)
    } catch (error) {
      this.#tell(error)
    }
  }

  /** Shows an open meeting as it is now, where it is. */
  async #reopen() {
    const [open, item] = [this.#open, this.sheet?.item]
    if (!item?.eventId || this.sheet?.opened?.kind !== 'meeting') return
    const hits = this.sheet.opened.lines.filter((line) => line.hit).map((line) => line.text)
    const wanted = hits.join('\n') || null
    const opened = await this.#backend.openItem(item.id, item.eventId, wanted, hits)
    if (open !== this.#open || !this.sheet) return
    this.sheet.item = this.items.find((other) => other.eventId === item.eventId) ?? item
    this.sheet.opened = opened
  }

  // Speakers

  /** Returns whether it was done. The open meeting shows the result at once; the index
   *  follows. */
  async #changeSpeaker(change: (eventId: string) => Promise<void>): Promise<boolean> {
    const eventId = this.sheet?.item.eventId
    if (!eventId) return false
    try {
      await change(eventId)
      await this.#reopen()
      void this.#indexWaiting()
      return true
    } catch (error) {
      if (this.sheet?.item.eventId === eventId) this.sheet.error = failure(error)
      return false
    }
  }

  nameSpeaker(speaker: string, name: string): Promise<boolean> {
    return this.#changeSpeaker((eventId) => this.#backend.nameSpeaker(eventId, speaker, name))
  }

  splitSpeaker(speaker: string): Promise<boolean> {
    return this.#changeSpeaker((eventId) => this.#backend.splitSpeaker(eventId, speaker))
  }

  forgetSpeaker(speaker: string): Promise<boolean> {
    return this.#changeSpeaker((eventId) => this.#backend.forgetSpeaker(eventId, speaker))
  }

  async voiceSample(id: string): Promise<ArrayBuffer | null> {
    try {
      return await this.#backend.voiceSample(id)
    } catch (error) {
      if (this.sheet) this.sheet.error = failure(error)
      return null
    }
  }

  async readRemembering() {
    await this.#remember(() => this.#backend.remembering())
  }

  async chooseRemembering(choice: Remember) {
    await this.#remember(() => this.#backend.chooseRemembering(choice))
  }

  async forgetVoices() {
    await this.#remember(() => this.#backend.forgetVoices())
  }

  async #remember(change: () => Promise<Remembering>) {
    try {
      this.remembering = await change()
    } catch (error) {
      this.#tell(error)
    }
  }

  /** Says it above the page. The wrong search model has a notice of its own there. */
  #tell(error: unknown) {
    const problem = this.#seen(error)
    if (problem.kind !== 'other_model') this.notice = problem
  }

  #seen(error: unknown): Failure {
    const problem = failure(error)
    if (problem.kind === 'other_model') this.otherModel = true
    return problem
  }

  // Asking

  inScope(item: Item): boolean {
    return this.scope.some(({ id }) => id === item.id)
  }

  /** Adds a document to those that questions are about, or takes it out. */
  toggleScope(item: Item) {
    const others = this.scope.filter(({ id }) => id !== item.id)
    this.#limit(others.length < this.scope.length ? others : [...others, item])
    this.page = 'search'
  }

  clearScope() {
    this.#limit([])
  }

  #limit(scope: Item[]) {
    this.scope = scope
    // What is listed came from other documents.
    this.searched = ''
    this.matches = []
    if (this.shown === null && this.query.trim()) this.typed(this.query)
  }

  typed(value: string) {
    this.query = value
    clearTimeout(this.#typing)
    const query = value.trim()
    if (!query) {
      this.#search++
      this.matches = []
      this.searched = ''
      this.searchError = null
      // An answer still being written stays: clearing the field is not Stop.
      if (!this.turn?.streaming) this.shown = null
      this.#leaveSource()
      return
    }
    this.watching = false
    // Typing something new leaves the answer for its matches.
    if (this.turn && !this.turn.streaming && query !== this.turn.question) this.shown = null
    if (this.setup?.liveSearch) {
      this.#typing = setTimeout(() => void this.#find(query), TYPING_PAUSE_MS)
    }
  }

  async #find(query: string): Promise<Match[]> {
    const search = ++this.#search
    try {
      const matches = await this.#backend.search(query, this.scope.map(({ id }) => id))
      if (search !== this.#search) return matches
      this.matches = matches
      this.searched = query
      this.searchError = null
      return matches
    } catch (error) {
      if (search === this.#search) {
        this.matches = []
        this.searchError = this.#seen(error)
      }
      return []
    }
  }

  async ask(requested?: string) {
    const question = (requested ?? this.query).trim()
    if (!question || !this.ready || this.turns.some((turn) => turn.streaming)) return
    this.query = question
    clearTimeout(this.#typing)
    this.watching = false
    this.#leaveSource()
    // Asking the same thing again replaces what is on screen instead of listing it twice.
    if (this.turn?.question === question) this.turns.splice(this.shown!, 1)
    const history = this.turns
      .filter((turn) => turn.text && !turn.error)
      .slice(-REMEMBERED_TURNS)
      .map((turn) => ({ question: turn.question, answer: plain(turn.text) }))
    const scope = this.scope
    this.turns.push({
      question,
      text: '',
      basis: null,
      streaming: true,
      matches: this.searched === question ? this.matches : [],
      only: scope.map(({ name }) => name),
      error: null,
    })
    this.shown = this.turns.length - 1
    const turn = this.turns[this.shown]!
    let brought = false
    this.#keep()
    try {
      const language = answerLanguage.for(question)
      const documents = scope.map(({ id }) => id)
      const answer = await this.#backend.ask(question, history, language, documents, (event) => {
        if (!turn.streaming) return
        if (event.type === 'text') turn.text += event.text
        else {
          brought = true
          turn.matches = event.matches
        }
      })
      turn.text = answer.text
      turn.basis = answer.basis
    } catch (error) {
      turn.error = this.#seen(error)
    } finally {
      turn.streaming = false
    }
    // Without an answer model there is still something to read.
    if (!brought && this.searched !== question) turn.matches = await this.#find(question)
    this.#keep()
  }

  stop() {
    void this.#backend.stopAnswer()
  }

  show(index: number) {
    if (index !== this.shown) this.#leaveSource()
    this.shown = index
    this.query = this.turns[index]!.question
    this.watching = false
    this.#keep()
  }

  /** Opens a cited document at the words that support `claim`. */
  openSource(turn: Turn, id: string, claim: string) {
    const matches = turn.matches.filter((match) => match.documentId === id)
    const found = matches.filter((match) => !match.scannedPage).map((match) => match.text)
    if (!found.length && matches[0]) return this.openMatch(matches[0], claim)
    const { passage, marks } = support(found, claim) ?? { passage: null, marks: [] }
    void this.open(id, passage, marks)
    this.#source = this.#open
  }

  /** One answer's highlighted source next to another answer looks like its proof. */
  #leaveSource() {
    if (this.#source === this.#open) this.close()
  }

  // The passage sheet

  /** Opens what a search found, at the words that `query` is about. */
  openMatch({ documentId, text, scannedPage }: Match, query: string) {
    if (scannedPage) void this.open(documentId, null, [], scannedPage)
    else void this.open(documentId, text, support([text], query)?.marks)
  }

  /** Without a passage it opens at the top. */
  async open(
    id: string,
    wanted: string | null = null,
    marks: string[] = [],
    page: number | null = null,
  ) {
    const item = this.byId.get(id)
    if (!item) return
    const open = ++this.#open
    if (this.translation.of !== id) this.translation.close()
    this.sheet = { item, page, unread: [], opened: null, error: null }
    try {
      const opened = await this.#backend.openItem(item.id, item.eventId, wanted, marks)
      if (open === this.#open && this.sheet) this.sheet.opened = opened
    } catch (error) {
      if (open === this.#open && this.sheet) this.sheet.error = failure(error)
      return
    }
    if (item.eventId || !item.searchable || !/\.pdf$/i.test(item.name)) return
    // Only a hint, so a file that cannot be read again is no problem to report.
    const unread = await this.#backend.unreadPages(id).catch(() => [])
    if (open === this.#open && this.sheet) this.sheet.unread = unread
  }

  /** The notes of a meeting, which can be open beside its recording and in the panel. */
  notesOf(eventId: string): MeetingNotes {
    if (this.#notes?.eventId !== eventId) {
      this.#notes = new MeetingNotes(this.#backend, eventId)
      void this.#notes.read()
    }
    return this.#notes
  }

  close() {
    this.#open++
    this.translation.close()
    this.sheet = null
  }

  async openOriginal(inFolder: boolean) {
    const item = this.sheet?.item
    if (!item) return
    try {
      await this.#backend.openOriginal(item.id, inFolder)
    } catch (error) {
      if (this.sheet?.item.id === item.id) this.sheet.error = failure(error)
    }
  }

  async remove(item: Item) {
    if (this.#removing.has(item.id)) return
    this.#removing.add(item.id)
    try {
      await this.#backend.removeItem(item.id, item.eventId)
      if (this.sheet?.item.id === item.id) this.close()
      this.matches = this.matches.filter((match) => match.documentId !== item.id)
    } catch (error) {
      if (this.sheet?.item.id === item.id) this.sheet.error = failure(error)
      else this.#tell(error)
      return
    } finally {
      this.#removing.delete(item.id)
    }
    try {
      await this.refresh()
    } catch (error) {
      this.#tell(error)
    }
  }

  async rename(eventId: string, name: string): Promise<boolean> {
    try {
      await this.#backend.renameMeeting(eventId, name)
      await this.refresh()
      const item = this.items.find((item) => item.eventId === eventId)
      if (item && this.sheet?.item.eventId === eventId) this.sheet.item = item
      return true
    } catch (error) {
      if (this.sheet?.item.eventId === eventId) this.sheet.error = failure(error)
      else this.notice = failure(error)
      return false
    }
  }

  // Adding files

  /** What someone picks in the system's own window. */
  async pick(folder: boolean): Promise<string[]> {
    try {
      return await this.#backend.choose(folder)
    } catch (error) {
      this.#tell(error)
      return []
    }
  }

  /** Files are read once. A folder is followed from then on. */
  async choose(folder: boolean) {
    const paths = await this.pick(folder)
    if (folder) await this.folders.watch(paths)
    else if (paths.length) await this.add(paths)
  }

  async add(paths: string[]) {
    if (this.rebuilding) return
    if (this.adding) {
      this.notice = {
        kind: 'busy',
        message: 'Wait until these files have been read, then add the others again.',
      }
      return
    }
    this.adding = { done: 0, total: null, name: '' }
    this.added = null
    this.notice = null
    const unfollow = this.#followAdding()
    try {
      this.added = await this.#backend.addPaths(paths, (event) => {
        if (!this.adding) return
        if (event.type === 'found') this.adding.total = event.total
        else {
          this.adding.done = event.done
          this.adding.name = event.next ?? ''
        }
      })
    } catch (error) {
      this.#tell(error)
    } finally {
      unfollow()
      this.adding = null
      await this.refresh().catch((error) => this.#tell(error))
    }
    if (this.query.trim() && this.shown === null) void this.#find(this.query.trim())
  }

  /**
   * Shows new rows while a large folder is still being read. Listing the library can take
   * seconds when it holds large files, so it happens only after another file is done, one at
   * a time, and takes up a twentieth of the time at most.
   */
  #followAdding(): () => void {
    let timer: ReturnType<typeof setTimeout>
    let shown = 0
    let stopped = false
    const look = async () => {
      const done = this.adding?.done ?? 0
      let took = 0
      if (done !== shown) {
        const begun = performance.now()
        await this.refresh().catch(() => {})
        took = performance.now() - begun
        shown = done
      }
      if (!stopped) timer = setTimeout(look, Math.max(FOLLOW_MS, took * 20))
    }
    timer = setTimeout(look, FOLLOW_MS)
    return () => {
      stopped = true
      clearTimeout(timer)
    }
  }

  stopAdding() {
    void this.#backend.stopImport()
  }

  #drag({ over, dropped }: Drag) {
    this.dragging = over
    if (!dropped?.length) return
    if (this.rebuilding) {
      this.notice = {
        kind: 'busy',
        message: 'Wait until search finishes updating before adding files.',
      }
      return
    }
    if (this.setup?.search.ready) void this.add(dropped)
    else {
      this.notice = {
        kind: 'needs_search',
        message: 'Get the search model first, then add these files again.',
      }
    }
  }

  // Models

  async get(part: ModelName) {
    if (this.download) return
    this.download = { part, done: 0, total: this.setup?.[part]?.bytes ?? 0 }
    this.downloadError = null
    try {
      await this.#backend.download(part, (progress) => {
        if (this.download) Object.assign(this.download, progress)
      })
    } catch (error) {
      const problem = failure(error)
      if (problem.kind !== 'stopped') this.downloadError = { ...problem, part }
    } finally {
      this.download = null
      try {
        this.setup = await this.#backend.setup()
      } catch (error) {
        this.#tell(error)
      }
    }
    if (part === 'search' && this.setup?.search.ready) {
      if (this.otherModel) void this.rebuild()
      else void this.#indexWaiting()
    }
    if (part === 'speech' && this.setup?.speech.ready && this.wantsSpeech) {
      this.wantsSpeech = false
    }
  }

  pauseDownload() {
    void this.#backend.stopDownload()
  }

  // Space on the disk

  async deletePart(part: ModelName) {
    if (this.freeing) return
    this.freeing = true
    await this.#changeSpace(() => this.#backend.deletePart(part))
    this.freeing = false
    this.setup = await this.#backend.setup().catch(() => this.setup)
  }

  async freeSpace() {
    if (this.freeing) return
    this.freeing = true
    await this.#changeSpace(() => this.#backend.freeSpace())
    this.freeing = false
  }

  async #changeSpace(change: () => Promise<Space>) {
    try {
      this.space = await change()
    } catch (error) {
      this.#tell(error)
    }
  }

  // Settings

  async openSettings() {
    if (this.page === 'settings' && this.settings) return
    this.page = 'settings'
    this.watching = false
    this.close()
    const req = ++this.#settingsReq
    this.settings = null
    void this.readRemembering()
    void this.#changeSpace(() => this.#backend.space())
    try {
      const loaded = await this.#backend.settings()
      if (req === this.#settingsReq && this.page === 'settings') this.settings = loaded
    } catch (error) {
      if (req === this.#settingsReq) this.#tell(error)
    }
  }

  serverModels(part: PartName, server: Server): Promise<string[]> {
    return this.#backend.serverModels(part, server).catch(() => [])
  }

  /** Returns what went wrong. */
  async saveSettings(part: PartName, server: Server | null): Promise<Failure | null> {
    try {
      const saved = await this.#backend.saveSettings(part, server)
      if (this.settings) {
        const next: Settings = { ...this.settings, offline: saved.offline, file: saved.file }
        for (const name of ['search', 'answers', 'speech'] as const) {
          next[name] =
            name === part
              ? saved[name]
              : { ...next[name], hasKey: saved[name].hasKey, fixedBy: saved[name].fixedBy }
        }
        this.settings = next
      } else {
        this.settings = saved
      }
      this.setup = await this.#backend.setup()
    } catch (error) {
      return failure(error)
    }
    if (part === 'search') {
      // Matches of the old model could not be told from those of the new one.
      this.searched = ''
      this.matches = []
      this.searchError = null
      if (this.setup.search.ready) void this.rebuild()
      else if (this.items.length) this.otherModel = true
    }
    return null
  }

  async rebuild() {
    if (this.rebuilding || !this.items.length) return
    this.rebuilding = { done: 0, total: 0 }
    this.otherModel = false
    try {
      const finished = await this.#backend.rebuildSearch((progress) => {
        if (this.rebuilding) Object.assign(this.rebuilding, progress)
      })
      if (finished) void this.#indexWaiting()
      else this.otherModel = true
    } catch (error) {
      this.otherModel = true
      this.#tell(error)
    } finally {
      this.rebuilding = null
    }
  }

  // Recording

  async record() {
    const elsewhere = this.page !== 'search'
    this.page = 'search'
    // While there is something to show, the button switches to it and back.
    if (this.recording || (this.wantsSpeech && this.watching)) {
      this.watching = elsewhere || !this.watching
      return
    }
    if (this.recordingBusy) return
    this.notice = null
    if (!this.setup?.speech.ready) {
      this.wantsSpeech = true
      this.watching = true
      return
    }
    this.recordingBusy = 'starting'
    const day = new Date().toLocaleDateString(undefined, { day: 'numeric', month: 'long' })
    try {
      await this.#backend.startMeeting(`Meeting, ${day}`)
      this.recording = await this.#backend.recording()
      this.watching = true
      this.#watch()
    } catch (error) {
      this.notice = failure(error)
    } finally {
      this.recordingBusy = null
    }
  }

  #stopWatching() {
    if (this.#watchTimer !== undefined) {
      clearInterval(this.#watchTimer)
      this.#watchTimer = undefined
    }
  }

  #watch() {
    this.#stopWatching()
    void this.readRemembering()
    let busy = false
    const timer = setInterval(async () => {
      if (busy || timer !== this.#watchTimer) return
      busy = true
      try {
        const recording = await this.#backend.recording()
        if (timer !== this.#watchTimer || this.recordingBusy === 'saving') return
        this.recording = recording
        if (!recording) this.#stopWatching()
      } catch (error) {
        if (timer === this.#watchTimer) {
          this.notice = failure(error)
          this.#stopWatching()
        }
      } finally {
        busy = false
      }
      if (timer === this.#watchTimer && !this.recording) this.#stopWatching()
    }, 200)
    this.#watchTimer = timer
  }

  async pause(paused: boolean) {
    if (this.recordingBusy) return
    try {
      await this.#backend.pauseMeeting(paused)
      this.recording = await this.#backend.recording()
    } catch (error) {
      this.#tell(error)
    }
  }

  async stopRecording() {
    if (this.recordingBusy) return
    this.#stopWatching()
    this.recordingBusy = 'saving'
    try {
      const finished = await this.#backend.stopMeeting()
      this.watching = false
      if (finished?.problem) this.#tell(finished.problem)
      await this.refresh()
      const saved = this.items.find((item) => item.eventId === finished?.eventId)
      if (saved) void this.open(saved.id)
      if (finished && this.setup?.speakers.ready) {
        this.listening = finished.eventId
        void this.#indexWaiting().finally(() => (this.listening = null))
      }
    } catch (error) {
      this.notice = failure(error)
      // What was said until then is stored, and has to be found in the list.
      await this.refresh().catch(() => {})
    } finally {
      this.recording = null
      this.recordingBusy = null
    }
  }

  renameRecording(name: string): Promise<boolean> {
    if (this.recording && name.trim()) return this.rename(this.recording.eventId, name)
    return Promise.resolve(false)
  }
}
