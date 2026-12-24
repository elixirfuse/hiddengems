import './app.css'
import { isTauri } from '@tauri-apps/api/core'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { mount } from 'svelte'
import App from './App.svelte'
import Quick from './Quick.svelte'
import { connect } from './lib/backend'
import { Quick as Finder } from './lib/quick.svelte'
import { Store } from './lib/store.svelte'
import { answerLanguage } from './lib/language.svelte'
import { appearance } from './lib/theme.svelte'

appearance.start()
answerLanguage.start()

// macOS draws its window buttons over the page; other systems have their own title bar.
document.documentElement.dataset.platform = navigator.userAgent.includes('Mac')
  ? 'mac'
  : navigator.userAgent.includes('Windows')
    ? 'windows'
    : 'linux'

const target = document.getElementById('app')!
const backend = await connect()
// Both windows load this page. In a browser, `?quick` shows the small one.
const quick = isTauri()
  ? getCurrentWindow().label === 'quick'
  : new URLSearchParams(location.search).has('quick')
if (quick) {
  const finder = new Finder(backend)
  mount(Quick, { target, props: { quick: finder } })
  void finder.start()
} else {
  const store = new Store(backend)
  mount(App, { target, props: { store } })
  void store.start()
}
