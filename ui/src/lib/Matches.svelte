<script lang="ts">
  import { arrows } from './arrows'
  import type { Match } from './backend'
  import Icon from './Icon.svelte'
  import type { Store } from './store.svelte'
  import { about, excerpt, marked } from './words'

  let { store, matches, query }: { store: Store; matches: Match[]; query: string } = $props()
  const known = $derived(matches.filter((match) => store.byId.has(match.documentId)))
</script>

{#snippet words(text: string)}
  {#each marked(text, query) as part}{#if part.hit}<mark>{part.text}</mark>{:else}{part.text}{/if}{/each}
{/snippet}

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<ul data-results onkeydown={arrows}>
  {#each known as match (`${match.documentId}/${match.ordinal}`)}
    {const item = $derived(store.byId.get(match.documentId)!)}
    <li>
      <button
        onclick={() => store.openMatch(match, query)}
      >
        <Icon name={item.eventId ? 'meeting' : 'file'} />
        <span class="found">
          <strong>{@render words(item.name)}</strong>
          <span class="words">
            {#if match.scannedPage}Scanned page {match.scannedPage}{:else}{@render words(
                excerpt(match.text, query),
              )}{/if}
          </span>
        </span>
        <small>{about(item)}</small>
      </button>
    </li>
  {/each}
</ul>

<style>
  button {
    display: flex;
    align-items: flex-start;
    gap: var(--space-3);
    /* The hover wash reaches past the text, which stays on the column edge. */
    width: calc(100% + 2 * var(--space-3));
    margin: 0 calc(-1 * var(--space-3));
    padding: var(--space-2) var(--space-3);
    text-align: left;
    border-radius: var(--radius-md);
  }

  button:hover {
    background: var(--fill);
  }

  button > :global(svg) {
    margin-top: 1px;
    color: var(--ink-muted);
  }

  .found {
    flex: 1;
    min-width: 0;
  }

  strong {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font: var(--body-strong);
  }

  .words {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    overflow: hidden;
    max-width: 68ch;
    margin: 2px 0 0 -1px;
    padding-left: 1px;
    color: var(--ink-muted);
    overflow-wrap: anywhere;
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
</style>
