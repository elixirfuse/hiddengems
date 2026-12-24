import { Channel, invoke, isTauri } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { open } from '@tauri-apps/plugin-dialog'

export type Part = { ready: boolean; bytes: number }
export type PartName = 'search' | 'answers' | 'speech'
/** What can be downloaded. */
export type ModelName = PartName | 'speakers' | 'scans'
export type Setup = Record<Exclude<ModelName, 'scans'>, Part> & {
  /** Null where scanned pages cannot be searched. */
  scans: Part | null
  services: string[]
  speechService: string | null
  liveSearch: boolean
  dataDir: string
}
export type PartSettings = {
  place: 'here' | 'server' | 'other'
  baseUrl: string
  model: string
  /** The key itself never reaches the page. */
  hasKey: boolean
  /** The environment variable that decides this instead of the page. */
  fixedBy: string | null
}
export type Settings = Record<PartName, PartSettings> & { offline: boolean; file: string }
/** `key`: null keeps the saved one, empty deletes it. */
export type Server = { baseUrl: string; model: string; key: string | null }
export type Progress = { done: number; total: number }
export type Item = {
  id: string
  eventId: string | null
  name: string
  place: string | null
  at: number
  durationMs: number | null
  searchable: boolean
}
export type Match = {
  documentId: string
  ordinal: number
  text: string
  /** Set for a scanned page of a PDF, whose `text` is not for people. */
  scannedPage: number | null
}
export type Line = { startMs: number; text: string; speaker: string | null; hit: boolean }
/** A voice in a meeting. `label` names it in the calls that change it. */
export type Speaker = {
  label: string
  name: string
  you: boolean
  /** Someone gave the name; otherwise it is made up. */
  named: boolean
  /** Later meetings recognize the voice. */
  remembered: boolean
  talkMs: number
  /** Someone with a name who sounds alike. */
  maybe: string | null
  /** Set when there are a few seconds to listen to. */
  sample: string | null
}
/** Tell voices apart within a meeting, recognize them in the next one too, or neither. */
export type Remember = 'meeting' | 'remember' | 'off'
export type Remembering = {
  /** Empty until the user has decided. */
  choice: Remember | ''
  ready: boolean
  voices: number
  fixedBy: string | null
}
export type Opened =
  | {
      kind: 'file'
      exists: boolean
      passage: {
        before: string
        hit: string
        after: string
        cutBefore: boolean
        cutAfter: boolean
      }
    }
  | { kind: 'meeting'; lines: Line[]; speakers: Speaker[] }
/** The passages come once, before the first word: what the answer is written from. */
export type AnswerEvent = { type: 'passages'; matches: Match[] } | { type: 'text'; text: string }
export type Answer = { basis: 'library' | 'general' | 'none'; text: string }
export type ImportEvent =
  | { type: 'found'; total: number }
  | { type: 'file'; done: number; next: string | null }
export type ImportReport = {
  added: number
  unchanged: number
  ignored: number
  failed: { name: string; message: string }[]
  /** Added, but this many of their pages are scans that were not read. */
  partly: { name: string; pages: number }[]
  stopped: boolean
}
/** Long work that goes on in the app while the page is loaded again. */
export type Work = {
  adding: { done: number; total: number; name: string } | null
  /** What came of the last import, once `adding` is null. */
  added: ImportReport | null
  download: { part: ModelName; done: number; total: number } | null
  rebuilding: Progress | null
}
export type Notes = {
  /** As they were typed. */
  text: string
  /** By the answer model, from the transcript. Not `current` when the notes changed since. */
  completed: { text: string; current: boolean } | null
}
/** Bytes on the disk. */
export type Space = {
  models: { part: ModelName; bytes: number }[]
  library: number
  /** What the library file holds for nothing. Zero when that is little. */
  unused: number
}
/** What someone chose in the small search window: a passage to open, or else a question. */
export type Handed = { query: string; match: Match | null }
export type Recording = {
  eventId: string
  name: string
  elapsedMs: number
  paused: boolean
  level: number
  blocked: boolean
  /** What the computer plays may still be recorded. */
  microphoneLost: boolean
  /** The other people on a call. Quiet: nothing heard so far. Off: not recorded. */
  system: 'on' | 'quiet' | 'off'
  ended: boolean
  /** It ended because it could not be saved, not because of the microphone. */
  failed: boolean
  /** Why what is said has no text right now. It is still recorded. */
  unwritten: Failure | null
  lines: Line[]
}
/** A folder to offer. Nothing in it was opened to find it. */
export type Suggestion = {
  kind: 'documents' | 'desktop' | 'downloads'
  path: string
  shown: string
}
export type Folder = {
  path: string
  shown: string
  /** `waiting`: not checked since the app started. */
  state: 'waiting' | 'ready' | 'missing' | 'notAllowed'
  /** Its documents in the library. */
  documents: number
  unreadable: number
  tooLarge: number
  onlineOnly: number
}
export type FolderStatus = {
  folders: Folder[]
  checking: boolean
  /** Files still to be read. */
  left: number
  problem: Failure | null
  /** The system does not report every change, so some show up later. */
  delayed: boolean
}
/** What stays out of the library: one place, or every file and folder with such a name. */
export type IgnoreRule = { kind: 'path' | 'pattern'; rule: string }
export type Ignored = IgnoreRule & { shown: string }
export type Ignoring = {
  /** This many leave the library. */
  documents: number
  accepted: IgnoreRule[]
  refused: { name: string; message: string }[]
}
export type Drag = { over: boolean; dropped?: string[] }
export type Failure = { kind: string; message: string }

