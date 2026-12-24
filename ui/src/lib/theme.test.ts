import { expect, test } from 'vitest'
import { drawn, saved } from './theme.svelte'

test('the system decides until someone chooses', () => {
  expect(saved(null)).toBe('System')
  expect(saved('Sepia')).toBe('System')
  expect(saved('Dark')).toBe('Dark')
  expect(drawn('System', true)).toBe('dark')
  expect(drawn('System', false)).toBe('light')
  expect(drawn('Light', true)).toBe('light')
  expect(drawn('Dark', false)).toBe('dark')
})
