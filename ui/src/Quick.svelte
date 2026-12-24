<script lang="ts">
  import { arrows } from './lib/arrows'
  import Icon from './lib/Icon.svelte'
  import Notice from './lib/Notice.svelte'
  import type { Quick } from './lib/quick.svelte'
  import { about, excerpt, marked } from './lib/words'

  let { quick }: { quick: Quick } = $props()

  function down(event: KeyboardEvent) {
    if (event.key !== 'ArrowDown') return
    event.preventDefault()
    document.querySelector<HTMLElement>('li button')?.focus()
  }
</script>

<svelte:window
  onkeydown={(event) => {
    if (event.key === 'Escape') quick.close()
  }}
/>

{#snippet words(text: string)}
  {#each marked(text, quick.searched) as part}{#if part.hit}<mark>{part.text}</mark>{:else}{part.text}{/if}{/each}
{/snippet}

<main>
  <form
    onsubmit={(event) => {
      event.preventDefault()
      void quick.choose(null)
    }}
  >
    <Icon name="search" />
    <input
      {@attach (node) => node.focus()}
      type="text"
      value={quick.query}
      oninput={(event) => quick.typed(event.currentTarget.value)}
      onkeydown={down}
      disabled={quick.ready === false}
      placeholder="Search or ask a question"
      aria-label="Search or ask your files and meetings"
      autocomplete="off"
      autocorrect="off"
      spellcheck="false"
    />
    {#if quick.query.trim()}<button class="button main">Ask</button>{/if}
  </form>

  {#if quick.problem}
    <div class="said"><Notice message={quick.problem.message} /></div>
  {:else if quick.ready === false}
    <p class="said">There is nothing to search yet. Add files in the hiddengems window first.</p>
  {:else if quick.matches.length}
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <ul aria-label="Closest passages" onkeydown={arrows}>
      {#each quick.matches as match (`${match.documentId}/${match.ordinal}`)}
        {const item = $derived(quick.items.get(match.documentId)!)}
        <li>
          <button onclick={() => quick.choose(match)}>
            <Icon name={item.eventId ? 'meeting' : 'file'} />
            <span class="found">
              <strong>{@render words(item.name)}</strong>
              <span class="words">
                {#if match.scannedPage}Scanned page {match.scannedPage}{:else}{@render words(
                    excerpt(match.text, quick.searched),
                  )}{/if}
              </span>
            </span>
            <small>{about(item)}</small>
          </button>
        </li>
      {/each}
    </ul>
  {:else if quick.searched}
    <p class="said">Nothing matches. Press Return to ask anyway.</p>
  {/if}
</main>

<style>
  main {
    display: flex;
    flex-direction: column;
    height: 100%;
    background: var(--panel);
  }

  form {
    display: flex;
    align-items: center;
    gap: var(--space-2);
    flex: none;
    height: var(--top-bar);
    padding: 0 var(--space-3) 0 var(--space-4);
    border-bottom: 1px solid var(--line);
    color: var(--ink-muted);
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
  }

  input::placeholder {
    color: var(--ink-muted);
    opacity: 1;
  }

  ul {
    flex: 1;
    min-height: 0;
    padding: var(--space-1);
    overflow-y: auto;
  }

  li button {
    display: flex;
    align-items: flex-start;
    gap: var(--space-3);
    width: 100%;
    padding: var(--space-2) var(--space-3);
    text-align: left;
    border-radius: var(--radius-md);
  }

  li button:hover {
    background: var(--fill);
  }

  li button:focus-visible {
    outline-offset: -2px;
  }

  li button > :global(svg) {
    margin-top: 1px;
    color: var(--ink-muted);
  }

  .found {
    flex: 1;
    min-width: 0;
  }

  strong,
  .words {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  strong {
    font: var(--body-strong);
  }

  .words {
    color: var(--ink-muted);
  }

  small {
    flex: none;
    max-width: 40%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font: var(--meta);
    color: var(--ink-muted);
  }

  .said {
    padding: var(--space-3) var(--space-4);
    color: var(--ink-muted);
  }
</style>
