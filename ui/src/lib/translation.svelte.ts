// A document in another language, shown in place of its text.

import type { Backend, Failure } from './backend'
import { failure } from './backend'
import { LANGUAGES } from './language.svelte'

/** The languages with a name of their own, without Automatic. */
export const INTO = LANGUAGES.filter(({ code }) => code).map(({ code, name }) => ({
  value: code as string,
  name: name as string,
}))

const KEY = 'translate-into'

/** The last choice, or the language of the system. */
export function firstChoice(saved: string | null, system: string): string {
  const known = (code: string) => INTO.some(({ value }) => value === code)
  const own = system.split('-')[0]!.toLowerCase()
  return saved && known(saved) ? saved : known(own) ? own : 'en'
}

export class Translation {
  /** The document it belongs to. Null while the original is shown. */
  of = $state<string | null>(null)
  language = $state('en')
  text = $state('')
  writing = $state(false)
  /** The document is in this language already. */
  same = $state(false)
  error = $state<Failure | null>(null)

  name = $derived(INTO.find(({ value }) => value === this.language)?.name ?? '')

  #backend: Backend
  #run = 0
  /** Runs that end late must not hold up the next one. */
  #ending: Promise<void> = Promise.resolve()

  constructor(backend: Backend) {
    this.#backend = backend
    this.language = firstChoice(globalThis.localStorage?.getItem(KEY) ?? null, navigator.language)
  }

  start(id: string, language: string): Promise<void> {
    this.close()
    const run = ++this.#run
    globalThis.localStorage?.setItem(KEY, language)
    Object.assign(this, { of: id, language, writing: true })
    this.#ending = this.#ending.then(() => this.#write(run, id, language))
    return this.#ending
  }

  async #write(run: number, id: string, language: string) {
    if (run !== this.#run) return
    try {
      const translated = await this.#backend.translate(id, language, (text) => {
        if (run === this.#run) this.text += text
      })
      if (run === this.#run) this.same = !translated
    } catch (error) {
      if (run === this.#run) this.error = failure(error)
    } finally {
      if (run === this.#run) this.writing = false
    }
  }

  stop() {
    void this.#backend.stopWriting()
  }

  /** Back to the original. */
  close() {
    if (this.writing) this.stop()
    this.#run++
    Object.assign(this, { of: null, text: '', writing: false, same: false, error: null })
  }
}
