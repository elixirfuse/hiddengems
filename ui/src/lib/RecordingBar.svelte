<script lang="ts">
  // The meeting being recorded, and what is needed to finish it. It stays in view while
  // someone searches, so stopping is never more than one click away.
  import { untrack } from 'svelte'
  import Icon from './Icon.svelte'
  import type { Recording } from './backend'
  import type { Store } from './store.svelte'
  import { clock } from './words'

  let { store, recording }: { store: Store; recording: Recording } = $props()

  const trouble = $derived(
    recording.blocked
      ? 'The microphone is silent'
      : recording.failed
        ? 'The recording stopped'
        : recording.ended || recording.microphoneLost
          ? 'The microphone was disconnected'
          : recording.unwritten
            ? recording.unwritten.kind === 'late'
              ? 'The text is running late'
              : 'Speech is not being written down'
            : null,
  )

  /** The last few seconds of the microphone: a single level does not show that it hears. */
  let levels = $state.raw<number[]>(Array(16).fill(0))
  $effect(() => {
    const { level } = recording
    levels = [...untrack(() => levels).slice(1), level]
  })
</script>

<div class={['bar glass', recording.paused && 'paused']} role="group" aria-label="Recording">
  {#if trouble}
    <Icon name="alert" />
    <strong role="alert">{trouble}</strong>
  {:else}
    <i class="dot"></i>
    <input
      value={recording.name}
      onchange={async (event) => {
        const input = event.currentTarget
        if (!(await store.renameRecording(input.value))) input.value = recording.name
      }}
      aria-label="Meeting name"
      spellcheck="false"
    />
  {/if}
  <span class="levels" role="img" aria-label="Microphone level">
    {#each levels as level}<i style:--level={level}></i>{/each}
  </span>
  <span class="time">{recording.paused ? 'Paused ' : ''}{clock(recording.elapsedMs)}</span>
  <button class="button" aria-pressed={store.watching && store.page === 'search'} onclick={() => store.record()}>Transcript</button>
  {#if !recording.ended}
    <button
      class="button"
      disabled={store.recordingBusy !== null}
      onclick={() => store.pause(!recording.paused)}
    >
      <Icon name={recording.paused ? 'resume' : 'pause'} />{recording.paused ? 'Resume' : 'Pause'}
    </button>
  {/if}
  <button
    class="button stop"
    disabled={store.recordingBusy !== null}
    onclick={() => store.stopRecording()}
  >
    <Icon name="stop" />{store.recordingBusy === 'saving' ? 'Saving' : 'Stop and save'}
  </button>
</div>

<style>
  .bar {
    position: absolute;
    z-index: 1;
    bottom: var(--space-3);
    left: 50%;
    display: flex;
    align-items: center;
    gap: var(--space-3);
    width: min(680px, 100% - 2 * var(--space-3));
    height: 48px;
    padding: 0 10px 0 var(--space-4);
    border-radius: var(--radius-full);
    transform: translateX(-50%);
  }

  .dot {
    flex: none;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--record-ink);
    animation: breathe 1.6s ease-in-out infinite alternate;
  }

  .paused .dot {
    border-radius: 1px;
    background: var(--ink-muted);
    animation: none;
  }

  @keyframes breathe {
    to {
      opacity: 0.35;
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .dot {
      animation: none;
    }
  }

  input,
  strong {
    flex: 1;
    min-width: 0;
    font: var(--body-strong);
  }

  input {
    height: var(--target-min);
    margin-left: calc(-1 * var(--space-1));
    padding: 0 var(--space-1);
    border: 0;
    border-radius: var(--radius-sm);
    background: none;
    text-overflow: ellipsis;
  }

  input:hover {
    background: var(--fill);
  }

  .levels {
    flex: none;
    display: flex;
    align-items: center;
    gap: 2px;
    height: 20px;
  }

  .levels i {
    width: 2px;
    height: calc(2px + var(--level) * 18px);
    border-radius: 1px;
    background: var(--ink-muted);
  }

  .time {
    flex: none;
    font: var(--time);
    font-variant-numeric: tabular-nums;
    color: var(--record-ink);
  }

  .paused .time {
    color: var(--ink-muted);
  }

  .button[aria-pressed='true'] {
    background: var(--fill-strong);
  }

  /* The name needs the width more than a longer history does. */
  @media (max-width: 900px) {
    .levels i:nth-child(-n + 8) {
      display: none;
    }
  }
</style>
