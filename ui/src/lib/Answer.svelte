<script lang="ts">
  import { blocks, sources, type Part } from './answer'
  import type { Item } from './backend'
  import Matches from './Matches.svelte'
  import Model from './Model.svelte'
  import Notice from './Notice.svelte'
  import type { Store, Turn } from './store.svelte'
  import { about, count } from './words'

  let { store, turn }: { store: Store; turn: Turn } = $props()

  const drawn = $derived(blocks(turn.text, (id) => store.byId.has(id)))
  const cited = $derived(sources(drawn))
  /** A source keeps the number of its first mention. */
  const numbers = $derived(new Map(cited.map(({ id }, index) => [id, index + 1])))
  const others = $derived(turn.matches.filter((match) => !numbers.has(match.documentId)))
</script>

{#snippet words(text: string, bold: boolean)}
  {#if bold}<strong>{text}</strong>{:else}{text}{/if}
{/snippet}

{#snippet number(item: Item, claim: string)}
  <button
    class="number cite"
    title={item.name}
    aria-label="Source {numbers.get(item.id)}: {item.name}"
    onclick={() => store.openSource(turn, item.id, claim)}
  >
    {numbers.get(item.id)}
  </button>
{/snippet}

{#snippet run(parts: Part[])}
  {#each parts as part}
    {#if part.kind === 'text'}
      {@render words(part.text, part.bold)}
    {:else}
      <span class="held"
        >{@render words(part.text, part.bold)}{#each part.ids as id (id)}{@render number(
            store.byId.get(id)!,
            part.claim,
          )}{/each}</span
      >
    {/if}
  {/each}
{/snippet}

<article aria-busy={turn.streaming}>
  <!-- The field above already shows the question. -->
  <h1 class="unseen">{turn.question}</h1>

  <div class="answer readable" aria-live="polite">
    {#each drawn as block}
      {#if block.kind === 'item'}
        <p class="item">{@render run(block.parts)}</p>
      {:else if block.kind === 'heading'}
        <h2>{@render run(block.parts)}</h2>
      {:else}
        <p>{@render run(block.parts)}</p>
      {/if}
    {/each}
  </div>

  {#if cited.length && !turn.streaming}
    <ul class="sources" aria-label="Sources">
      {#each cited as { id, claim } (id)}
        {const item = $derived(store.byId.get(id)!)}
        <li>
          <button
            onclick={() => store.openSource(turn, id, claim)}
          >
            <span class="number">{numbers.get(id)}</span>
            <span class="name">{item.name}</span>
            <small>{about(item)}</small>
          </button>
        </li>
      {/each}
    </ul>
  {/if}

  {#if turn.streaming && !turn.text}
    <p class="working">Reading the closest passages</p>
  {/if}

  {#if turn.only.length && turn.basis}
    <p class="note">
      Only {turn.only.length > 2 ? count(turn.only.length, 'document') : turn.only.join(' and ')}
      {turn.only.length > 1 ? 'were' : 'was'} read for this.
    </p>
  {/if}
  {#if turn.basis === 'none' && turn.only.length}
    <p class="note">The answer is not in there.</p>
  {:else if turn.basis === 'none'}
    <p class="note">
      Your files and meetings do not answer this. Try the words they would use, or add the file that
      does.
    </p>
  {:else if turn.basis === 'general'}
    <p class="note">This is general knowledge. Nothing in your files or meetings was used.</p>
  {:else if turn.basis === 'library' && !cited.length}
    <p class="note">This answer names no source. Check it against the passages below.</p>
  {/if}

  {#if turn.error?.kind === 'needs_answers'}
    <div class="need">
      <p>
        The passages below already match your question. To have them read and summed up for you, get
        the answer model. It runs on this computer.
      </p>
      <Model {store} part="answers" label="Get the answer model" main />
      {#if store.setup?.answers.ready}
        <button class="button main" onclick={() => store.ask(turn.question)}>Answer it now</button>
      {/if}
    </div>
  {:else if turn.error?.kind === 'stopped'}
    <p class="note">Stopped. <button class="link" onclick={() => store.ask(turn.question)}>Try again</button></p>
  {:else if turn.error?.kind === 'other_model'}
    <!-- Until the update is done, the notice above the page says what to do. -->
    {#if !store.otherModel && !store.rebuilding}
      <div class="need">
        <p>Search is up to date again.</p>
        <button class="button main" onclick={() => store.ask(turn.question)}>Answer it now</button>
      </div>
    {/if}
  {:else if turn.error}
    <Notice message={turn.error.message}>
      <button class="link" onclick={() => store.ask(turn.question)}>Try again</button>
    </Notice>
  {/if}

  {#if others.length && !turn.streaming}
    {#if cited.length}
      <details>
        <summary>{count(others.length, 'more passage')}</summary>
        <Matches {store} matches={others} query={turn.question} />
      </details>
    {:else}
      <section><Matches {store} matches={others} query={turn.question} /></section>
    {/if}
  {/if}
</article>

<style>
  .answer {
    max-width: 68ch;
    font: var(--reading);
    overflow-wrap: anywhere;
  }

  .answer > * + * {
    margin-top: var(--space-3);
  }

  .answer h2 {
    margin-top: var(--space-6);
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

  .item + .item {
    margin-top: var(--space-1);
  }

  .held {
    white-space: nowrap;
  }

  .cite {
    margin-left: var(--space-1);
    vertical-align: 1px;
  }

  .sources {
    margin-top: var(--space-4);
    padding-top: var(--space-3);
    border-top: 1px solid var(--line);
  }

  .sources button {
    display: flex;
    align-items: center;
    gap: var(--space-2);
    max-width: 100%;
    min-height: var(--target-min);
    border-radius: var(--radius-sm);
  }

  .sources button:hover .number {
    background: var(--accent);
    color: var(--on-accent);
  }

  .name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  small {
    flex: none;
    font: var(--meta);
    color: var(--ink-muted);
  }

  .working,
  .note {
    max-width: 60ch;
    color: var(--ink-muted);
  }

  .answer + .note {
    margin-top: var(--space-3);
  }

  .need {
    max-width: 60ch;
  }

  .need p {
    margin-bottom: var(--space-3);
  }

  section,
  details {
    margin-top: var(--space-4);
  }

  summary {
    min-height: var(--target-min);
    color: var(--ink-muted);
  }
</style>
