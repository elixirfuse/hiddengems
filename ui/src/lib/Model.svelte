<script lang="ts">
  // The button that fetches one model, and its progress once pressed.
  import type { ModelName } from './backend'
  import Notice from './Notice.svelte'
  import type { Store } from './store.svelte'
  import { size } from './words'

  let {
    store,
    part,
    label,
    main = false,
  }: { store: Store; part: ModelName; label: string; main?: boolean } = $props()
  const bytes = $derived(store.setup?.[part]?.bytes ?? 0)
  const active = $derived(store.download?.part === part ? store.download : null)
  const problem = $derived(
    store.downloadError?.part === part && !store.download ? store.downloadError : null,
  )
  const errorMessage = $derived(
    !problem
      ? ''
      : problem.kind === 'offline'
        ? problem.message
        : `${problem.message.replace(/\.$/, '')}. What has arrived is kept, so trying again continues from there.`,
  )
</script>

{#if active}
  <div class="progress">
    <progress max={active.total || 1} value={active.done} aria-label={label}></progress>
    <span>{size(active.done)} of {size(active.total)}</span>
    <button class="link" onclick={() => store.pauseDownload()}>Pause</button>
  </div>
{:else}
  <button
    class={['button', main && 'main']}
    disabled={!!store.download}
    onclick={() => store.get(part)}
  >
    {label}{bytes ? ` (${size(bytes)})` : ''}
  </button>
{/if}
{#if problem}
  <div class="error">
    <Notice message={errorMessage} onclose={() => (store.downloadError = null)} />
  </div>
{/if}

<style>
  .progress {
    display: flex;
    align-items: center;
    gap: var(--space-3);
    min-height: var(--control);
    font-variant-numeric: tabular-nums;
  }

  progress {
    width: 200px;
  }

  .error {
    margin-top: var(--space-3);
  }
</style>
