<script lang="ts">
  // The notes of one meeting: a field, and below it the version completed from the transcript.
  import { blocks } from './answer'
  import Model from './Model.svelte'
  import Notice from './Notice.svelte'
  import type { MeetingNotes } from './meeting-notes.svelte'
  import type { Store } from './store.svelte'

  let {
    store,
    notes,
    live = false,
    focus = false,
  }: { store: Store; notes: MeetingNotes; live?: boolean; focus?: boolean } = $props()

  const completed = $derived(notes.writing ?? notes.completed?.text ?? '')
  const drawn = $derived(blocks(completed, () => false))

  // Whatever takes the field away, the last words are saved.
  $effect(() => {
    const leaving = notes
    return () => void leaving.save()
  })

  function start(node: HTMLTextAreaElement) {
    if (focus) node.focus()
  }
</script>

<section class={[live && 'live']} aria-label="Notes">
  <label for="notes-{notes.eventId}">Your notes</label>
  <textarea
    id="notes-{notes.eventId}"
    {@attach start}
    value={notes.text}
    disabled={!notes.loaded}
    placeholder={live ? 'A few words are enough' : ''}
    rows={live ? 1 : Math.min(12, Math.max(3, notes.text.split('\n').length))}
    oninput={(event) => notes.typed(event.currentTarget.value)}
    onblur={() => notes.save()}
  ></textarea>

  {#if notes.error?.kind === 'needs_answers'}
    <p>Completing them needs the answer model. It runs on this computer.</p>
    <Model {store} part="answers" label="Get the answer model" />
  {:else if notes.error}
    <Notice message={notes.error.message} onclose={() => (notes.error = null)} />
  {/if}

  {#if live}
    <p>After the meeting they can be completed from the transcript.</p>
  {:else}
    {#if notes.writing !== null}
      <p role="status">
        {notes.writing ? 'Completing your notes.' : 'Reading the transcript.'}
        <button class="link" onclick={() => notes.stop()}>Stop</button>
      </p>
    {:else if notes.completed?.current}
      <p>Completed from the transcript by the answer model. Check names and numbers.</p>
    {:else if notes.text.trim()}
      <button class="link" onclick={() => notes.complete()}>
        {notes.completed ? 'Complete them again' : 'Complete them from the transcript'}
      </button>
      {#if notes.completed}<p>Your notes have changed since the version below.</p>{/if}
    {/if}
    {#if drawn.length}
      <div class="completed readable">
        {#each drawn as block}
          <svelte:element this={block.kind === 'heading' ? 'h3' : 'p'} class={block.kind}>
            {#each block.parts as part}{#if part.bold}<strong>{part.text}</strong
                >{:else}{part.text}{/if}{/each}
          </svelte:element>
        {/each}
      </div>
    {/if}
  {/if}
</section>

<style>
  section {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: var(--space-2);
  }

  .live {
    height: 100%;
  }

  label {
    font: var(--body-strong);
  }

  textarea {
    width: 100%;
    padding: var(--space-2) var(--space-3);
    border: 1px solid var(--border);
    border-radius: var(--radius-md);
    background: var(--surface);
    font: var(--reading);
    color: var(--ink);
    resize: none;
    user-select: text;
    -webkit-user-select: text;
  }

  .live textarea {
    flex: 1;
    min-height: 0;
  }

  textarea::placeholder {
    color: var(--ink-muted);
    opacity: 1;
  }

  section > p {
    font: var(--meta);
    color: var(--ink-muted);
  }

  .completed {
    font: var(--reading);
    overflow-wrap: anywhere;
  }

  .completed > * + * {
    margin-top: var(--space-2);
  }

  h3 {
    font: inherit;
    font-weight: 600;
  }

  .item {
    position: relative;
    padding-left: var(--space-4);
  }

  .item::before {
    content: '';
    position: absolute;
    left: 2px;
    top: 10px;
    width: 4px;
    height: 4px;
    border-radius: 50%;
    background: var(--ink-muted);
  }
</style>
