<script lang="ts">
  // Files being read, and what came of it.
  import type { Store } from './store.svelte'
  import { count } from './words'

  let { store }: { store: Store } = $props()
  const report = $derived(store.added)
  const summary = $derived.by(() => {
    if (!report) return ''
    const said = []
    if (report.added) said.push(`Added ${count(report.added, 'file')}.`)
    if (report.unchanged) said.push(`${count(report.unchanged, 'file')} already here.`)
    if (!said.length && !report.failed.length) said.push('No documents found there.')
    if (report.stopped) said.push('Stopped before the rest.')
    return said.join(' ')
  })
</script>

{#if store.adding}
  <div class="adding" role="status">
    <div class="said">
      <span>
        {#if store.adding.total === null}
          Looking for documents
        {:else}
          Reading {Math.min(store.adding.done + 1, store.adding.total)} of {store.adding.total.toLocaleString()}
        {/if}
      </span>
      <button class="link" onclick={() => store.stopAdding()}>Stop</button>
    </div>
    <progress max={store.adding.total || 1} value={store.adding.done}></progress>
    <small>{store.adding.name || '\u00a0'}</small>
  </div>
{:else if report}
  <div class="adding" role="status">
    <div class="said">
      <span>{summary}</span>
      <button class="link" onclick={() => (store.added = null)}>Done</button>
    </div>
    {#if report.failed.length}
      <details>
        <summary>{count(report.failed.length, 'file')} could not be read</summary>
        <ul class="readable">
          {#each report.failed as { name, message }}
            <li><strong>{name}</strong> {message}</li>
          {/each}
        </ul>
      </details>
    {/if}
    {#if report.partly.length}
      <details>
        <summary>
          {count(report.partly.reduce((sum, { pages }) => sum + pages, 0), 'scanned page')} not read
        </summary>
        <ul class="readable">
          {#each report.partly as { name, pages }}
            <li><strong>{name}</strong> {count(pages, 'page')}</li>
          {/each}
        </ul>
        {#if store.setup?.scans && !store.setup.scans.ready}
          <p>
            Search cannot find what these pages say.
            <button class="link" onclick={() => store.openSettings()}>Get the model for scans</button>
          </p>
        {/if}
      </details>
    {/if}
  </div>
{/if}

<style>
  .adding {
    width: 100%;
    text-align: left;
  }

  .said {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-3);
    font-variant-numeric: tabular-nums;
  }

  progress {
    width: 100%;
    margin: var(--space-1) 0 var(--space-2);
  }

  small {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font: var(--meta);
    color: var(--ink-muted);
  }

  p {
    font: var(--meta);
    color: var(--ink-muted);
  }

  summary {
    display: flex;
    align-items: center;
    min-height: var(--target-min);
    color: var(--ink-muted);
  }

  ul {
    max-height: 140px;
    overflow-y: auto;
    font: var(--meta);
    color: var(--ink-muted);
    overflow-wrap: anywhere;
  }

  strong {
    color: var(--ink);
  }
</style>
