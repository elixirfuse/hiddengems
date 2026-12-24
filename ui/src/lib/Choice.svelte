<script lang="ts" generics="Value extends string">
  // A quiet menu: the choice as text, with a chevron.
  import Icon from './Icon.svelte'

  let {
    label,
    options,
    value = $bindable(),
    disabled = false,
  }: {
    label: string
    options: { value: Value; name: string }[]
    value: Value
    disabled?: boolean
  } = $props()
</script>

<span>
  <select aria-label={label} bind:value {disabled}>
    {#each options as option (option.value)}
      <option value={option.value}>{option.name}</option>
    {/each}
  </select>
  <Icon name="choose" />
</span>

<style>
  span {
    position: relative;
    display: flex;
    align-items: center;
    min-width: 0;
  }

  span > :global(svg) {
    position: absolute;
    right: var(--space-2);
    pointer-events: none;
  }

  select {
    min-width: 0;
    height: var(--control);
    padding: 0 28px 0 var(--space-2);
    border: 0;
    border-radius: var(--radius-full);
    appearance: none;
    background: none;
    font: inherit;
    color: inherit;
    text-overflow: ellipsis;
  }

  select:hover:not(:disabled) {
    background: var(--fill);
  }

  select:disabled {
    opacity: 0.5;
  }
</style>
