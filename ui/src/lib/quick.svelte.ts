// The small search window of the menu bar. It finds passages; whatever is chosen opens in the
// main window.

import type { Backend, Failure, Item, Match } from './backend'
import { failure } from './backend'

const TYPING_PAUSE_MS = 160
/** What fits without scrolling. */
const MOST = 5

export class Quick {
  query = $state('')
  matches = $state.raw<Match[]>([])
  /** What `matches` belongs to. */
  searched = $state('')
  problem = $state<Failure | null>(null)
  items = $state.raw(new Map<string, Item>())
  /** Null until it is known. */
  ready = $state<boolean | null>(null)

  #backend: Backend
  #live = false
  #typing: ReturnType<typeof setTimeout> | undefined
  #search = 0

  constructor(backend: Backend) {
    this.#backend = backend
  }

  async start() {
    try {
      const [setup, items] = await Promise.all([this.#backend.setup(), this.#backend.library()])
      this.items = new Map(items.map((item) => [item.id, item]))
      this.#live = setup.liveSearch
      this.ready = setup.search.ready && items.length > 0
      if (this.query) this.typed(this.query)
    } catch (error) {
      this.problem = failure(error)
    }
  }

  typed(value: string) {
    this.query = value
    clearTimeout(this.#typing)
    this.#search++
    const query = value.trim()
    if (!query) {
      this.matches = []
      this.searched = ''
      this.problem = null
    } else if (this.ready && this.#live) {
      this.#typing = setTimeout(() => void this.#find(query), TYPING_PAUSE_MS)
    }
  }

  async #find(query: string) {
    const search = this.#search
    try {
      const matches = await this.#backend.search(query, [])
      if (search !== this.#search) return
      const known = matches.filter((match) => this.items.has(match.documentId))
      this.matches = known.slice(0, MOST)
      this.searched = query
      this.problem = null
    } catch (error) {
      if (search !== this.#search) return
      this.matches = []
      this.problem = failure(error)
    }
  }

  /** Without a match, the query is asked as a question. */
  async choose(match: Match | null) {
    const query = this.query.trim()
    if (!query) return
    try {
      await this.#backend.handOver({ query, match })
    } catch (error) {
      this.problem = failure(error)
    }
  }

  close() {
    void this.#backend.closeQuick()
  }
}
