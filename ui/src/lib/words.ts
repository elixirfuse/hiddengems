// The small pieces of language the page writes itself.

import type { Folder, FolderStatus, Item } from './backend'

const KINDS: Record<string, string> = {
  pdf: 'PDF',
  docx: 'Word document',
  pptx: 'Slides',
  xlsx: 'Spreadsheet',
  odt: 'Document',
  odp: 'Slides',
  ods: 'Spreadsheet',
  csv: 'Table',
  rtf: 'Document',
  epub: 'Book',
  md: 'Markdown',
  markdown: 'Markdown',
  html: 'Web page',
  htm: 'Web page',
  eml: 'Email',
  srt: 'Subtitles',
  vtt: 'Subtitles',
}

export function fileKind(name: string): string {
  const dot = name.lastIndexOf('.')
  if (dot <= 0) return 'Text'
  return KINDS[name.slice(dot + 1).toLowerCase()] ?? 'Text'
}

export function folderName(place: string | null): string {
  return place?.split(/[\\/]/).filter(Boolean).pop() ?? ''
}

export function when(at: number, now = Date.now()): string {
  const date = new Date(at)
  const day = (time: number) => new Date(time).setHours(0, 0, 0, 0)
  const days = Math.round((day(now) - day(at)) / 86_400_000)
  const time = date.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' })
  if (days === 0) return `today ${time}`
  if (days === 1) return `yesterday ${time}`
  if (days > 1 && days < 7) return date.toLocaleDateString(undefined, { weekday: 'long' })
  const sameYear = date.getFullYear() === new Date(now).getFullYear()
  return date.toLocaleDateString(undefined, {
    day: 'numeric',
    month: 'long',
    year: sameYear ? undefined : 'numeric',
  })
}

/** 0:07, 12:04, 1:02:09 */
export function clock(ms: number): string {
  const total = Math.floor(Math.max(0, ms) / 1000)
  const two = (value: number) => String(value).padStart(2, '0')
  const [h, m, s] = [Math.floor(total / 3600), Math.floor(total / 60) % 60, total % 60]
  return h ? `${h}:${two(m)}:${two(s)}` : `${m}:${two(s)}`
}

/** How long something lasted, in words: a bare 24:00 beside a time reads as another time. */
export function lasting(ms: number): string {
  const minutes = Math.round(ms / 60_000)
  if (minutes < 1) return `${Math.max(1, Math.round(ms / 1000))} sec`
  if (minutes < 60) return `${minutes} min`
  const rest = minutes % 60
  return rest ? `${Math.floor(minutes / 60)} h ${rest} min` : `${minutes / 60} h`
}

