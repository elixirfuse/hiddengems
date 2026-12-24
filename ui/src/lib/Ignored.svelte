<script lang="ts">
  // What stays out of the library, on the settings page.
  import Icon from './Icon.svelte'
  import type { Ignored, IgnoreRule } from './backend'
  import type { Store } from './store.svelte'
  import { count, folderName } from './words'

  let { store }: { store: Store } = $props()
  const folders = $derived(store.folders)
  let pattern = $state('')

  // `hgem ignore` can have changed the list since.
  $effect(() => void store.folders.refreshIgnored())

  const short = ({ kind }: IgnoreRule, shown: string) =>
    kind === 'path' ? folderName(shown) || shown : shown

  function explained({ kind, shown }: Ignored): string {
    if (kind === 'path') return shown
    return shown.endsWith('/')
      ? 'Every folder with such a name'
      : 'Every file and folder with such a name'
  }

  async function choose(folder: boolean) {
    const paths = await store.pick(folder)
    await folders.considerIgnoring(paths.map((rule): IgnoreRule => ({ kind: 'path', rule })))
  }

  async function add(event: SubmitEvent) {
    event.preventDefault()
    const rule = pattern.trim()
    if (rule && (await folders.considerIgnoring([{ kind: 'pattern', rule }]))) pattern = ''
  }
</script>

<section aria-label="Ignored">
  <div class="row">
    <h2>Ignored</h2>
    <div class="actions">
      <button class="button" disabled={folders.busy} onclick={() => choose(true)}>
        <Icon name="folder" />Ignore folder
      </button>
      <button class="button" disabled={folders.busy} onclick={() => choose(false)}>
        <Icon name="file" />Ignore file
      </button>
    </div>
  </div>
  <p>These stay out of your library, also inside the folders above.</p>

  <form onsubmit={add}>
    <label for="ignore-pattern">By name</label>
    <input
      id="ignore-pattern"
      type="text"
      bind:value={pattern}
      placeholder="*.csv or drafts/"
      autocomplete="off"
      autocorrect="off"
      autocapitalize="off"
      spellcheck="false"
    />
    <button class="button" disabled={folders.busy || !pattern.trim()}>Ignore</button>
  </form>

  {#if folders.toIgnore}
    <div class="asking" role="alert">
      <span class="readable">
        {folders.toIgnore.accepted.map((one) => short(one, one.rule)).join(', ')}:
        {count(folders.toIgnore.documents, 'document')}
        {folders.toIgnore.documents === 1 ? 'leaves' : 'leave'} the library. The files stay on disk.
      </span>
      <button
        class="button"
        disabled={folders.busy}
        onclick={() => folders.ignore(folders.toIgnore!.accepted)}
      >
        Remove from library
      </button>
      <button class="link" onclick={() => (folders.toIgnore = null)}>Cancel</button>
    </div>
  {/if}

  {#if folders.ignored.length}
    <ul>
      {#each folders.ignored as one (one.kind + one.rule)}
        <li>
          <div class="about">
            <strong>{short(one, one.shown)}</strong>
            <small class="readable">
              {explained(one)}
            </small>
          </div>
          <button
            class="link"
            aria-label="Stop ignoring {short(one, one.shown)}"
            disabled={folders.busy}
            onclick={() => folders.stopIgnoring(one)}
          >
            Stop ignoring
          </button>
        </li>
      {/each}
    </ul>
  {/if}
</section>

<style>
  section {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    padding: var(--space-3) 0 var(--space-4);
    border-top: 1px solid var(--line);
  }

  .row,
  .actions,
  .asking,
  form {
    display: flex;
    align-items: center;
    gap: var(--space-3);
  }

  .row {
    justify-content: space-between;
  }

  .actions,
  .asking {
    gap: var(--space-2);
  }

  .asking {
    flex-wrap: wrap;
  }

  p,
  label,
  small {
    color: var(--ink-muted);
  }

  label {
    flex: none;
  }

  input {
    flex: 1;
    min-width: 0;
    height: var(--control);
    padding: 0 var(--space-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-md);
    background: var(--surface);
    color: var(--ink);
  }

  input::placeholder {
    color: var(--ink-muted);
    opacity: 1;
  }

  li {
    display: flex;
    align-items: flex-start;
    gap: var(--space-3);
    padding: var(--space-2) 0;
  }

  .about {
    flex: 1;
    min-width: 0;
  }

  strong,
  small {
    display: block;
    overflow-wrap: anywhere;
  }

  small {
    font: var(--meta);
  }

  li .link {
    flex: none;
  }
</style>
