<script lang="ts">
  // How the window looks, the language of answers, the folders, and where each model runs.
  import Choice from './Choice.svelte'
  import FolderSettings from './FolderSettings.svelte'
  import Ignored from './Ignored.svelte'
  import { answerLanguage, LANGUAGES } from './language.svelte'
  import ModelPlace from './ModelPlace.svelte'
  import Remembering from './Remembering.svelte'
  import Scans from './Scans.svelte'
  import Space from './Space.svelte'
  import type { Store } from './store.svelte'
  import { appearance, THEMES } from './theme.svelte'

  let { store }: { store: Store } = $props()
  const themes = THEMES.map((theme) => ({ value: theme, name: theme }))
</script>

<h1 class="unseen">Settings</h1>
<div class="row">
  <h2>Theme</h2>
  <Choice label="Theme" options={themes} bind:value={appearance.theme} />
</div>
<div class="row line">
  <h2>Answer language</h2>
  <Choice label="Answer language" options={[...LANGUAGES]} bind:value={answerLanguage.value} />
</div>

<FolderSettings {store} />
<Ignored {store} />

{#if store.settings}
  {#if store.settings.offline}
    <p class="offline readable">
      Offline mode is on in hiddengems.toml, so external servers and downloads are disabled.
    </p>
  {/if}
  <ModelPlace
    {store}
    part="search"
    title="Search"
    sent="The text of your files and your questions are"
  />
  {#if store.setup?.scans && store.setup.search.ready}<Scans {store} />{/if}
  <ModelPlace
    {store}
    part="answers"
    title="Answers"
    sent="Your questions and the passages that match them are"
  />
  <ModelPlace
    {store}
    part="speech"
    title="Speech to text"
    sent="Your recordings are"
  />
  {#if store.remembering}<Remembering {store} />{/if}
  {#if store.space}<Space {store} space={store.space} />{/if}
  <p class="file readable">Saved in {store.settings.file}. The hgem command reads it too.</p>
{/if}

<style>
  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding-bottom: var(--space-3);
  }

  .line {
    padding-top: var(--space-3);
    border-top: 1px solid var(--line);
  }

  .offline {
    margin-bottom: var(--space-3);
    color: var(--ink-muted);
  }

  .file {
    padding-top: var(--space-4);
    border-top: 1px solid var(--line);
    font: var(--meta);
    color: var(--ink-muted);
    overflow-wrap: anywhere;
  }
</style>