export interface Backend {
  setup(): Promise<Setup>
  download(part: ModelName, on: (p: Progress) => void): Promise<void>
  stopDownload(): Promise<void>
  settings(): Promise<Settings>
  /** Empty when the server does not say. */
  serverModels(part: PartName, server: Server): Promise<string[]>
  /** Tries the server first. Null chooses this computer. */
  saveSettings(part: PartName, server: Server | null): Promise<Settings>
  /** Moves the index to the search model in use. False when `stopImport` stopped it. */
  rebuildSearch(on: (p: Progress) => void): Promise<boolean>
  library(): Promise<Item[]>
  /** Opens at the passage `wanted` and highlights `marks`, the sentences in it that matter. */
  openItem(
    id: string,
    eventId: string | null,
    wanted: string | null,
    marks: string[],
  ): Promise<Opened>
  openOriginal(id: string, inFolder: boolean): Promise<void>
  removeItem(id: string, eventId: string | null): Promise<void>
  /** The pages of a PDF that are scans which nothing has read. Reads the whole file again. */
  unreadPages(id: string): Promise<number[]>
  /** `language` is a code. False when the document is in this language already. */
  translate(id: string, language: string, on: (text: string) => void): Promise<boolean>
  /** Stops a translation, and notes that are being completed. */
  stopWriting(): Promise<void>
  meetingNotes(eventId: string): Promise<Notes | null>
  saveNotes(eventId: string, text: string): Promise<void>
  completeNotes(eventId: string, on: (text: string) => void): Promise<Notes>
  space(): Promise<Space>
  deletePart(part: ModelName): Promise<Space>
  freeSpace(): Promise<Space>
  work(): Promise<Work>
  onHanded(on: (handed: Handed) => void): void
  /** Shows it in the main window and closes the small one. */
  handOver(handed: Handed): Promise<void>
  closeQuick(): Promise<void>
  /** Looks in all documents when `documents` is empty. */
  search(query: string, documents: string[]): Promise<Match[]>
  ask(
    question: string,
    history: { question: string; answer: string }[],
    /** English name of the language to answer in. Null leaves it to the model. */
    language: string | null,
    /** Only these are read. Empty for all. */
    documents: string[],
    on: (event: AnswerEvent) => void,
  ): Promise<Answer>
  stopAnswer(): Promise<void>
  choose(folder: boolean): Promise<string[]>
  addPaths(paths: string[], on: (event: ImportEvent) => void): Promise<ImportReport>
  stopImport(): Promise<void>
  onDrag(on: (drag: Drag) => void): void
  suggestedFolders(): Promise<Suggestion[]>
  folders(): Promise<FolderStatus>
  /** Returns the folders that cannot be watched. */
  watchFolders(paths: string[]): Promise<{ name: string; message: string }[]>
  unwatchFolder(path: string, removeDocuments: boolean): Promise<void>
  checkFolders(): Promise<void>
  ignored(): Promise<Ignored[]>
  /** What `ignore` would do. */
  ignorePreview(rules: IgnoreRule[]): Promise<Ignoring>
  ignore(rules: IgnoreRule[]): Promise<Ignoring>
  stopIgnoring(rule: IgnoreRule): Promise<void>
  /** Where macOS lets someone allow a folder. */
  openFolderPermissions(): Promise<void>
  /** Something about the folders changed; with true, also the documents in the library. */
  onFolders(on: (libraryChanged: boolean) => void): void
  startMeeting(name: string): Promise<void>
  recording(): Promise<Recording | null>
  pauseMeeting(paused: boolean): Promise<void>
  stopMeeting(): Promise<{ eventId: string; problem: Failure | null } | null>
  renameMeeting(eventId: string, name: string): Promise<void>
  /** The name is used in every meeting of that voice. `You` is the user. */
  nameSpeaker(eventId: string, speaker: string, name: string): Promise<void>
  /** In this meeting it is someone else. */
  splitSpeaker(eventId: string, speaker: string): Promise<void>
  /** Erases the fingerprint; names stay. */
  forgetSpeaker(eventId: string, speaker: string): Promise<void>
  /** A few seconds of a voice, as WAV. */
  voiceSample(id: string): Promise<ArrayBuffer>
  remembering(): Promise<Remembering>
  chooseRemembering(choice: Remember): Promise<Remembering>
  forgetVoices(): Promise<Remembering>
  /** Also works out who spoke. `problem` is the first one; the other meetings were still tried. */
  /** Adds missing words, and who spoke. */
  catchUpMeetings(): Promise<{ added: number; problem: Failure | null }>
  /** Waits for a running import. */
  indexWaitingMeetings(): Promise<{ added: number; problem: Failure | null }>
}

