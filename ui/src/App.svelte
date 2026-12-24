<script lang="ts">
  import Adding from './lib/Adding.svelte'
  import Answer from './lib/Answer.svelte'
  import Ask from './lib/Ask.svelte'
  import FolderWork from './lib/FolderWork.svelte'
  import Library from './lib/Library.svelte'
  import Matches from './lib/Matches.svelte'
  import Meeting from './lib/Meeting.svelte'
  import Notice from './lib/Notice.svelte'
  import Rebuild from './lib/Rebuild.svelte'
  import RecordingBar from './lib/RecordingBar.svelte'
  import Settings from './lib/Settings.svelte'
  import Sheet from './lib/Sheet.svelte'
  import Start from './lib/Start.svelte'
  import type { Store } from './lib/store.svelte'
  import { count } from './lib/words'

  const EARLIER = 3

  let { store }: { store: Store } = $props()

  const files = $derived(store.items.filter((item) => !item.eventId).length)
  const meetings = $derived(store.items.length - files)
  const holding = $derived(
    [files && count(files, 'file'), meetings && count(meetings, 'meeting')]
      .filter(Boolean)
      .join(' and '),
  )
  // Everything that leaves this computer, or the promise that nothing does.
  const kept = $derived.by(() => {
    const { services = [], speechService } = store.setup ?? {}
    const sent = [
      services.length && `Text is sent to ${services.join(' and ')}.`,
      speechService && `Recordings are sent to ${speechService}.`,
    ].filter(Boolean)
    return sent.length ? `. ${sent.join(' ')}` : ', kept on this computer'
  })
  const earlier = $derived(
    store.turns.map(({ question }, index) => ({ question, index })).slice(-EARLIER).toReversed(),
  )
</script>

