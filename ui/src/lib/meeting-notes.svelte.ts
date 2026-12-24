// The notes someone types in a meeting, saved as they are typed, and the version that the
// answer model completes from the transcript.

import type { Backend, Failure, Notes } from './backend'
import { failure } from './backend'

const PAUSE_MS = 600

export class MeetingNotes {
  text = $state('')
  completed = $state.raw<Notes['completed']>(null)
  loaded = $state(false)
  /** The completed version as it arrives, or null. */
  writing = $state<string | null>(null)
  error = $state<Failure | null>(null)

  readonly eventId: string
  #backend: Backend
  #timer: ReturnType<typeof setTimeout> | undefined
  #unsaved = false
  /** One at a time, or an older text could be written last. */
  #saving: Promise<void> = Promise.resolve()

  constructor(backend: Backend, eventId: string) {
    this.#backend = backend
    this.eventId = eventId
  }

  async read() {
    try {
      const notes = await this.#backend.meetingNotes(this.eventId)
      // Someone can type before they arrive.
      if (!this.#unsaved) this.text = notes?.text ?? ''
      this.completed = notes?.completed ?? null
      this.loaded = true
    } catch (error) {
      this.error = failure(error)
    }
  }

  typed(text: string) {
    this.text = text
    this.#unsaved = true
    if (this.completed) this.completed = { ...this.completed, current: false }
    clearTimeout(this.#timer)
    this.#timer = setTimeout(() => void this.save(), PAUSE_MS)
  }

  /** What was typed until now. */
  save(): Promise<void> {
    clearTimeout(this.#timer)
    this.#saving = this.#saving.then(async () => {
      if (!this.#unsaved) return
      this.#unsaved = false
      try {
        await this.#backend.saveNotes(this.eventId, this.text)
        this.error = null
      } catch (error) {
        this.#unsaved = true
        this.error = failure(error)
      }
    })
    return this.#saving
  }

  async complete() {
    if (this.writing !== null) return
    this.writing = ''
    this.error = null
    try {
      await this.save()
      if (this.#unsaved) return
      const notes = await this.#backend.completeNotes(this.eventId, (text) => {
        if (this.writing !== null) this.writing += text
      })
      this.completed = notes.completed
    } catch (error) {
      const problem = failure(error)
      if (problem.kind !== 'stopped') this.error = problem
    } finally {
      this.writing = null
    }
  }

  stop() {
    void this.#backend.stopWriting()
  }
}
