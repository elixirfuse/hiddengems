// Turns a model's answer into blocks the page can draw. Citations arrive as `[doc: id]`.

export type Part =
  | { kind: 'text'; text: string; bold: boolean }
  /** The last word of a claim with its numbers, so a number never wraps away from it. */
  | { kind: 'cited'; text: string; bold: boolean; ids: string[]; claim: string }
export type Block = { kind: 'paragraph' | 'item' | 'heading'; parts: Part[] }

const CITATION = /\s*\[doc:\s*([^\]]+)\]/g
/** A line of the prompt that small models repeat at the end of an answer. */
const ECHO = /\s*\[Today:[^\]]*\]/g
const MARKERS = ['doc:', 'Today:']

/** A marker that has not fully arrived yet must not flash up as text. */
function arrived(text: string): string {
  const open = /\s*\[([^\]]*)$/.exec(text)
  const cut = open && MARKERS.some((m) => m.startsWith(open[1]!) || open[1]!.startsWith(m))
  return (cut ? text.slice(0, open.index) : text).trimEnd()
}

export function plain(text: string): string {
  return text.replace(ECHO, '').replace(CITATION, '')
}

export function citedIds(text: string): string[] {
  const ids = [...text.matchAll(CITATION)].flatMap((match) => split(match[1]!))
  return [...new Set(ids)]
}

/** `[doc: a, b]` and `[doc: a; doc: b]` are both things models write. */
function split(inside: string): string[] {
  return inside
    .split(/[,;]/)
    .map((id) => id.replace(/^\s*doc:/, '').trim())
    .filter(Boolean)
}

function words(text: string): Part[] {
  return text
    .split(/(\*\*[^*]+\*\*)/)
    .filter(Boolean)
    .map((run) => {
      const bold = run.length > 4 && run.startsWith('**') && run.endsWith('**')
      return { kind: 'text', text: bold ? run.slice(2, -2) : run, bold }
    })
}

function cite(parts: Part[], ids: string[], claimed: string) {
  if (!ids.length) return
  const last = parts.at(-1)
  if (last?.kind === 'cited') {
    last.ids.push(...ids.filter((id) => !last.ids.includes(id)))
    return
  }
  const claim = last?.text.trimEnd() ?? ''
  const from = claim.search(/\S+$/)
  const held = from < 0 ? '' : claim.slice(from)
  if (last) last.text = from < 0 ? '' : claim.slice(0, from)
  parts.push({
    kind: 'cited',
    text: held,
    bold: last?.bold ?? false,
    ids: [...new Set(ids)],
    claim: claimed.replaceAll('**', '').trim(),
  })
}

/** What each cited document was first cited for, in the order the answer cites them. */
export function sources(drawn: Block[]): { id: string; claim: string }[] {
  const claims = new Map<string, string>()
  for (const part of drawn.flatMap((block) => block.parts)) {
    if (part.kind !== 'cited') continue
    for (const id of part.ids) if (!claims.has(id)) claims.set(id, part.claim)
  }
  return [...claims].map(([id, claim]) => ({ id, claim }))
}

/** `known` drops citations of documents that are not in the library. */
export function blocks(answer: string, known: (id: string) => boolean): Block[] {
  const result: Block[] = []
  for (const line of arrived(answer.replace(ECHO, '')).split(/\n+/)) {
    const marker = /^\s*(?:([-*•]|\d+[.)])|(#{1,6}))\s+/.exec(line)
    const body = marker ? line.slice(marker[0].length) : line
    const parts: Part[] = []
    let from = 0
    let pendingClaim = ''
    for (const match of body.matchAll(CITATION)) {
      const piece = body.slice(from, match.index)
      parts.push(...words(piece))
      const claim = pendingClaim + piece
      const knownIds = split(match[1]!).filter(known)
      if (knownIds.length) {
        cite(parts, knownIds, claim)
        pendingClaim = ''
      } else {
        pendingClaim = claim
      }
      from = match.index + match[0].length
    }
    parts.push(...words(body.slice(from)))
    if (parts.some((part) => part.kind === 'cited' || part.text.trim())) {
      const kind = marker?.[1] ? 'item' : marker?.[2] ? 'heading' : 'paragraph'
      result.push({ kind, parts })
    }
  }
  return result
}
