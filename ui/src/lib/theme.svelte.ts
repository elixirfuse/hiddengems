// Light or dark. Follows the system until someone chooses, and remembers the choice.
import { isTauri } from '@tauri-apps/api/core'
import { getCurrentWindow } from '@tauri-apps/api/window'

export const THEMES = ['System', 'Light', 'Dark'] as const
export type Theme = (typeof THEMES)[number]

const KEY = 'theme'

export function saved(value: string | null): Theme {
  return THEMES.find((theme) => theme === value) ?? 'System'
}

export function drawn(theme: Theme, systemIsDark: boolean): 'light' | 'dark' {
  if (theme === 'System') return systemIsDark ? 'dark' : 'light'
  return theme === 'Dark' ? 'dark' : 'light'
}

class Appearance {
  #theme = $state<Theme>('System')
  #system: MediaQueryList | undefined
  #themeReq = 0

  get theme() {
    return this.#theme
  }

  set theme(theme: Theme) {
    this.#theme = theme
    localStorage.setItem(KEY, theme)
    void this.#dressWindow()
    this.#draw()
  }

  start() {
    this.#theme = saved(localStorage.getItem(KEY))
    this.#system = matchMedia('(prefers-color-scheme: dark)')
    // The system can switch at sunset while the window is open.
    this.#system.addEventListener('change', () => this.#draw())
    void this.#dressWindow()
    this.#draw()
  }

  /** The file picker, menus and title bar are drawn by the system, not by this page. */
  async #dressWindow() {
    if (!isTauri()) return
    const req = ++this.#themeReq
    try {
      await getCurrentWindow().setTheme(
        this.#theme === 'System' ? null : drawn(this.#theme, false),
      )
    } catch {
      return
    }
    if (req !== this.#themeReq) return
    // Until the window lets go of a chosen theme, that theme is what the page sees as the system's.
    this.#draw()
  }

  #draw() {
    document.documentElement.dataset.theme = drawn(this.#theme, !!this.#system?.matches)
  }
}

export const appearance = new Appearance()
