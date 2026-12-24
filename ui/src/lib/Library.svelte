<script lang="ts">
  // Everything that can be searched, on a page of its own.
  import AddButtons from './AddButtons.svelte'
  import Adding from './Adding.svelte'
  import { arrows } from './arrows'
  import FolderWork from './FolderWork.svelte'
  import Icon from './Icon.svelte'
  import type { Store } from './store.svelte'
  import { about } from './words'

  let { store }: { store: Store } = $props()

  const rows = $derived(
    store.view === 'All'
      ? store.items
      : store.items.filter((item) => (item.eventId !== null) === (store.view === 'Meetings')),
  )
</script>

<h1 class="unseen">Library</h1>
<div class="tools">
  <button class="settings" onclick={() => store.openSettings()}>
    <Icon name="settings" />Settings
  </button>
  <AddButtons {store} />
</div>

{#if store.adding || store.added}
  <div class="adding"><Adding {store} /></div>
{:else if store.folders.working}
  <div class="adding"><FolderWork {store} /></div>
{/if}

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<ul data-rows onkeydown={arrows}>
  {#each rows as item (item.id)}
    <li>
      <button
        aria-current={store.sheet?.item.id === item.id}
        title={item.name}
        onclick={() => store.open(item.id)}
      >
        <Icon name={item.eventId ? 'meeting' : 'file'} />
        <span>{item.name}</span>
        <small>{about(item)}</small>
      </button>
    </li>
  {:else}
    <li class="empty">
      {store.view === 'Meetings' ? 'Meetings you record appear here.' : 'Files you add appear here.'}
    </li>
  {/each}
</ul>

<style>
  .tools {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: var(--space-3);
  }

  .settings {
    display: flex;
    align-items: center;
    gap: 6px;
    height: var(--control);
    margin-left: calc(-1 * var(--space-2));
    padding: 0 var(--space-2);
    border-radius: var(--radius-full);
  }

  .settings:hover {
    background: var(--fill);
  }

  .adding {
    margin-bottom: var(--space-4);
  }

  li {
    /* Thousands of rows: only the ones in view are laid out. */
    content-visibility: auto;
    contain-intrinsic-size: auto 34px;
    margin: 0 calc(-1 * var(--space-3));
  }

  li button {
    display: flex;
    align-items: center;
    gap: var(--space-3);
    width: 100%;
    padding: var(--space-2) var(--space-3);
    text-align: left;
    border-radius: var(--radius-md);
  }

  li button:hover {
    background: var(--fill);
  }

  li button[aria-current='true'] {
    background: var(--fill-strong);
  }

  /* content-visibility clips anything drawn outside a row. */
  li button:focus-visible {
    outline-offset: -2px;
  }

  li button > :global(svg) {
    color: var(--ink-muted);
  }

  li span,
  small {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  li span {
    flex: 1;
    min-width: 0;
  }

  small {
    flex: none;
    max-width: 40%;
    font: var(--meta);
    color: var(--ink-muted);
  }

  .empty {
    padding: var(--space-2) var(--space-3);
    color: var(--ink-muted);
  }
</style>
