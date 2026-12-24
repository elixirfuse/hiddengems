<script lang="ts">
  import type { Snippet } from 'svelte'
  import Icon from './Icon.svelte'

  let {
    message,
    onclose,
    children,
  }: { message: string; onclose?: () => void; children?: Snippet } = $props()
</script>

<div class="notice" role="alert">
  <Icon name="alert" />
  <p class="readable">{message}</p>
  {@render children?.()}
  {#if onclose}
    <button class="icon-button" onclick={onclose} aria-label="Dismiss"><Icon name="close" /></button>
  {/if}
</div>

<style>
  .notice {
    display: flex;
    align-items: center;
    gap: var(--space-2);
    min-height: 36px;
    padding: var(--space-1) var(--space-1) var(--space-1) var(--space-3);
    border-radius: var(--radius-md);
    background: var(--fill);
  }

  .notice > :global(.link) {
    margin-right: var(--space-2);
  }

  p {
    flex: 1;
    min-width: 0;
    padding: 5px 0;
    overflow-wrap: anywhere;
  }
</style>
