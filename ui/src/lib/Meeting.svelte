<script lang="ts">
  import Model from './Model.svelte'
  import Notes from './Notes.svelte'
  import Notice from './Notice.svelte'
  import type { Store } from './store.svelte'
  import { clock } from './words'

  /** Only macOS asks for permission, and it does not say when it was refused. */
  const QUIET =
    document.documentElement.dataset.platform === 'mac'
      ? "If others on a call are already speaking, allow hiddengems under Screen & System Audio Recording in your system's privacy settings."
      : 'If others on a call are already speaking, check which output the call uses.'

  let { store }: { store: Store } = $props()
  const recording = $derived(store.recording)
  const hears = $derived(
    recording?.system === 'off'
      ? "Hears this computer's microphone only. On a call, use speakers, not headphones."
      : recording?.system === 'quiet'
        ? `Hears the microphone, but nothing from this computer so far. ${QUIET}`
        : 'Hears the microphone and what this computer plays. On a call, use headphones so that nothing is written down twice.',
  )
  let list: HTMLElement | undefined = $state()

  // New lines stay in view, unless the reader has scrolled back.
  let following = true
  $effect(() => {
    void recording?.lines.length
    if (following && list) list.scrollTop = list.scrollHeight
  })
</script>

{#if recording}
  <section>
    <h1>Live transcript</h1>
    {#if recording.blocked}
      <Notice
        message="The microphone is silent. Allow hiddengems under Microphone in your system's privacy settings, or check that the microphone is not muted."
      />
    {:else if recording.failed}
      <Notice
        message="The recording stopped because it could not be saved. What was written until then is kept. Stop it here, then start a new one."
      />
    {:else if recording.ended}
      <Notice
        message="The microphone was disconnected. What was said until then is kept; stop to save it."
      />
    {:else if recording.microphoneLost}
      <Notice
        message="The microphone was disconnected. What this computer plays is still recorded."
      />
    {/if}
    {#if recording.unwritten}
      <Notice message={recording.unwritten.message} />
    {/if}
    <p class="hears">{hears}</p>
    {#if store.remembering?.ready && !store.remembering.choice}
      <div class="question">
        <p>
          Recognize voices in later meetings? hiddengems would store a fingerprint of each voice on
          this computer, so that a name you give once is found again, and a few seconds of a voice
          until it has a name. Ask the others first.
        </p>
        <button class="button" onclick={() => store.chooseRemembering('remember')}>
          Remember voices
        </button>
        <button class="button" onclick={() => store.chooseRemembering('meeting')}>
          Only tell them apart
        </button>
      </div>
    {/if}

    <div class="both">
      <div
        class="lines readable"
        bind:this={list}
        onscroll={() =>
          (following = !!list && list.scrollHeight - list.scrollTop - list.clientHeight < 40)}
        aria-live="polite"
      >
        {#each recording.lines as line, index (index)}
          <p><time>{clock(line.startMs)}</time><span
              >{#if line.speaker}<b>{line.speaker}</b>{' '}{/if}{line.text}</span
            ></p>
        {:else}
          {#if !recording.blocked && !recording.ended && !recording.unwritten}
            <p class="hint">Words appear here a moment after each sentence ends.</p>
          {/if}
        {/each}
      </div>
      <div class="notes">
        <Notes {store} notes={store.notesOf(recording.eventId)} live />
      </div>
    </div>
  </section>
{:else if store.wantsSpeech}
  <section>
    <h1>Turn speech into text{store.setup?.speechService ? '' : ' on this computer'}</h1>
    <p class="lead">
      {#if store.setup?.speechService}
        Your recordings are sent to {store.setup.speechService}, which writes them down.
        {store.setup.speech.ready
          ? 'Press Record whenever your meeting starts.'
          : 'A small model that notices when someone speaks is downloaded once.'}
      {:else if store.setup?.speech.ready}
        The speech model is ready. Press Record whenever your meeting starts.
      {:else}
        Recording needs a speech model. It is downloaded once and does its work on this computer.
      {/if}
    </p>
    {#if !store.setup?.speech.ready}
      <Model {store} part="speech" label="Get the speech model" main />
    {/if}
  </section>
{/if}

<style>
  section {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    min-height: 0;
  }

  section > :global(.button) {
    align-self: flex-start;
  }

  h1 {
    font: var(--title);
  }

  .hears {
    max-width: 68ch;
    font: var(--meta);
    color: var(--ink-muted);
  }

  .question {
    display: flex;
    flex-wrap: wrap;
    max-width: 68ch;
    gap: var(--space-2);
    padding: var(--space-3) 0;
  }

  .question p {
    width: 100%;
  }

  .lead {
    max-width: 60ch;
    margin-bottom: var(--space-2);
    color: var(--ink-muted);
  }

  /* Side by side where there is room for two columns that are wide enough to read. */
  .both {
    flex: 1;
    display: grid;
    grid-template: minmax(0, 1fr) minmax(120px, 34%) / minmax(0, 1fr);
    min-height: 0;
    margin-top: var(--space-2);
    border-top: 1px solid var(--line);
  }

  .notes {
    min-height: 0;
    padding: var(--space-3) 0;
    border-top: 1px solid var(--line);
  }

  @container page (min-width: 760px) {
    .both {
      grid-template: minmax(0, 1fr) / minmax(0, 3fr) minmax(0, 2fr);
      gap: var(--space-8);
    }

    .notes {
      padding-top: var(--space-4);
      border-top: 0;
    }
  }

  .lines {
    min-height: 0;
    padding: var(--space-4) 0;
    overflow-y: auto;
    font: var(--reading);
  }

  .lines p {
    display: flex;
    gap: var(--space-3);
    max-width: 76ch;
    margin-bottom: var(--space-3);
  }

  .lines p > span {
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

  .hint {
    color: var(--ink-muted);
  }
</style>
