<script lang="ts">
  import Choice from './Choice.svelte'
  import { onOpened } from './effects.svelte'
  import Icon from './Icon.svelte'
  import Model from './Model.svelte'
  import Notes from './Notes.svelte'
  import Notice from './Notice.svelte'
  import Speakers from './Speakers.svelte'
  import type { Sheet, Store } from './store.svelte'
  import { INTO } from './translation.svelte'
  import { about, clock, fileKind, pages, when } from './words'

  let { store, sheet }: { store: Store; sheet: Sheet } = $props()
  const item = $derived(sheet.item)
  const opened = $derived(sheet.opened)
  const firstHit = $derived(
    opened?.kind === 'meeting' ? opened.lines.findIndex((other) => other.hit) : -1,
  )
  const translation = $derived(store.translation)
  const translated = $derived(translation.of === item.id)
  const notes = $derived(item.eventId ? store.notesOf(item.eventId) : null)
  /** Asked for here. Without it, notes only show when there are some. */
  let writing = $state(false)
  let choosing = $state(false)
  let into = $derived(translation.language)
  let confirming = $state(false)
  let panel: HTMLElement | undefined = $state()

  const platform = document.documentElement.dataset.platform
  const place = platform === 'mac' ? 'Finder' : platform === 'windows' ? 'Explorer' : 'folder'

  onOpened(
    () => sheet,
    () => {
      confirming = false
      panel?.focus()
    },
  )

  /** Where the keyboard was, so that closing does not send it back to the top of the page. */
  const opener = document.activeElement

  function close() {
    store.close()
    if (opener instanceof HTMLElement && opener.isConnected) opener.focus()
  }

  async function remove() {
    await store.remove(item)
    // The row that opened this is gone too.
    if (document.activeElement !== document.body) return
    document
      .querySelector<HTMLElement>('[data-rows] button, [data-results] button, #ask')
      ?.focus()
  }

  function toPassage(node: HTMLElement) {
    node.scrollIntoView({ block: 'center' })
  }
</script>

<svelte:window
  onkeydown={(event) => {
    if (event.key === 'Escape') {
      if (confirming) confirming = false
      else if (choosing) choosing = false
      else close()
    }
  }}
/>

