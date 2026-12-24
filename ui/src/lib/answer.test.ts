import { expect, test } from 'vitest'
import { blocks, citedIds, plain, sources } from './answer'

const all = () => true
const shape = (answer: string, known: (id: string) => boolean = all) =>
  blocks(answer, known).map(
    ({ kind, parts }) =>
      `${kind}: ` + parts.map((part) =>
        part.kind === 'cited' ? part.text + part.ids.map((id) => `<${id}>`).join('') : part.text,
      ).join(''),
  )

test('citations become numbers in place', () => {
  expect(shape('It stays at $18. [doc: call-1] Annual is open [doc: a, b].')).toEqual([
    'paragraph: It stays at $18.<call-1> Annual is open<a><b>.',
  ])
  expect(citedIds('x [doc: a] y [doc: b; doc: a]')).toEqual(['a', 'b'])
  expect(plain('Done. [doc: a]')).toBe('Done.')
})

test('prompt lines a model repeats never show, not even while they arrive', () => {
  const full = 'It is Paris. [Today: 2026-12-24]'
  for (let end = 'It is Paris.'.length; end <= full.length; end++) {
    expect(shape(full.slice(0, end))).toEqual(['paragraph: It is Paris.'])
  }
  expect(plain(full)).toBe('It is Paris.')
  expect(shape('See [Rent')).toEqual(['paragraph: See [Rent'])
})

test('a number is held to the word before it, once per claim', () => {
  const [block] = blocks('Stays through **late March** [doc: a] [doc: a] [doc: b] and on.', all)
  expect(block!.parts).toEqual([
    { kind: 'text', text: 'Stays through ', bold: false },
    { kind: 'text', text: 'late ', bold: true },
    { kind: 'cited', text: 'March', bold: true, ids: ['a', 'b'], claim: 'Stays through late March' },
    { kind: 'text', text: ' and on.', bold: false },
  ])
})

test('each number knows the words it stands for', () => {
  const drawn = blocks('Price stays. [doc: a]\n\nBilling is open. [doc: a] [doc: b] Tax waits. [doc: c]', all)
  expect(sources(drawn)).toEqual([
    { id: 'a', claim: 'Price stays.' },
    { id: 'b', claim: 'Billing is open.' },
    { id: 'c', claim: 'Tax waits.' },
  ])
  const claims = drawn.flatMap((block) => block.parts).flatMap((p) => (p.kind === 'cited' ? p.claim : []))
  expect(claims).toEqual(['Price stays.', 'Billing is open.', 'Tax waits.'])
})

test('a document outside the library gets no number', () => {
  expect(shape('Made up [doc: ghost].', (id) => id !== 'ghost')).toEqual(['paragraph: Made up.'])
})

test('half a marker stays hidden while the answer streams', () => {
  for (const tail of [' [', ' [d', ' [doc', ' [doc:', ' [doc: call-']) {
    expect(shape('It stays.' + tail)).toEqual(['paragraph: It stays.'])
  }
  expect(shape('See [draft')).toEqual(['paragraph: See [draft'])
})

test('lists, headings and bold survive', () => {
  expect(shape('## Terms\n\n- one\n2. two\n\nplain')).toEqual([
    'heading: Terms',
    'item: one',
    'item: two',
    'paragraph: plain',
  ])
  expect(blocks('a **b** c', all)[0]!.parts).toEqual([
    { kind: 'text', text: 'a ', bold: false },
    { kind: 'text', text: 'b', bold: true },
    { kind: 'text', text: ' c', bold: false },
  ])
})
