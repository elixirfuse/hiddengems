<script lang="ts">
  // The controls over the page. The search field is in the middle of an empty window, and
  // in the top bar once there is something to read. The library has its filter there.
  import { tick } from 'svelte'
  import Icon, { type IconName } from './Icon.svelte'
  import Pillbox from './Pillbox.svelte'
  import type { Store, View } from './store.svelte'
  import { count } from './words'

  const VIEWS: { name: View; icon: IconName }[] = [
    { name: 'All', icon: 'library' },
    { name: 'Files', icon: 'file' },
    { name: 'Meetings', icon: 'meeting' },
  ]

  let { store }: { store: Store } = $props()
  let field: HTMLInputElement | undefined = $state()
  const library = $derived(store.page === 'library')
  const settings = $derived(store.page === 'settings')
  const scope = $derived(
    store.scope.length === 1 ? store.scope[0]!.name : count(store.scope.length, 'document'),
  )
  const streaming = $derived(store.turns.some((turn) => turn.streaming))

  // Ready to type whenever it appears.
  $effect(() => {
    void store.scope
    field?.focus()
  })

  function shortcut(event: KeyboardEvent) {
    if (!(event.metaKey || event.ctrlKey)) return
    if (event.key === ',') {
      event.preventDefault()
      void store.openSettings()
    } else if (event.key.toLowerCase() === 'k') {
      event.preventDefault()
      store.page = 'search'
      void tick().then(() => {
        field?.focus()
        field?.select()
      })
    }
  }

  function key(event: KeyboardEvent) {
    if (event.key === 'ArrowDown') {
      event.preventDefault()
      const candidates = document.querySelectorAll<HTMLElement>(
        '[data-results] button, .sources button, .under button',
      )
      for (const el of candidates) {
        if (!el.closest('details:not([open])')) {
          el.focus()
          break
        }
      }
    } else if (event.key === 'Escape' && !store.sheet) {
      store.typed('')
    }
  }
</script>

<svelte:window onkeydown={shortcut} />

<div class="top" data-tauri-drag-region>
  {#if settings}
    <button
      class="button plain glass"
      onclick={() => (store.page = store.items.length ? 'library' : 'search')}
    >
      <Icon name="back" />Back
    </button>
  {:else if store.items.length}
    <button class="button plain glass" onclick={() => (store.page = library ? 'search' : 'library')}>
      <Icon name={library ? 'search' : 'library'} />{library ? 'Search' : 'Library'}
    </button>
  {:else if store.loaded}
    <!-- The way to Settings is on the library page, and there is no library yet. -->
    <button class="button plain glass" onclick={() => store.openSettings()}>
      <Icon name="settings" />Settings
    </button>
  {/if}
  <!-- While recording, the bar at the bottom has everything about it. -->
  {#if !store.recording}
    <button
      class="button plain glass record"
      disabled={store.recordingBusy !== null || !store.setup}
      onclick={() => store.record()}
    >
      <Icon name="record" />{store.recordingBusy === 'starting' ? 'Starting' : 'Record'}
    </button>
  {/if}
</div>

{#if library}
  <div class="pick"><Pillbox label="Show" options={VIEWS} bind:value={store.view} /></div>
{:else if store.ready && !settings}
  <form
    class={['glass', store.home && 'home']}
    onsubmit={(event) => {
      event.preventDefault()
      if (store.query.trim()) void store.ask()
      else field?.focus()
    }}
  >
    <Icon name="search" />
    {#if store.scope.length}
      <button
        type="button"
        class="scope"
        title="Search the whole library again"
        aria-label="Only {scope}. Search the whole library again"
        onclick={() => {
          store.clearScope()
          field?.focus()
        }}
      >
        <span>{scope}</span><Icon name="close" size={12} />
      </button>
    {/if}
    <input
      id="ask"
      bind:this={field}
      type="text"
      value={store.query}
      oninput={(event) => store.typed(event.currentTarget.value)}
      onkeydown={key}
      placeholder={store.scope.length ? 'Ask about it' : 'Search or ask a question'}
      aria-label="Search or ask your files and meetings"
      autocomplete="off"
      autocorrect="off"
      spellcheck="false"
    />
    {#if streaming}
      <button type="button" class="button" onclick={() => store.stop()}>Stop</button>
    {:else}
      {#if store.query}
        <button
          type="button"
          class="icon-button"
          aria-label="Clear"
          onclick={() => {
            store.typed('')
            field?.focus()
          }}
        >
          <Icon name="close" />
        </button>
      {/if}
      {#if store.query.trim() !== store.turn?.question || store.turn?.error}
        <button class="button main">Ask</button>
      {/if}
    {/if}
  </form>
{/if}

<style>
  .top {
    position: absolute;
    z-index: 1;
    inset: 0 0 auto;
    display: flex;
    align-items: center;
    height: var(--top-bar);
    padding: 0 var(--space-3);
  }

  /* Room for the window buttons. */
  :global([data-platform='mac']) .top {
    padding-left: 84px;
  }

  .plain {
    height: 32px;
    font-weight: 400;
  }

  .plain:not(:hover) {
    background: var(--glass);
  }

  .plain:hover:not(:disabled) {
    background: var(--thumb);
  }

  .record {
    margin-left: auto;
  }

  .pick {
    position: absolute;
    z-index: 2;
    top: var(--space-2);
    left: 50%;
    transform: translateX(-50%);
  }

  form {
    position: absolute;
    z-index: 2;
    top: var(--space-2);
    left: 50%;
    display: flex;
    align-items: center;
    gap: var(--space-2);
    width: min(440px, 100% - 2 * 180px);
    height: var(--field);
    padding: 0 6px 0 14px;
    border-radius: var(--radius-full);
    color: var(--ink-muted);
    transform: translateX(-50%);
    transition:
      top 180ms ease-out,
      width 180ms ease-out,
      height 180ms ease-out;
  }

  .home {
    top: calc(var(--home) - 64px);
    width: min(520px, 100% - 2 * var(--space-8));
    height: 64px;
    padding: 0 var(--space-3) 0 22px;
  }

  form:focus-within {
    box-shadow:
      var(--glass-edge),
      0 0 0 1.5px var(--accent);
  }

  /* The documents that the question is about. */
  .scope {
    display: flex;
    align-items: center;
    gap: var(--space-1);
    flex: none;
    max-width: 40%;
    height: var(--target-min);
    padding: 0 var(--space-2);
    border-radius: var(--radius-full);
    background: var(--fill);
    font: var(--meta);
    color: var(--ink);
  }

  .scope:hover {
    background: var(--fill-strong);
  }

  .scope span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  input {
    flex: 1;
    min-width: 0;
    height: 100%;
    padding: 0;
    border: 0;
    outline: 0;
    background: none;
    font: var(--reading);
    color: var(--ink);
    text-overflow: ellipsis;
  }

  .home input {
    font-size: 17px;
  }

  .home .main {
    height: var(--field);
    padding: 0 var(--space-6);
    font-size: 15px;
  }

  input::placeholder {
    color: var(--ink-muted);
    opacity: 1;
  }
</style>
