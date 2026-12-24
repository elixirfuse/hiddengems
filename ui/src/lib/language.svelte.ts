// The language of the answers. Without a choice the model decides, and a small one often
// takes the language of the files instead of the question's.

/** `value` is what the model is told. It has to be a name: with a code or none it guesses. */
export const LANGUAGES = [
  { value: '', name: 'Automatic', code: '' },
  { value: 'German', name: 'Deutsch', code: 'de' },
  { value: 'English', name: 'English', code: 'en' },
  { value: 'Spanish', name: 'Español', code: 'es' },
  { value: 'French', name: 'Français', code: 'fr' },
  { value: 'Italian', name: 'Italiano', code: 'it' },
  { value: 'Dutch', name: 'Nederlands', code: 'nl' },
  { value: 'Polish', name: 'Polski', code: 'pl' },
  { value: 'Portuguese', name: 'Português', code: 'pt' },
  { value: 'Japanese', name: '日本語', code: 'ja' },
  { value: 'Korean', name: '한국어', code: 'ko' },
  { value: 'Chinese', name: '中文', code: 'zh' },
] as const
export type Language = (typeof LANGUAGES)[number]['value']

const KEY = 'answer-language'

export function savedLanguage(value: string | null): Language {
  return LANGUAGES.find((language) => language.value === value)?.value ?? ''
}

// `(^|[^\p{L}])` instead of `\b`, which does not see "Ü" as a letter. A lookbehind would be
// a syntax error before Safari 16.4.
const words = (list: string[]) => new RegExp(`(?:^|[^\\p{L}])(?:${list.join('|')})`, 'iu')

const TRANSLATE = words([
  'translat', 'übersetz', 'tradu', 'trasla', 'vertaal', 'vertal', 'przetłumacz', 'tłumacz',
])
const QUOTE = words([
  'quote (?:the|me|from|what)', 'exact (?:quote|words?|wording|sentence)', 'word for word',
  'verbatim', 'original wording', 'zitier', 'wörtlich', 'wortlaut', 'im original',
  'cit(?:a|ar|e|er|ez) (?:la|le|el|il|lo|a|o|the)(?!\\p{L})', 'textual', 'textuel', 'testual',
  'palabra por palabra', 'mot pour mot', 'parola per parola', 'palavra por palavra', 'citeer',
  'letterlijk', 'zacytuj', 'dosłown',
])
const EAST_ASIAN = /翻訳|翻译|翻譯|번역|引用|原文|인용|원문|語で|用.{1,3}[文语語]|어로/u

// "in Spanish", "auf Spanisch", "al español": each language's name in each of the languages.
// Only after such a word, because "the German contract" asks for nothing.
const NAMED = words([
  `(?:in|into|to|auf|ins|en|al|em|para|naar|op) (?:o |het )?(?:${LANGUAGES.filter(({ code }) => code)
    .flatMap(({ code: reader }) => {
      const names = new Intl.DisplayNames([reader], { type: 'language' })
      return LANGUAGES.filter(({ code }) => code).map(({ code }) => names.of(code)!)
    })
    .join('|')})e?(?!\\p{L})`,
  'po \\p{L}+sku(?!\\p{L})',
])

/** Whether the question itself decides the language, as a translation or an exact quote does.
 *  A chosen language would win over it. */
export function decidesItself(question: string): boolean {
  return [TRANSLATE, QUOTE, EAST_ASIAN, NAMED].some((pattern) => pattern.test(question))
}

class AnswerLanguage {
  #value = $state<Language>('')

  get value() {
    return this.#value
  }

  set value(value: Language) {
    this.#value = value
    localStorage.setItem(KEY, value)
  }

  start() {
    this.#value = savedLanguage(localStorage.getItem(KEY))
  }

  /** What to ask the model for, or null to leave it to the question. */
  for(question: string): string | null {
    return this.#value && !decidesItself(question) ? this.#value : null
  }
}

export const answerLanguage = new AnswerLanguage()
