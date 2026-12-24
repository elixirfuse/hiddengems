import { expect, test } from 'vitest'
import { about, clock, count, excerpt, fileKind, folderCondition, folderName, folderWork, lasting, marked, outsideHost, pages, size, when, support } from './words'

test('durations and sizes', () => {
  expect(clock(7_400)).toBe('0:07')
  expect(clock(724_000)).toBe('12:04')
  expect(clock(3_729_000)).toBe('1:02:09')
  expect(lasting(300)).toBe('1 sec')
  expect(lasting(24 * 60_000)).toBe('24 min')
  expect(lasting(59.6 * 60_000)).toBe('1 h')
  expect(lasting(72 * 60_000)).toBe('1 h 12 min')
  expect(size(2_489_894_016)).toBe('2.5 GB')
  expect(size(192_328_509)).toBe('192 MB')
  expect(count(1, 'file')).toBe('1 file')
  expect(count(3, 'file')).toBe('3 files')
})

test('a server is named unless it is this computer', () => {
  expect(outsideHost(' https://api.example.com/v1 ')).toBe('api.example.com')
  expect(outsideHost('http://192.168.1.4:8080')).toBe('192.168.1.4')
  for (const url of ['http://localhost:1234/v1', 'http://127.0.0.1:9', 'http://[::1]:9', 'http://a.localhost'])
    expect(outsideHost(url)).toBeNull()
  // Not an address yet, or not one that can be used.
  for (const url of ['', 'localhost:1234', 'http://', 'file:///etc']) expect(outsideHost(url)).toBeNull()
})

test('dates are relative only while that helps', () => {
  const now = new Date(2026, 11, 21, 15, 0).getTime()
  expect(when(new Date(2026, 11, 21, 9, 5).getTime(), now)).toMatch(/^today /)
  // Fifteen hours ago but on another day.
  expect(when(new Date(2026, 11, 20, 23, 59).getTime(), now)).toMatch(/^yesterday /)
  expect(when(new Date(2026, 11, 17).getTime(), now)).not.toMatch(/2026|today/)
  expect(when(new Date(2024, 2, 1).getTime(), now)).toMatch(/2024/)
})

test('files are named the way people say them', () => {
  expect(fileKind('Lease.PDF')).toBe('PDF')
  expect(fileKind('LICENSE')).toBe('Text')
  expect(folderName('/Users/me/Contracts')).toBe('Contracts')
  expect(folderName('C:\\Users\\me\\Contracts')).toBe('Contracts')
  expect(folderName(null)).toBe('')
})

test('an excerpt starts at the sentence that answers', () => {
  const text = 'This is a lease.\nIt covers the shop. The deposit is two months of rent. Keys follow.'
  expect(excerpt(text, 'how big is the deposit?')).toBe(
    'The deposit is two months of rent. Keys follow.',
  )
  expect(excerpt(text, 'zebra')).toMatch(/^This is a lease\. It covers/)
})

test('a claim leads to the sentence that supports it, not to the first passage', () => {
  const call = [
    'So are we moving the pilot price or not?\nNo. Keep it at eighteen a seat through March, then we look at usage.',
    'And annual?\nLeave that open. I want finance to answer first.',
  ]
  expect(support(call, 'The pilot stays at $18 per seat through March.')?.marks).toEqual([
    'Keep it at eighteen a seat through March, then we look at usage.',
  ])
  expect(support(call, 'Annual billing was left open until finance replies.')).toEqual({
    passage: call[1],
    marks: ['And annual?', 'Leave that open.', 'I want finance to answer first.'],
  })
  expect(support(call, 'Nichts davon.')).toEqual({ passage: call[0], marks: [] })
  expect(support([], 'anything')).toBeNull()
})

test('only whole words the query shares are marked', () => {
  const hits = (text: string, query: string) =>
    marked(text, query)
      .filter((part) => part.hit)
      .map((part) => part.text)
  expect(hits('Pilot teams pay 18 dollars; pilots do not.', 'the pilot price')).toEqual(['Pilot'])
  expect(hits('Été à Paris', 'ÉTÉ')).toEqual(['Été'])
  expect(hits('Nothing here', '')).toEqual([])
  // Nothing is lost or added on the way.
  const text = 'Annual billing: waiting (still) on the adviser.'
  expect(marked(text, 'annual adviser').map((part) => part.text).join('')).toBe(text)
})

test('an item says what it is and where it is from', () => {
  const file = { id: 'a', eventId: null, name: 'Offer.pdf', at: 0, durationMs: null, searchable: true }
  expect(about({ ...file, place: '/Users/sam/Pricing' })).toBe('PDF, in Pricing')
  expect(about({ ...file, place: null, searchable: false })).toBe('No readable text')
  const call = { ...file, eventId: 'm', place: null, at: Date.now(), durationMs: 24 * 60_000 }
  expect(about(call)).toMatch(/^Today .*, 24 min$/)
})

test('a watched folder says how it is doing', () => {
  const folder = {
    path: '/docs',
    shown: '/docs',
    state: 'ready' as const,
    documents: 1,
    unreadable: 0,
    tooLarge: 2,
    onlineOnly: 0,
  }
  expect(folderCondition(folder)).toBe('1 document, 2 too large')
  expect(folderCondition({ ...folder, state: 'waiting', tooLarge: 0 })).toBe('1 document')
  expect(folderCondition({ ...folder, state: 'missing', documents: 3 })).toBe(
    'Not found. It may be on a drive that is not connected. 3 documents from it stay in the library.',
  )
  const status = { folders: [folder], checking: true, left: 0, problem: null, delayed: false }
  expect(folderWork(status, false)).toBe('Checking your folders')
  expect(folderWork({ ...status, checking: false, left: 2 }, true)).toBe(
    '2 files to read after the recording',
  )
  expect(folderWork({ ...status, checking: false }, false)).toBe('')
  expect(folderWork(null, false)).toBe('')
})

test('page numbers', () => {
  expect(pages([1, 3, 4, 5, 9])).toBe('1, 3 to 5 and 9')
  expect(pages([2])).toBe('2')
})
