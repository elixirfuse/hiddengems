<script lang="ts">
  // One model: on this computer, or on a server of your own.
  import type { Failure, PartName, Server } from './backend'
  import Choice from './Choice.svelte'
  import { onServerChosen } from './effects.svelte'
  import Model from './Model.svelte'
  import Notice from './Notice.svelte'
  import type { Store } from './store.svelte'
  import { outsideHost } from './words'

  /** Not a possible model name: the menu entry that opens a text field. */
  const TYPE_IT = '\n'

  let {
    store,
    part,
    title,
    sent,
  }: {
    store: Store
    part: PartName
    title: string
    sent: string
  } = $props()

  // One step in between, so that saving another model does not reset what is typed here.
  const saved = $derived(store.settings![part])
  // Until something is changed here, these follow what is saved.
  let place = $derived(saved.place)
  let baseUrl = $derived(saved.baseUrl)
  let model = $derived(saved.model)
  /** Null leaves the saved key alone, empty removes it. */
  let key = $derived<string | null>(saved && null)

  let offered = $state.raw<string[]>([])
  let typing = $state(false)
  let busy = $state(false)
  let done = $state(false)
  let problem = $state<Failure | null>(null)

  const places = $derived([
    { value: 'here' as const, name: 'This computer' },
    { value: 'server' as const, name: 'My own server' },
    ...(saved.place === 'other' ? [{ value: 'other' as const, name: 'Chosen in the file' }] : []),
  ])
  const changed = $derived(
    place !== saved.place ||
      (place === 'server' &&
        (baseUrl.trim() !== saved.baseUrl || model.trim() !== saved.model || key !== null)),
  )
  const host = $derived(outsideHost(baseUrl))
  const plainHttp = $derived(/^http:/i.test(baseUrl.trim()))
  /** A saved key belongs to its address. */
  const hasKey = $derived(saved.hasKey && baseUrl.trim() === saved.baseUrl)
  const listed = $derived(offered.length > 0 && !typing)
  const models = $derived([
    ...(model && !offered.includes(model) ? [model] : []),
    ...(model ? [] : ['']),
    ...offered,
    TYPE_IT,
  ])
  const nameOf = (value: string) =>
    value === TYPE_IT ? 'Type another name' : value || 'Choose a model'

  const server = (): Server => ({ baseUrl: baseUrl.trim(), model: model.trim(), key })

  let asked = 0
  let askedAt = ''
  async function list() {
    const ask = ++asked
    const target = baseUrl.trim()
    // Asking the same server again keeps the menu in place meanwhile.
    if (target !== askedAt) {
      offered = []
      typing = false
    }
    askedAt = target
    if (place !== 'server' || !target) return
    const found = await store.serverModels(part, server())
    if (ask === asked) offered = found
  }

  // What the server offers now, for a server that is already in use or just selected.
  onServerChosen(
    () => place,
    () => baseUrl,
    { chosen: () => void list(), left: () => (typing = false) },
  )

  $effect(() => {
    if (changed) done = false
    else problem = null
  })

  async function save() {
    if (busy) return
    busy = true
    problem = null
    problem = await store.saveSettings(part, place === 'server' ? server() : null)
    busy = false
    done = !problem
  }
</script>

<section aria-label={title}>
  <div class="row">
    <h2>{title}</h2>
    <Choice
      label="Where the model for {title.toLowerCase()} runs"
      options={places}
      bind:value={place}
      disabled={busy || !!saved.fixedBy}
    />
  </div>

  {#if saved.fixedBy}
    <p>{saved.fixedBy} is set on this computer and decides this.</p>
  {:else}
    {#if place === 'server' || changed || done}
      <form
        onsubmit={(event) => {
          event.preventDefault()
          void save()
        }}
      >
        {#if place === 'server'}
          <p>
            Any server with the OpenAI API, such as LM Studio, Ollama or vLLM.
            {#if host}
              {sent} sent to {host}{plainHttp ? ', without encryption' : ''}.
            {/if}
          </p>
          <label>
            Address
            <input
              type="text"
              bind:value={baseUrl}
              onchange={list}
              disabled={busy}
              placeholder="http://localhost:1234/v1"
              autocomplete="off"
              autocorrect="off"
              autocapitalize="off"
              spellcheck="false"
            />
          </label>
          <label>
            Key
            <input
              type="password"
              value={key ?? ''}
              oninput={(event) => (key = event.currentTarget.value.trim() ? event.currentTarget.value : null)}
              onchange={list}
              disabled={busy}
              placeholder={hasKey && key === null
                ? 'Saved in the system keychain'
                : 'Only if the server asks for one'}
              autocomplete="off"
            />
          </label>
          {#if hasKey && key === null}
            <button type="button" class="link" onclick={() => (key = '')}>Remove the saved key</button>
          {:else if hasKey && key === ''}
            <button type="button" class="link" onclick={() => (key = null)}>Keep the saved key</button>
          {/if}
          <label>
            Model
            {#if listed}
              <select
                value={model}
                disabled={busy}
                onchange={(event) => {
                  const chosen = event.currentTarget.value
                  if (chosen === TYPE_IT) typing = true
                  else model = chosen
                }}
              >
                {#each models as value (value)}<option {value}>{nameOf(value)}</option>{/each}
              </select>
            {:else}
              <input
                type="text"
                bind:value={model}
                disabled={busy}
                autocomplete="off"
                autocorrect="off"
                autocapitalize="off"
                spellcheck="false"
              />
            {/if}
          </label>
        {/if}

        {#if changed}
          {#if part === 'search' && store.items.length}
            <p>Search is then updated for the new model. Your files stay as they are.</p>
          {/if}
          <button
            class="button main"
            disabled={busy || place === 'other' || (place === 'server' && !(baseUrl.trim() && model.trim()))}
          >
            {busy ? 'Checking' : place === 'server' ? 'Check and save' : 'Save'}
          </button>
        {:else if done}
          <p role="status">{place === 'server' ? 'The server answered. Saved.' : 'Saved.'}</p>
        {/if}
      </form>
    {/if}
    {#if problem}
      <Notice message={problem.message} onclose={() => (problem = null)} />
    {/if}
    {#if saved.place === 'here' && place === 'here' && store.setup && !store.setup[part].ready}
      <Model {store} {part} label="Get the model" />
    {/if}
  {/if}
</section>

<style>
  section,
  form {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
  }

  section {
    padding: var(--space-3) 0 var(--space-4);
    border-top: 1px solid var(--line);
  }

  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }

  p {
    color: var(--ink-muted);
  }

  label {
    display: grid;
    grid-template-columns: 72px minmax(0, 1fr);
    align-items: center;
  }

  input,
  select {
    width: 100%;
    height: var(--control);
    padding: 0 var(--space-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-md);
    background: var(--surface);
    font: inherit;
    color: var(--ink);
  }

  input::placeholder {
    color: var(--ink-muted);
    opacity: 1;
  }

  .button,
  .link {
    align-self: flex-start;
  }

  .link {
    margin-left: 72px;
  }
</style>
