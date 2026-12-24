import { expect, test } from 'vitest'
import { decidesItself, savedLanguage } from './language.svelte'

test('nothing is chosen until someone chooses', () => {
  expect(savedLanguage(null)).toBe('')
  expect(savedLanguage('Klingon')).toBe('')
  expect(savedLanguage('German')).toBe('German')
})

test.each([
  'Can you translate the lease for me?',
  'Übersetze den Mietvertrag',
  'Bitte ins Deutsche übersetzen: lease.txt',
  '¿Puedes traducir el contrato?',
  'Przetłumacz umowę',
  'Reply in French: who is the landlord?',
  'Wer ist der Vermieter? Bitte auf Englisch.',
  '¿Quién es el propietario? Responde en inglés.',
  'Réponds en anglais',
  'Wie is de verhuurder? Antwoord in het Engels',
  'Odpowiedz po angielsku',
  '日本語で答えて',
  '请用英文回答',
  '영어로 답해 주세요',
  'Quote the clause about pets',
  'What does it say about pets, word for word?',
  'Wie ist der genaue Wortlaut zur Kaution?',
  'Cita la frase sobre la fianza',
])('the question decides: %s', (question) => {
  expect(decidesItself(question)).toBe(true)
})

test.each([
  'What does the German contract say about pets?',
  'Who teaches French on Monday?',
  'How much was the plumber quote?',
  'When do we fly to Germany?',
  'Wann ist der Termin im Januar?',
  'Wie hoch ist die Kaution?',
  '¿Cuándo es la cita con el médico?',
  'Quand est la réunion en avril ?',
  '家賃はいくらですか',
  '',
])('the setting decides: %s', (question) => {
  expect(decidesItself(question)).toBe(false)
})
