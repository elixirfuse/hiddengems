<script lang="ts">
  // What takes room on the disk, and how to get it back.
  import type { ModelName, Space } from './backend'
  import type { Store } from './store.svelte'
  import { size } from './words'

  let { store, space }: { store: Store; space: Space } = $props()
  const NAMES: Record<ModelName, string> = {
    search: 'Search model',
    answers: 'Answer model',
    speech: 'Speech model',
    speakers: 'Speaker model',
    scans: 'Model for scans',
  }
  const WITHOUT: Record<ModelName, string> = {
    search: 'Without it, nothing can be found or added.',
    answers: 'Without it, there are no answers, translations or completed notes.',
    speech: 'Without it, recordings cannot be written down.',
    speakers: 'Without it, speakers are not told apart.',
    scans: 'Without it, scanned pages are not read.',
  }
  let asked = $state<ModelName | null>(null)

  /** A model that a server of the user's has replaced can go without a loss. */
  function without(part: ModelName): string {
    const place = part === 'speakers' || part === 'scans' ? 'here' : store.settings?.[part].place
    return place === 'here' ? WITHOUT[part] : 'It is not in use now.'
  }
</script>

<section>
  <h2>Space on this computer</h2>
  <ul>
    {#each space.models as { part, bytes } (part)}
      <li>
        <span>{NAMES[part]}, {size(bytes)}</span>
        {#if asked === part}
          <p role="alert">{without(part)} It can be downloaded again.</p>
          <button
            class="button"
            disabled={store.freeing || !!store.download}
            onclick={async () => {
              await store.deletePart(part)
              asked = null
            }}
          >
            Delete the model
          </button>
          <button class="button" onclick={() => (asked = null)}>Keep</button>
        {:else}
          <button
            class="link"
            aria-label="Delete the {NAMES[part].toLowerCase()}"
            onclick={() => (asked = part)}>Delete</button
          >
        {/if}
      </li>
    {/each}
    <li>
      <span>
        Your library, {size(space.library)}{space.unused
          ? `. ${size(space.unused)} of it are left over from what was removed.`
          : ''}
      </span>
      {#if space.unused}
        <button class="link" disabled={store.freeing} onclick={() => store.freeSpace()}>
          Free up
        </button>
      {/if}
    </li>
  </ul>
</section>

<style>
  section {
    padding: var(--space-3) 0;
    border-top: 1px solid var(--line);
  }

  li {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-1) var(--space-2);
    min-height: var(--control);
    font-variant-numeric: tabular-nums;
  }

  span {
    flex: 1;
    color: var(--ink-muted);
  }

  p {
    width: 100%;
  }
</style>