export function size(bytes: number): string {
  return bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB` : `${Math.max(1, Math.round(bytes / 1e6))} MB`
}

/** The host of an address, or null when that is this computer or no address yet. */
export function outsideHost(url: string): string | null {
  try {
    const { hostname, protocol } = new URL(url.trim())
    if (!/^https?:$/.test(protocol)) return null
    const here = hostname === 'localhost' || hostname.endsWith('.localhost')
    return here || hostname === '[::1]' || /^127(\.\d+){3}$/.test(hostname) ? null : hostname
  } catch {
    return null
  }
}

export function count(n: number, one: string, many = `${one}s`): string {
  return `${n.toLocaleString()} ${n === 1 ? one : many}`
}

/** Page numbers as people say them: "2 to 4 and 9". */
export function pages(numbers: number[]): string {
  const runs: [number, number][] = []
  for (const page of numbers) {
    const last = runs.at(-1)
    if (last && page === last[1] + 1) last[1] = page
    else runs.push([page, page])
  }
  const said = runs.map(([from, to]) => (from === to ? `${from}` : `${from} to ${to}`))
  const last = said.pop() ?? ''
  return said.length ? `${said.join(', ')} and ${last}` : last
}

/** What is going on in the watched folders, or nothing. */
export function folderWork(status: FolderStatus | null, recording: boolean): string {
  if (!status?.folders.length) return ''
  if (status.left) {
    const files = count(status.left, 'file')
    return recording ? `${files} to read after the recording` : `Reading ${files} in your folders`
  }
  return status.checking ? 'Checking your folders' : ''
}

/** How a watched folder is doing: "312 documents, 2 stored online only". */
export function folderCondition(folder: Folder): string {
  const documents = count(folder.documents, 'document')
  const kept = folder.documents ? ` ${documents} from it stay in the library.` : ''
  if (folder.state === 'notAllowed') return `hiddengems is not allowed to read this folder.${kept}`
  if (folder.state === 'missing') return `Not found. It may be on a drive that is not connected.${kept}`
  return [
    documents,
    folder.unreadable && `${folder.unreadable.toLocaleString()} could not be read`,
    folder.tooLarge && `${folder.tooLarge.toLocaleString()} too large`,
    folder.onlineOnly && `${folder.onlineOnly.toLocaleString()} stored online only`,
  ]
    .filter(Boolean)
    .join(', ')
}

/** What an item is and where or when it is from: "Today 9:10 AM, 24 min", "PDF, in Pricing". */
export function about(item: Item): string {
  if (item.eventId) {
    const time = when(item.at)
    const length = item.durationMs ? `, ${lasting(item.durationMs)}` : ''
    return time.charAt(0).toLocaleUpperCase() + time.slice(1) + length
  }
  if (!item.searchable) return 'No readable text'
  const folder = folderName(item.place)
  return folder ? `${fileKind(item.name)}, in ${folder}` : fileKind(item.name)
}

/** A text cut where it shares whole words with the query, so those words can be marked. */
export function marked(text: string, query: string): { text: string; hit: boolean }[] {
  const wanted = new Set(terms(query))
  const parts: { text: string; hit: boolean }[] = []
  for (const piece of text.split(/([\p{L}\p{N}]+)/u)) {
    if (!piece) continue
    const hit = wanted.has(piece.toLocaleLowerCase())
    const last = parts.at(-1)
    if (last && last.hit === hit) last.text += piece
    else parts.push({ text: piece, hit })
  }
  return parts
}

/** The part of a passage worth reading first: from the sentence that shares the most
 *  words with the question. Passages run to a page; the match can be at the end. */
export function excerpt(text: string, query: string): string {
  const wanted = new Set(terms(query))
  const sentences = pieces(text).map((piece) => piece.replace(/\s+/g, ' '))
  let best = 0
  let bestScore = 0
  sentences.forEach((sentence, index) => {
    const score = new Set(terms(sentence).filter((term) => wanted.has(term))).size
    if (score > bestScore) [best, bestScore] = [index, score]
  })
  return sentences.slice(best).join(' ')
}

/** Sentences, and lines that end without punctuation. Avoids lookbehind for Safari 16.0–16.3. */
function pieces(text: string): string[] {
  return text
    .replace(/([.!?])\s+/g, '$1\n')
    .split(/\s*\n\s*/)
    .map((piece) => piece.trim())
    .filter(Boolean)
}

/** Which of a document's passages a claim rests on, and the sentences in it that share
 *  its most telling words: the best one, and neighbours that do nearly as well. There are
 *  none when no word is shared: then the whole passage is shown, rather than a guess
 *  dressed up as the source. */
export function support(
  passages: string[],
  claim: string,
): { passage: string; marks: string[] } | null {
  const wanted = new Set(terms(claim))
  const all = passages.flatMap((passage) => pieces(passage).map((piece) => ({ passage, piece })))
  const shared = all.map(({ piece }) => [...new Set(terms(piece))].filter((term) => wanted.has(term)))
  const spread = new Map<string, number>()
  for (const term of shared.flat()) spread.set(term, (spread.get(term) ?? 0) + 1)
  // A word that is everywhere in the document says little about where to look.
  const scores = shared.map((found) => found.reduce((sum, term) => sum + 1 / spread.get(term)!, 0))
  const best = Math.max(0, ...scores)
  if (!best) return passages[0] === undefined ? null : { passage: passages[0], marks: [] }

  const at = scores.indexOf(best)
  const { passage } = all[at]!
  const belongs = (index: number) => all[index]?.passage === passage && scores[index]! >= best / 2
  let [from, to] = [at, at + 1]
  while (belongs(from - 1)) from--
  while (belongs(to)) to++
  return { passage, marks: all.slice(from, to).map(({ piece }) => piece) }
}

function terms(text: string): string[] {
  return (text.toLocaleLowerCase().match(/[\p{L}\p{N}]+/gu) ?? []).filter((term) => term.length > 2)
}
