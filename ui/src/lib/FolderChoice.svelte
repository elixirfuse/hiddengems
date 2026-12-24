<script lang="ts">
  // First run: which folders to search. Nothing is ticked, and nothing is opened before
  // "Add folders".
  import type { Store } from './store.svelte'

  let { store }: { store: Store } = $props()

  let others = $state<string[]>([])
  let ticked = $state<string[]>([])
  const NAMES = { documents: 'Documents', desktop: 'Desktop', downloads: 'Downloads' }
  const offered = $derived([
    ...store.folders.suggested.map(({ kind, path, shown }) => ({ name: NAMES[kind], path, shown })),
    ...others.map((path) => ({ name: path.split(/[\\/]/).filter(Boolean).pop() ?? path, path, shown: path })),
  ])
  const asks = document.documentElement.dataset.platform === 'mac'
  const services = $derived(store.setup?.services ?? [])

  async function another() {
    for (const path of await store.pick(true)) {
      if (!offered.some((folder) => folder.path === path)) others.push(path)
      if (!ticked.includes(path)) ticked.push(path)
    }
  }
</script>

<form
  onsubmit={(event) => {
    event.preventDefault()
    void store.folders.watch(ticked)
  }}
>
  <fieldset disabled={store.folders.busy}>
    <legend class="unseen">Folders to search</legend>
    {#each offered as { name, path, shown } (path)}
      <label>
        <input type="checkbox" value={path} bind:group={ticked} />
        <span>{name}</span>
        <small title={shown}>{shown}</small>
      </label>
    {/each}
  </fieldset>
  <button type="button" class="link" onclick={another}>Choose another folder</button>
  <p>
    {#if services.length}The text of these files is sent to {services.join(' and ')}.{/if}
    {#if asks}macOS may ask whether hiddengems can read them.{/if}
  </p>
  <div>
    <button class="button main" disabled={!ticked.length || store.folders.busy}>Add folders</button>
    <button type="button" class="button" disabled={!!store.adding} onclick={() => store.choose(false)}>
      Add files instead
    </button>
  </div>
</form>

<style>
  form {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--space-3);
    width: 100%;
  }

  fieldset {
    width: 100%;
    margin: 0;
    padding: 0;
    border: 0;
  }

  label {
    display: flex;
    align-items: center;
    gap: var(--space-3);
    padding: var(--space-2) var(--space-3);
    text-align: left;
    border-radius: var(--radius-md);
  }

  label:hover {
    background: var(--fill);
  }

  input {
    flex: none;
    width: 14px;
    height: 14px;
    margin: 0;
    /* What is chosen is grey here. Blue is for the next step. */
    accent-color: var(--ink-muted);
  }

  span {
    flex: none;
    max-width: 50%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  small {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    text-align: right;
    font: var(--meta);
    color: var(--ink-muted);
  }

  p {
    font: var(--meta);
    color: var(--ink-muted);
    text-wrap: balance;
  }

  div {
    display: flex;
    gap: var(--space-2);
  }
</style>
