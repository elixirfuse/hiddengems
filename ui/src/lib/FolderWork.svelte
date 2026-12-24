<script lang="ts">
  // One quiet line while watched folders are read. Nothing when there is nothing to say.
  import type { Store } from './store.svelte'
  import { folderWork } from './words'

  let { store }: { store: Store } = $props()
  const said = $derived(folderWork(store.folders.status, !!store.recording))
</script>

{#if said}<p role="status">{said}</p>{/if}

<style>
  p {
    color: var(--ink-muted);
    font-variant-numeric: tabular-nums;
  }
</style>