<aside aria-label="Source" tabindex="-1" bind:this={panel}>
  <div class="page">
    <header>
      <div class="title">
        {#if item.eventId}
          <input
            value={item.name}
            aria-label="Meeting name"
            spellcheck="false"
            onchange={async (event) => {
              const input = event.currentTarget
              if (!input.value.trim() || !(await store.rename(item.eventId!, input.value))) {
                input.value = item.name
              }
            }}
          />
        {:else}
          <h2 class="readable">{item.name}</h2>
        {/if}
        <button class="icon-button" onclick={close} aria-label="Close">
          <Icon name="close" />
        </button>
      </div>
      <p class="about" title={item.place}>
        {#if item.eventId}
          {about(item)}
        {:else}
          {fileKind(item.name)}, added {when(item.at)}
        {/if}
      </p>
      {#snippet work()}
        {#if item.searchable}
          <button class="link" onclick={() => store.toggleScope(item)}>
            {store.inScope(item)
              ? 'Ask about everything'
              : store.scope.length
                ? 'Ask about this too'
                : 'Ask only about this'}
          </button>
          <button class="link" onclick={() => (choosing = true)}>Translate</button>
        {/if}
      {/snippet}
      {#if confirming}
        <div class="actions" role="alert">
          <span>Delete this meeting and its transcript?</span>
          <button class="button" onclick={remove}>Delete meeting</button>
          <button class="button" onclick={() => (confirming = false)}>Keep</button>
        </div>
      {:else if choosing}
        <form
          class="actions"
          onsubmit={(event) => {
            event.preventDefault()
            choosing = false
            void translation.start(item.id, into)
          }}
        >
          <Choice label="Translate into" options={INTO} bind:value={into} />
          <button class="button">Translate</button>
          <button type="button" class="link" onclick={() => (choosing = false)}>Cancel</button>
        </form>
      {:else}
        <div class="actions">
          {#if item.eventId}
            {@render work()}
            {#if notes?.loaded && !notes.text && !writing}
              <button class="link" onclick={() => (writing = true)}>Add notes</button>
            {/if}
            <button class="link" onclick={() => (confirming = true)}>Delete meeting</button>
          {:else}
            <button class="link" onclick={() => store.openOriginal(false)}>Open</button>
            <button class="link" onclick={() => store.openOriginal(true)}>Show in {place}</button>
            {@render work()}
            <button
              class="link"
              title="The file itself is not touched"
              onclick={remove}
            >
              Remove from library
            </button>
          {/if}
        </div>
      {/if}
      {#if opened?.kind === 'meeting'}
        {#if opened.speakers.length}
          <Speakers {store} speakers={opened.speakers} />
        {:else if store.listening && store.listening === item.eventId}
          <p class="about listening" role="status">Working out who spoke. You can go on working.</p>
        {/if}
      {/if}
    </header>

    {#if sheet.error}
      <div class="problem"><Notice message={sheet.error.message} /></div>
    {/if}

    {#if translated}
      <div class="words readable">
        <p class="aside" role="status">
          {#if translation.writing}
            Translating into {translation.name}.
            <button class="link" onclick={() => translation.stop()}>Stop</button>
          {:else if translation.same}
            This is in {translation.name} already.
            <button class="link" onclick={() => translation.close()}>Show it</button>
          {:else}
            {#if translation.error?.kind === 'stopped'}Stopped.{:else if !translation.error}Translated into
              {translation.name} by the answer model.{/if}
            <button class="link" onclick={() => translation.close()}>Show the original</button>
          {/if}
        </p>
        {#if translation.error?.kind === 'needs_answers'}
          <p class="aside">Translating needs the answer model. It runs on this computer.</p>
          <Model {store} part="answers" label="Get the answer model" main />
          {#if store.setup?.answers.ready}
            <button class="button main" onclick={() => translation.start(item.id, translation.language)}>
              Translate it now
            </button>
          {/if}
        {:else if translation.error && translation.error.kind !== 'stopped'}
          <Notice message={translation.error.message}>
            <button class="link" onclick={() => translation.start(item.id, translation.language)}>
              Try again
            </button>
          </Notice>
        {/if}
        <div class="text">{translation.text}</div>
      </div>
    {:else}
      <!-- The key makes a new passage scroll into place even within the same file. -->
      {#key opened}
        <div class="words readable">
          {#if opened?.kind === 'file'}
            {#if !opened.exists}
              <p class="aside">The original has moved or been deleted. This is the text as it was added.</p>
            {/if}
            {#if opened.passage.cutBefore}<p class="aside">Earlier text is not shown.</p>{/if}
            {#if sheet.page && opened.passage.after}
              <p class="aside">Found on page {sheet.page}, which is a scan. This is the text of the others.</p>
            {/if}
            {#if sheet.unread.length && opened.passage.after}
              <p class="aside">
                {sheet.unread.length > 1 ? 'Pages' : 'Page'}
                {pages(sheet.unread)}
                {sheet.unread.length > 1 ? 'are scans' : 'is a scan'}, so search cannot find what
                {sheet.unread.length > 1 ? 'they say' : 'it says'}.
                {#if store.setup?.scans && !store.setup.scans.ready}
                  <button class="link" onclick={() => store.openSettings()}>Get the model for scans</button>
                {/if}
              </p>
            {/if}
            <div class="text">{opened.passage.before}{#if opened.passage.hit}<mark {@attach toPassage}
                  >{opened.passage.hit}</mark
                >{/if}{opened.passage.after}</div>
            {#if opened.passage.cutAfter}
              <p class="aside">The text continues in the original.</p>
            {/if}
            {#if !opened.passage.hit && !opened.passage.after}
              <p class="aside">
                {#if sheet.page}
                  Found on page {sheet.page}. It is a scan, so there is no text to show here. Open the
                  file to see it.
                {:else if item.searchable}
                  This file is a scan, so there is no text to show here. Search finds its pages by what
                  they show.
                {:else}
                  No text could be read from this file, so search cannot find it.
                  {#if store.setup?.scans && !store.setup.scans.ready}
                    If it is a scan, the settings have a model for that.
                  {/if}
                {/if}
              </p>
            {/if}
          {:else if opened}
            {#if notes && (writing || notes.text || notes.completed)}
              <div class="notes"><Notes {store} {notes} focus={writing} /></div>
            {/if}
            {#each opened.lines as line, index (index)}
              <p class="line">
                <time>{clock(line.startMs)}</time>
                <span>
                  {#if line.speaker}<b>{line.speaker}</b>{/if}
                  {#if line.hit}
                    {#if firstHit === index}
                      <mark {@attach toPassage}>{line.text}</mark>
                    {:else}
                      <mark>{line.text}</mark>
                    {/if}
                  {:else}
                    {line.text}
                  {/if}
                </span>
              </p>
            {:else}
              <p class="aside">Nobody said anything that could be written down.</p>
            {/each}
          {/if}
        </div>
      {/key}
    {/if}
  </div>
</aside>

<style>
  aside {
    display: flex;
    min-width: 0;
    min-height: 0;
    background: var(--surface);
    border-left: 1px solid var(--line);
  }

  .page {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    animation: appear 120ms ease-out;
  }

  @keyframes appear {
    from {
      opacity: 0;
    }
  }

  header {
    padding: 10px var(--space-3) var(--space-3) var(--space-6);
    border-bottom: 1px solid var(--line);
  }

  .title {
    display: flex;
    align-items: flex-start;
    gap: var(--space-2);
  }

  h2,
  .title input {
    flex: 1;
    min-width: 0;
    font: var(--title);
    overflow-wrap: anywhere;
  }

  h2 {
    padding: 3px 0;
  }

  .title input {
    height: var(--control);
    margin-left: calc(-1 * var(--space-1));
    padding: 0 var(--space-1);
    border: 0;
    border-radius: var(--radius-sm);
    background: none;
    text-overflow: ellipsis;
  }

  .title input:hover {
    background: var(--fill);
  }

  .about {
    font: var(--meta);
    color: var(--ink-muted);
  }

  .listening {
    margin-top: var(--space-2);
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-1) var(--space-4);
    margin-top: var(--space-2);
  }

  .actions .button {
    margin-right: calc(-1 * var(--space-2));
  }

  .actions span {
    width: 100%;
  }

  .problem {
    padding: var(--space-3) var(--space-6) 0;
  }

  .words {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: var(--space-4) var(--space-6) var(--space-8);
    font: var(--reading);
  }

  .text {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }

  .notes {
    margin-bottom: var(--space-4);
    padding-bottom: var(--space-4);
    border-bottom: 1px solid var(--line);
  }

  .line {
    display: flex;
    gap: var(--space-3);
    margin-bottom: var(--space-3);
  }

  .line > span {
    min-width: 0;
    overflow-wrap: anywhere;
  }

  b {
    font-weight: 600;
  }

  time {
    flex: none;
    width: 44px;
    font: var(--time);
    color: var(--ink-muted);
    font-variant-numeric: tabular-nums;
  }

  .aside {
    margin-bottom: var(--space-3);
    font: var(--body);
    color: var(--ink-muted);
  }

  .text + .aside {
    margin-top: var(--space-3);
  }
</style>
