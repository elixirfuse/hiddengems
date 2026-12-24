// The folders the library follows: which there are, how they are doing, and how to change that.

import type {
  Backend,
  Failure,
  Folder,
  FolderStatus,
  Ignored,
  IgnoreRule,
  Ignoring,
  Suggestion,
} from './backend'

/** While files are read the library changes every few seconds, and listing it takes time. */
const PAUSE_MS = 2000

export class Folders {
  status = $state.raw<FolderStatus | null>(null)
  suggested = $state.raw<Suggestion[]>([])
  busy = $state(false)
  ignored = $state.raw<Ignored[]>([])
  /** Waits for a yes, because documents leave the library. */
  toIgnore = $state.raw<Ignoring | null>(null)

  list = $derived<Folder[]>(this.status?.folders ?? [])
  /** Something is being done, or will be. */
  working = $derived(!!this.status && (this.status.checking || this.status.left > 0))
  /** A missing model has its own place on the page. */
  problem = $derived(
    this.status?.problem && !['needs_search', 'other_model'].includes(this.status.problem.kind)
      ? this.status.problem
      : null,
  )

  #backend: Backend
  #tell: (error: unknown) => void
  #refreshLibrary: () => Promise<void>
  #asked = 0
  #timer: ReturnType<typeof setTimeout> | undefined
  #lastTook = 0

  constructor(
    backend: Backend,
    tell: (error: unknown) => void,
    refreshLibrary: () => Promise<void>,
  ) {
    this.#backend = backend
    this.#tell = tell
    this.#refreshLibrary = refreshLibrary
  }

  async start() {
    this.#backend.onFolders((libraryChanged) => {
      void this.refresh()
      if (libraryChanged) this.#refreshSoon()
    })
    await this.refresh()
    // Also when there are folders already: someone can stop watching the last one.
    try {
      this.suggested = await this.#backend.suggestedFolders()
    } catch (error) {
      this.#tell(error)
    }
  }

  async refresh() {
    const asked = ++this.#asked
    try {
      const status = await this.#backend.folders()
      if (asked === this.#asked) this.status = status
      if (status.problem?.kind === 'other_model') this.#tell(status.problem)
    } catch (error) {
      this.#tell(error)
    }
  }

  /** At most a twentieth of the time goes into listing the library. */
  #refreshSoon() {
    if (this.#timer !== undefined) return
    this.#timer = setTimeout(
      async () => {
        const begun = performance.now()
        await this.#refreshLibrary().catch(this.#tell)
        this.#lastTook = performance.now() - begun
        this.#timer = undefined
      },
      // The first documents are what someone is waiting for.
      this.list.some((folder) => folder.documents > 0) ? Math.max(PAUSE_MS, this.#lastTook * 20) : 0,
    )
  }

  /** True when at least one folder was added. */
  async watch(paths: string[]): Promise<boolean> {
    if (!paths.length || this.busy) return false
    this.busy = true
    try {
      const refused = await this.#backend.watchFolders(paths)
      this.#tellRefused(refused)
      return refused.length < paths.length
    } catch (error) {
      this.#tell(error)
      return false
    } finally {
      this.busy = false
      await this.refresh()
    }
  }

  async unwatch(folder: Folder, removeDocuments: boolean) {
    if (this.busy) return
    this.busy = true
    try {
      await this.#backend.unwatchFolder(folder.path, removeDocuments)
      if (removeDocuments) await this.#refreshLibrary()
    } catch (error) {
      this.#tell(error)
    } finally {
      this.busy = false
      await this.refresh()
    }
  }

  #tellRefused(refused: { name: string; message: string }[]) {
    if (!refused.length) return
    const message = refused.map(({ name, message }) => `${name}: ${message}`).join(' ')
    this.#tell({ kind: 'refused', message } satisfies Failure)
  }

  async refreshIgnored() {
    try {
      this.ignored = await this.#backend.ignored()
    } catch (error) {
      this.#tell(error)
    }
  }

  /** Asks first when documents would leave the library. False when nothing can be ignored. */
  async considerIgnoring(rules: IgnoreRule[]): Promise<boolean> {
    if (!rules.length || this.busy) return false
    this.busy = true
    this.toIgnore = null
    let effect: Ignoring
    try {
      effect = await this.#backend.ignorePreview(rules)
    } catch (error) {
      this.#tell(error)
      return false
    } finally {
      this.busy = false
    }
    this.#tellRefused(effect.refused)
    if (!effect.accepted.length) return false
    if (effect.documents) this.toIgnore = effect
    else await this.ignore(effect.accepted)
    return true
  }

  async ignore(rules: IgnoreRule[]) {
    await this.#changeIgnored(async () => {
      this.#tellRefused((await this.#backend.ignore(rules)).refused)
      this.toIgnore = null
      await this.#refreshLibrary()
    })
  }

  /** The files come back when the folders have been checked. */
  async stopIgnoring(rule: IgnoreRule) {
    await this.#changeIgnored(() => this.#backend.stopIgnoring(rule))
  }

  async #changeIgnored(change: () => Promise<void>) {
    if (this.busy) return
    this.busy = true
    try {
      await change()
    } catch (error) {
      this.#tell(error)
    } finally {
      this.busy = false
      await Promise.all([this.refreshIgnored(), this.refresh()])
    }
  }

  check() {
    void this.#backend.checkFolders().catch(this.#tell)
  }

  openPermissions() {
    void this.#backend.openFolderPermissions().catch(this.#tell)
  }
}
