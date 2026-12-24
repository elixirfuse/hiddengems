<script lang="ts">
  // Whether speakers are told apart, and whether their voices are remembered.
  import type { Remember } from './backend'
  import Choice from './Choice.svelte'
  import Model from './Model.svelte'
  import type { Store } from './store.svelte'

  let { store }: { store: Store } = $props()
  const CHOICES: { value: Remember; name: string }[] = [
    { value: 'meeting', name: 'Tell apart' },
    { value: 'remember', name: 'Remember voices' },
    { value: 'off', name: 'Off' },
  ]
  const EXPLAINED: Record<Remember, string> = {
    meeting: 'Each meeting has its own Speaker 1 and Speaker 2. Nothing about a voice is stored.',
    remember:
      'A fingerprint of each voice is stored on this computer, so that a name you give once is found again, and a few seconds of a voice until it has a name. Ask the others before you turn this on.',
    off: 'Transcripts only say what came from your microphone and what from this computer.',
  }
  const saved = $derived(store.remembering!)
  const choice = $derived(saved.choice || 'meeting')
</script>

<section>
  <div class="row">
    <h2>Speakers</h2>
    <Choice
      label="Speakers"
      options={CHOICES}
      disabled={!!saved.fixedBy}
      bind:value={() => choice, (value) => void store.chooseRemembering(value)}
    />
  </div>
  <p class="readable">
    {EXPLAINED[choice]}
    {#if saved.fixedBy}{saved.fixedBy} is set on this computer and decides this.{/if}
  </p>
  {#if saved.voices}
    <p class="readable">
      {saved.voices === 1 ? 'One voice is' : `${saved.voices} voices are`} remembered.
      <button class="link" onclick={() => store.forgetVoices()}>Forget all voices</button>
    </p>
  {/if}
  {#if !store.setup?.speakers.ready && choice !== 'off'}
    <Model {store} part="speakers" label="Get the speaker model" />
  {/if}
</section>

<style>
  section {
    padding: var(--space-3) 0;
    border-top: 1px solid var(--line);
  }

  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }

  p {
    margin-bottom: var(--space-2);
    color: var(--ink-muted);
  }
</style>
