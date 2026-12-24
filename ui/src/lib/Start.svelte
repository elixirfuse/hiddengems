<script lang="ts">
  // First run, one thing at a time: the search model, then something to search.
  import Adding from './Adding.svelte'
  import FolderChoice from './FolderChoice.svelte'
  import FolderWork from './FolderWork.svelte'
  import Model from './Model.svelte'
  import Notice from './Notice.svelte'
  import type { Store } from './store.svelte'
  import { folderName } from './words'

  let { store }: { store: Store } = $props()
  const closed = $derived(
    store.folders.list.filter(({ state }) => state === 'notAllowed' || state === 'missing'),
  )
</script>

<section>
  <h1>Find what was said</h1>
  {#if !store.setup?.search.ready}
    <p>
      Search your files and recorded meetings in one place. First, get the search model. It runs on
      this computer and is downloaded once.
    </p>
    <Model {store} part="search" label="Get the search model" main />
    <button class="link" onclick={() => store.openSettings()}>Use a model on your own server</button>
  {:else}
    {#if store.folders.working}
      <p>You can search as soon as the first documents have been read.</p>
      <FolderWork {store} />
    {:else if store.folders.list.length}
      {#if closed.length}
        <p>hiddengems could not read {closed.map(({ shown }) => folderName(shown)).join(' and ')}.</p>
      {:else if !store.folders.problem}
        <p>There are no documents to search in your folders yet. They are added when they appear.</p>
      {/if}
      {#if store.folders.problem}<Notice message={store.folders.problem.message} />{/if}
      <button class="button main" onclick={() => store.openSettings()}>Show folders</button>
    {:else}
      <p>
        Choose the folders to search. hiddengems keeps up with new and changed documents in them. The
        originals are never changed.
      </p>
    {/if}
    {#if store.adding || store.added}<Adding {store} />{/if}
    {#if store.folders.status && !store.folders.list.length && !store.adding}
      <FolderChoice {store} />
    {/if}
  {/if}
</section>

<style>
  section {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--space-4);
    max-width: 440px;
    margin: 0 auto;
    padding-top: 24vh;
    text-align: center;
  }

  h1 {
    font: var(--display);
    letter-spacing: -0.01em;
  }

  p {
    font: var(--reading);
    color: var(--ink-muted);
    text-wrap: balance;
  }
</style>
