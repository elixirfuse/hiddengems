<script lang="ts" generics="Name extends string">
  // One choice out of a few: click it, drag the thumb across, or swipe with two fingers.
  import Icon, { type IconName } from './Icon.svelte'

  let {
    label,
    options,
    value = $bindable(),
  }: { label: string; options: { name: Name; icon: IconName }[]; value: Name } = $props()

  /** Trackpad travel that moves one step. */
  const SWIPE = 40
  /** A swipe keeps sending events after the fingers lift. */
  const SWIPE_REST_MS = 220

  let box: HTMLElement
  const index = $derived(options.findIndex(({ name }) => name === value))
  /** Where the thumb is while it is held, in steps. */
  let held = $state<number | null>(null)
  let down: number | null = null
  let dragged = false

  function choose(step: number) {
    const at = Math.max(0, Math.min(options.length - 1, step))
    value = options[at]!.name
    // The arrow keys go on from here.
    if (box.contains(document.activeElement)) box.querySelectorAll('input')[at]!.focus()
  }

  function drag(event: PointerEvent) {
    if (down === null || (held === null && Math.abs(event.clientX - down) < 4)) return
    if (held === null) box.setPointerCapture(event.pointerId)
    dragged = true
    const { left, width } = box.getBoundingClientRect()
    const step = ((event.clientX - left) / width) * options.length - 0.5
    held = Math.max(0, Math.min(options.length - 1, step))
    choose(Math.round(held))
  }

  function release() {
    down = held = null
    if (dragged) setTimeout(() => (dragged = false), 0)
  }

  let travel = 0
  let rested = 0
  function swipe(event: WheelEvent) {
    if (Math.abs(event.deltaX) <= Math.abs(event.deltaY)) return
    event.preventDefault()
    if (event.timeStamp < rested) return
    travel += event.deltaX
    if (Math.abs(travel) < SWIPE) return
    choose(index + Math.sign(travel))
    travel = 0
    rested = event.timeStamp + SWIPE_REST_MS
  }
</script>

<div
  class={['pillbox glass', held !== null && 'held']}
  role="radiogroup"
  aria-label={label}
  tabindex="-1"
  bind:this={box}
  style:--count={options.length}
  style:--at={held ?? index}
  onpointerdown={(event) => {
    if (event.button !== 0) return
    down = event.clientX
    dragged = false
  }}
  onpointermove={drag}
  onpointerup={release}
  onpointercancel={release}
  onpointerleave={() => held === null && release()}
  onclickcapture={(event) => {
    // The click that ends a drag would pick whatever is under the pointer.
    if (dragged) event.preventDefault()
    dragged = false
  }}
  {@attach (node) => {
    // Svelte's own wheel handlers are passive and cannot stop the page moving.
    node.addEventListener('wheel', swipe, { passive: false })
    return () => node.removeEventListener('wheel', swipe)
  }}
>
  <i class="thumb"></i>
  {#each options as { name, icon } (name)}
    <label class={{ on: name === value }}>
      <input type="radio" name={label} value={name} bind:group={value} />
      <Icon name={icon} />{name}
    </label>
  {/each}
</div>

<style>
  .pillbox {
    position: relative;
    display: grid;
    grid-template-columns: repeat(var(--count), 114px);
    height: var(--field);
    padding: 3px;
    border-radius: var(--radius-full);
    touch-action: pan-y;
  }

  .thumb {
    position: absolute;
    top: 3px;
    bottom: 3px;
    left: 3px;
    width: calc((100% - 6px) / var(--count));
    border-radius: var(--radius-full);
    background: var(--thumb);
    box-shadow: var(--thumb-edge);
    transform: translateX(calc(var(--at) * 100%));
    transition: transform 220ms cubic-bezier(0.3, 1.3, 0.5, 1);
  }

  .held .thumb {
    transition: none;
  }

  label {
    position: relative;
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    border-radius: var(--radius-full);
    color: var(--ink-muted);
  }

  label:hover,
  .on {
    color: var(--ink);
  }

  .on {
    font-weight: 600;
  }

  input {
    position: absolute;
    inset: 0;
    appearance: none;
    outline: 0;
  }

  label:has(input:focus-visible) {
    outline: 2px solid var(--focus);
    outline-offset: -1px;
  }
</style>
