<script lang="ts">
  import Icon from './Icon.svelte'
  import type { Store } from './store.svelte'

  let { store }: { store: Store } = $props()
  const disabled = $derived(!store.setup?.search.ready || !!store.adding || !!store.rebuilding)
</script>

<div>
  <button class="button" disabled={disabled || store.folders.busy} onclick={() => store.choose(true)}>
    <Icon name="folder" />Add folder
  </button>
  <button class="button" {disabled} onclick={() => store.choose(false)}>
    <Icon name="file" />Add files
  </button>
</div>

<style>
  div {
    display: flex;
    gap: var(--space-2);
  }
</style>
