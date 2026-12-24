<script lang="ts" module>
  // One stroke, drawn on a 20 pixel grid.
  const PATHS = {
    search: 'M14.5 9a5.5 5.5 0 1 1-11 0 5.5 5.5 0 0 1 11 0zM13 13l4 4',
    meeting: 'M3 9v2M6.5 6v8M10 3.5v13M13.5 6.5v7M17 9v2',
    record:
      'M16.5 10a6.5 6.5 0 1 1-13 0 6.5 6.5 0 0 1 13 0zM11.5 10a1.5 1.5 0 1 1-3 0 1.5 1.5 0 0 1 3 0z',
    library: 'M3.5 5.5h13M3.5 10h13M3.5 14.5h13',
    choose: 'M6 8l4 4 4-4',
    back: 'M12 5l-5 5 5 5',
    settings: 'M3.5 6.5h7M14.5 6.5h2M14.5 6.5a2 2 0 1 1-4 0 2 2 0 0 1 4 0zM3.5 13.5h2M9.5 13.5h7M9.5 13.5a2 2 0 1 1-4 0 2 2 0 0 1 4 0z',
    close: 'M5 5l10 10M15 5L5 15',
    stop: 'M6 6h8v8H6z',
    pause: 'M7 5v10M13 5v10',
    resume: 'M7 5l8 5-8 5z',
    file: 'M6 3h5l4 4v10H6zM11 3v4h4',
    folder: 'M3 6h5l2 2h7v8H3z',
    lock: 'M5 9h10v8H5zM7 9V7a3 3 0 0 1 6 0v2',
    cloud: 'M6 15a3 3 0 0 1 0-6 4 4 0 0 1 8-1 3.5 3.5 0 0 1 0 7z',
    alert: 'M10 4l7 12H3zM10 9v3M10 14v.2',
  }
  export type IconName = keyof typeof PATHS
</script>

<script lang="ts">
  let { name, size = 16 }: { name: IconName; size?: number } = $props()
</script>

<svg width={size} height={size} viewBox="0 0 20 20" aria-hidden="true">
  <path d={PATHS[name]} />
</svg>

<style>
  svg {
    flex: none;
    fill: none;
    stroke: currentColor;
    stroke-width: 1.6;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
</style>
