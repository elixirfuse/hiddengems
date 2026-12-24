<script lang="ts">
  // After a change of search model: the stored text gets new vectors.
  import Notice from './Notice.svelte'
  import type { Store } from './store.svelte'

  let { store }: { store: Store } = $props()
  const { done, total } = $derived(store.rebuilding ?? { done: 0, total: 0 })
</script>

{#if store.rebuilding}
  <div role="status">
    <p>
      <span>
        {#if total}
          Updating search, {done.toLocaleString()} of {total.toLocaleString()} passages
        {:else}
          Updating search
        {/if}
      </span>
      <button class="link" onclick={() => store.stopAdding()}>Stop</button>
    </p>
    <progress max={total || 1} value={done}></progress>
  </div>
{:else}
  <Notice message="Your files were read with another search model. Search works again after an update.">
    <button class="link" onclick={() => store.rebuild()}>Update search</button>
  </Notice>
{/if}

<style>
  p {
    display: flex;
    align-items: center;
    justify-content: space-between;
    font-variant-numeric: tabular-nums;
  }

  progress {
    width: 100%;
    margin-top: var(--space-1);
  }
</style>