{#if store.broken}
  <main class="broken">
    <h1>hiddengems could not start</h1>
    <p class="readable">{store.broken.message}</p>
    <p>Fix that, then open hiddengems again. Your library has not been changed.</p>
  </main>
{:else}
  <div class={['window', store.sheet && 'with-sheet', store.recording && 'recording']}>
    <main>
      <Ask {store} />

      <div class={['page', store.watching && store.recording && 'live']}>
        <div class="column">
          {#if store.notice}
            <div class="notice">
              <Notice message={store.notice.message} onclose={() => (store.notice = null)} />
            </div>
          {/if}

          {#if store.otherModel || store.rebuilding}
            <div class="notice"><Rebuild {store} /></div>
          {/if}

          {#if !store.loaded}
            <!-- Reading the library takes a few milliseconds; a spinner would only flash. -->
          {:else if store.page === 'library'}
            <Library {store} />
          {:else if store.page === 'settings'}
            <Settings {store} />
          {:else if store.watching && (store.recording || store.wantsSpeech)}
            <Meeting {store} />
          {:else if !store.ready}
            <Start {store} />
          {:else if store.turn}
            {#key store.shown}<Answer {store} turn={store.turn} />{/key}
          {:else if store.query.trim()}
            {#if store.searchError}
              {#if store.searchError.kind !== 'other_model'}
                <Notice message={store.searchError.message} />
              {/if}
            {:else if store.matches.length}
              <h1 class="unseen">Closest passages</h1>
              <Matches {store} matches={store.matches} query={store.searched} />
            {:else if store.searched}
              <p class="hint">Nothing matches yet. Keep typing, or press Return to ask anyway.</p>
            {:else if !store.setup?.liveSearch}
              <p class="hint">Press Return to ask.</p>
            {/if}
          {/if}
        </div>
      </div>

      {#if store.home}
        <div class="under">
          {#if store.adding || store.added}
            <Adding {store} />
          {:else}
            <p>{holding}{kept}</p>
            <FolderWork {store} />
          {/if}
          {#if earlier.length}
            <ul aria-label="Asked earlier">
              {#each earlier as { question, index } (index)}
                <li><button onclick={() => store.show(index)}>{question}</button></li>
              {/each}
            </ul>
          {/if}
        </div>
      {/if}

      {#if store.recording}<RecordingBar {store} recording={store.recording} />{/if}
    </main>

    {#if store.sheet}
      {#key store.sheet.item.id}<Sheet {store} sheet={store.sheet} />{/key}
    {/if}
  </div>

  {#if store.dragging}
    <div class="drop"><p>Drop to add to your library</p></div>
  {/if}
{/if}

<style>
  .window {
    position: relative;
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    height: 100%;
    background: var(--backdrop);
  }

  .with-sheet {
    grid-template-columns: minmax(0, 1fr) var(--sheet-width);
  }

  main {
    position: relative;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
  }

  /* The page runs under the controls, and fades where it does. */
  .page {
    flex: 1;
    min-height: 0;
    padding: calc(var(--top-bar) + var(--space-6)) var(--space-8) var(--space-8);
    overflow-y: auto;
    -webkit-mask-image: linear-gradient(#0000, #0006 32px, #000 72px);
    mask-image: linear-gradient(#0000, #0006 32px, #000 72px);
  }

  .recording .page {
    padding-bottom: calc(var(--recording-bar) + var(--space-4));
  }

  /* The live transcript scrolls by itself, under its heading. */
  .recording .page.live {
    display: flex;
    flex-direction: column;
    padding-bottom: var(--recording-bar);
    overflow: hidden;
    container: page / inline-size;
  }

  .page.live .column {
    max-width: var(--column-live);
    flex: 1;
    display: flex;
    flex-direction: column;
    min-height: 0;
  }

  .page.live :global(section) {
    flex: 1;
  }

  .column {
    width: 100%;
    max-width: var(--column);
    margin: 0 auto;
  }

  .notice {
    margin-bottom: var(--space-4);
  }

  .hint {
    color: var(--ink-muted);
  }

  /* Hangs from the search field, which is placed over the page. */
  .under {
    position: absolute;
    top: var(--home);
    left: 50%;
    width: min(520px, 100% - 2 * var(--space-8));
    padding: var(--space-4) 22px;
    text-align: center;
    color: var(--ink-muted);
    transform: translateX(-50%);
  }

  .under ul {
    margin: var(--space-6) calc(-1 * var(--space-3)) 0;
  }

  .under li button {
    width: 100%;
    padding: 6px var(--space-3);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    border-radius: var(--radius-md);
  }

  .under li button:hover {
    background: var(--fill);
    color: var(--ink);
  }

  .broken {
    display: block;
    max-width: 560px;
    margin: 20vh auto 0;
    padding: 0 var(--space-8);
  }

  .broken h1 {
    font: var(--title);
  }

  .broken p {
    margin-top: var(--space-2);
    overflow-wrap: anywhere;
  }

  .drop {
    position: fixed;
    z-index: 10;
    inset: var(--space-3);
    display: grid;
    place-items: center;
    border: 2px dashed var(--border);
    border-radius: var(--radius-lg);
    background: var(--ground);
    opacity: 0.96;
    font: var(--title);
    pointer-events: none;
  }

  @media (max-width: 1400px) {
    .window {
      --sheet-width: 360px;
    }
  }

  /* No room beside the search field: the sheet lies over the page. */
  @media (max-width: 1179px) {
    .with-sheet {
      grid-template-columns: minmax(0, 1fr);
    }

    .with-sheet > :global(aside) {
      position: absolute;
      inset: 0 0 0 auto;
      z-index: 2;
      width: var(--sheet-width);
      border-left: 0;
      box-shadow: var(--shadow-panel);
    }

    /* Stop and save stays in reach, and out of the shadow. */
    .recording > :global(aside) {
      bottom: var(--recording-bar);
      clip-path: inset(0 0 0 -80px);
    }
  }

  @media (max-width: 900px) {
    .page {
      padding-inline: var(--space-6);
    }
  }
</style>
