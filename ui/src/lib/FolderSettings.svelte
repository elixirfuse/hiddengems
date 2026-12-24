<script lang="ts">
  // The folders the library follows, on the settings page.
  import type { Folder } from './backend'
  import FolderWork from './FolderWork.svelte'
  import Icon from './Icon.svelte'
  import Notice from './Notice.svelte'
  import type { Store } from './store.svelte'
  import { count, folderCondition, folderName } from './words'

  let { store }: { store: Store } = $props()
  const folders = $derived(store.folders)
  let stopping = $state<string | null>(null)
  const mac = document.documentElement.dataset.platform === 'mac'

  async function stop(folder: Folder, removeDocuments: boolean) {
    await folders.unwatch(folder, removeDocuments)
    stopping = null
  }
</script>

<section aria-label="Folders">
  <div class="row">
    <h2>Folders</h2>
    <div class="actions">
      {#if folders.list.length}
        <button class="link" disabled={folders.working} onclick={() => folders.check()}>Check now</button>
      {/if}
      <button class="button" disabled={folders.busy} onclick={() => store.choose(true)}>
        <Icon name="folder" />Add folder
      </button>
    </div>
  </div>
  <p>
    {#if folders.list.length}
      Documents in these folders are in your library. Changes are followed while hiddengems is open.
    {:else}
      Add a folder to keep its documents in your library.
    {/if}
  </p>

  {#if folders.problem}<Notice message={folders.problem.message} />{/if}
  <FolderWork {store} />

  <ul>
    {#each folders.list as folder (folder.path)}
      <li>
        <Icon name="folder" />
        <div class="about">
          <strong>{folderName(folder.shown) || folder.shown}</strong>
          <small class="readable" title={folder.shown}>{folder.shown}</small>
          <small>{folderCondition(folder)}</small>
          {#if folder.state === 'notAllowed' && mac}
            <button class="link" onclick={() => folders.openPermissions()}>Open System Settings</button>
          {/if}
          {#if stopping === folder.path}
            <div class="stopping" role="alert">
              {#if folder.documents}
                <span>Keep its {count(folder.documents, 'document')} in the library?</span>
                <button class="button" disabled={folders.busy} onclick={() => stop(folder, false)}>Keep</button>
                <button class="button" disabled={folders.busy} onclick={() => stop(folder, true)}>
                  Remove from library
                </button>
              {:else}
                <button class="button" disabled={folders.busy} onclick={() => stop(folder, false)}>
                  Stop watching
                </button>
              {/if}
              <button class="link" onclick={() => (stopping = null)}>Cancel</button>
            </div>
          {/if}
        </div>
        {#if stopping !== folder.path}
          <button
            class="link"
            aria-label="Stop watching {folderName(folder.shown)}"
            onclick={() => (stopping = folder.path)}
          >
            Stop watching
          </button>
        {/if}
      </li>
    {/each}
  </ul>
  {#if folders.status?.delayed}
    <p>Some changes are not reported by the system. They are found by a check every 15 minutes.</p>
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
  .stopping {
    display: flex;
    align-items: center;
    gap: var(--space-3);
  }

  .row {
    justify-content: space-between;
  }

  .stopping {
    flex-wrap: wrap;
    gap: var(--space-2);
    padding-top: var(--space-2);
  }

  p,
  small {
    color: var(--ink-muted);
  }

  li {
    display: flex;
    align-items: flex-start;
    gap: var(--space-3);
    padding: var(--space-2) 0;
  }

  li > :global(svg) {
    margin-top: 1px;
    color: var(--ink-muted);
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
