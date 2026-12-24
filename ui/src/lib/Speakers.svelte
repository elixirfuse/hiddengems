<script lang="ts">
  // Who spoke in the open meeting. A name given here is used in every meeting of that voice.
  import type { Speaker } from './backend'
  import Icon from './Icon.svelte'
  import type { Store } from './store.svelte'

  let { store, speakers }: { store: Store; speakers: Speaker[] } = $props()
  let playing = $state<string | null>(null)
  let context: AudioContext | undefined
  let source: AudioBufferSourceNode | undefined

  function stop() {
    if (source) source.onended = null
    source?.stop()
    source = undefined
    playing = null
  }

  async function play(id: string) {
    const again = playing === id
    stop()
    if (again) return
    playing = id
    const sound = await store.voiceSample(id)
    if (!sound || playing !== id) {
      if (playing === id) playing = null
      return
    }
    context ??= new AudioContext()
    const buffer = await context.decodeAudioData(sound)
    if (playing !== id) return
    source = context.createBufferSource()
    source.buffer = buffer
    source.connect(context.destination)
    source.onended = () => (playing = null)
    source.start()
  }

  $effect(() => () => {
    stop()
    void context?.close()
  })
</script>

<ul aria-label="Speakers">
  {#each speakers as speaker (speaker.label)}
    <li>
      <input
        value={speaker.name}
        aria-label="Name of {speaker.name}"
        title={speaker.named || speaker.you ? '' : 'Type a name'}
        spellcheck="false"
        class={{ 'made-up': !speaker.named && !speaker.you }}
        onfocus={(event) => event.currentTarget.select()}
        onkeydown={(event) => event.key === 'Enter' && event.currentTarget.blur()}
        onchange={async (event) => {
          const input = event.currentTarget
          if (!input.value.trim() || !(await store.nameSpeaker(speaker.label, input.value))) {
            input.value = speaker.name
          }
        }}
      />
      {#if speaker.sample}
        <button
          class="icon-button"
          onclick={() => play(speaker.sample!)}
          aria-label={playing === speaker.sample ? 'Stop' : `Listen to ${speaker.name}`}
        >
          <Icon name={playing === speaker.sample ? 'stop' : 'resume'} />
        </button>
      {/if}
      {#if speaker.maybe}
        <button class="link" onclick={() => store.nameSpeaker(speaker.label, speaker.maybe!)}>
          Is this {speaker.maybe}?
        </button>
      {/if}
      {#if speaker.named || speaker.you}
        <button class="link" onclick={() => store.splitSpeaker(speaker.label)}>
          Not {speaker.you ? 'me' : 'them'}
        </button>
      {:else}
        <button class="link" onclick={() => store.nameSpeaker(speaker.label, 'You')}>
          This is me
        </button>
      {/if}
      {#if speaker.remembered && speaker.named && !speaker.you}
        <button
          class="link"
          title="Later meetings will not recognize this voice"
          onclick={() => store.forgetSpeaker(speaker.label)}
        >
          Forget voice
        </button>
      {/if}
    </li>
  {/each}
</ul>

<style>
  ul {
    max-height: 30vh;
    margin: var(--space-3) 0 0;
    padding: 0;
    overflow-y: auto;
    list-style: none;
  }

  li {
    display: flex;
    align-items: center;
    gap: var(--space-3);
    min-height: var(--control);
  }

  input {
    flex: 0 1 15ch;
    min-width: 0;
    height: var(--control);
    margin-left: calc(-1 * var(--space-1));
    padding: 0 var(--space-1);
    border: 0;
    border-radius: var(--radius-sm);
    background: none;
    font-weight: 600;
    text-overflow: ellipsis;
  }

  input:hover {
    background: var(--fill);
  }

  .link {
    flex: none;
    font: var(--meta);
  }

  .made-up {
    font-weight: 400;
  }
</style>
