<script lang="ts">
  // Whether the scanned pages of PDFs are searched, and the model for it.
  import Model from './Model.svelte'
  import type { Store } from './store.svelte'

  let { store }: { store: Store } = $props()
  const ready = $derived(store.setup?.scans?.ready)
</script>

<section>
  <h2>Scanned PDFs</h2>
  {#if ready}
    <p class="readable">
      Scanned pages are found by what they show. Answers cannot use them, because a scan has no
      text to read.
    </p>
  {:else}
    <p class="readable">
      Scanned pages have no text, so search cannot find them yet. This model finds them by what they
      show and runs on this computer. Each page takes a few seconds to read, once. PDFs outside your
      folders have to be added again after that.
    </p>
    <Model {store} part="scans" label="Get the model for scans" />
  {/if}
</section>

<style>
  section {
    padding: var(--space-3) 0;
    border-top: 1px solid var(--line);
  }

  p {
    margin: var(--space-2) 0;
    color: var(--ink-muted);
  }
</style>
