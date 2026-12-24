/** Up and down move through a list's buttons; up from the first goes back to the search field. */
export function arrows(event: KeyboardEvent) {
  const step = { ArrowDown: 1, ArrowUp: -1 }[event.key]
  if (!step) return
  const all = [...(event.currentTarget as HTMLElement).querySelectorAll('button')]
  const next = all.indexOf(document.activeElement as HTMLButtonElement) + step
  const target = next < 0 ? document.querySelector<HTMLElement>('#ask') : all[next]
  target?.focus()
  event.preventDefault()
}