/** Commands reject with `{kind, message}`; anything else is a bug worth reading. */
export function failure(error: unknown): Failure {
  if (typeof error === 'object' && error && 'kind' in error && 'message' in error) {
    return error as Failure
  }
  return { kind: 'other', message: error instanceof Error ? error.message : String(error) }
}

function channel<T>(on: (message: T) => void): Channel<T> {
  const channel = new Channel<T>()
  channel.onmessage = on
  return channel
}

const app: Backend = {
  setup: () => invoke('setup_status'),
  download: (part, on) => invoke('download_part', { part, onProgress: channel(on) }),
  stopDownload: () => invoke('stop_download'),
  settings: () => invoke('settings'),
  serverModels: (part, server) => invoke('server_models', { part, server }),
  saveSettings: (part, server) => invoke('save_settings', { part, server }),
  rebuildSearch: (on) => invoke('rebuild_search', { onProgress: channel(on) }),
  library: () => invoke('library'),
  openItem: (id, eventId, wanted, marks) =>
    invoke('open_item', { id, eventId, wanted, marks }),
  openOriginal: (id, inFolder) => invoke('open_original', { id, inFolder }),
  removeItem: (id, eventId) => invoke('remove_item', { id, eventId }),
  unreadPages: (id) => invoke('unread_pages', { id }),
  translate: async (id, language, on) =>
    (await invoke('translate_item', { id, language, onText: channel(on) })) === 'yes',
  stopWriting: () => invoke('stop_writing'),
  meetingNotes: (eventId) => invoke('meeting_notes', { eventId }),
  saveNotes: (eventId, text) => invoke('save_notes', { eventId, text }),
  completeNotes: (eventId, on) => invoke('complete_notes', { eventId, onText: channel(on) }),
  space: () => invoke('space'),
  deletePart: (part) => invoke('delete_part', { part }),
  freeSpace: () => invoke('free_space'),
  work: () => invoke('work'),
  onHanded(on) {
    void listen<Handed>('handed', ({ payload }) => on(payload))
  },
  handOver: (handed) => invoke('hand_over', { handed }),
  closeQuick: () => invoke('close_quick'),
  search: (query, documents) => invoke('search', { query, documents }),
  ask: (question, history, language, documents, on) =>
    invoke('ask', { question, history, language, documents, onEvent: channel(on) }),
  stopAnswer: () => invoke('stop_answer'),
  async choose(folder) {
    const chosen = await open({ multiple: true, directory: folder })
    return typeof chosen === 'string' ? [chosen] : (chosen ?? [])
  },
  addPaths: (paths, on) => invoke('add_paths', { paths, onEvent: channel(on) }),
  stopImport: () => invoke('stop_import'),
  onDrag(on) {
    void getCurrentWebview().onDragDropEvent(({ payload }) => {
      if (payload.type === 'drop') on({ over: false, dropped: payload.paths })
      else on({ over: payload.type !== 'leave' })
    })
  },
  suggestedFolders: () => invoke('suggested_folders'),
  folders: () => invoke('folders'),
  watchFolders: (paths) => invoke('watch_folders', { paths }),
  unwatchFolder: (path, removeDocuments) => invoke('unwatch_folder', { path, removeDocuments }),
  checkFolders: () => invoke('check_folders'),
  ignored: () => invoke('ignored'),
  ignorePreview: (rules) => invoke('ignore_preview', { rules }),
  ignore: (rules) => invoke('ignore', { rules }),
  stopIgnoring: ({ kind, rule }) => invoke('stop_ignoring', { rule: { kind, rule } }),
  openFolderPermissions: () => invoke('open_folder_permissions'),
  onFolders(on) {
    void listen<boolean>('folders', ({ payload }) => on(payload))
  },
  startMeeting: (name) => invoke('start_meeting', { name }),
  recording: () => invoke('recording'),
  pauseMeeting: (paused) => invoke('pause_meeting', { paused }),
  stopMeeting: () => invoke('stop_meeting'),
  renameMeeting: (eventId, name) => invoke('rename_meeting', { eventId, name }),
  nameSpeaker: (eventId, speaker, name) => invoke('name_speaker', { eventId, speaker, name }),
  splitSpeaker: (eventId, speaker) => invoke('split_speaker', { eventId, speaker }),
  forgetSpeaker: (eventId, speaker) => invoke('forget_speaker', { eventId, speaker }),
  voiceSample: (id) => invoke('voice_sample', { id }),
  remembering: () => invoke('remembering'),
  chooseRemembering: (choice) => invoke('choose_remembering', { choice }),
  forgetVoices: () => invoke('forget_voices'),
  catchUpMeetings: () => invoke('catch_up_meetings'),
  indexWaitingMeetings: () => invoke('index_waiting_meetings'),
}

/** In a plain browser during development there is no app behind the page, so sample data
 *  stands in. Production builds drop that branch and its module. */
export async function connect(): Promise<Backend> {
  if (import.meta.env.DEV && !isTauri()) return (await import('../dev/sample')).sample()
  return app
}
