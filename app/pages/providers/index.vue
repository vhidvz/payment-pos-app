<template>
  <div ref="root">
    <PageHeader
      kicker="Providers · 02"
      title="Interchangeable engines."
      lede="Each reader is a terminal under a name your pages call — /api/v1/providers/{name}/… — and one of them is active. A PC may hold several, two Saman readers included: say, one for online orders and the shop's own at the counter."
    >
      <template #actions>
        <NuxtLink to="/guide#terminal" class="btn-ghost">Connecting a terminal</NuxtLink>
      </template>
    </PageHeader>

    <div class="grid gap-5 lg:grid-cols-2">
      <GlassCard v-for="p in providers" :key="p.id" data-reveal class="hover-glow flex flex-col">
        <div class="mb-3 flex items-start justify-between gap-3">
          <div>
            <h2 class="display text-2xl text-paper">{{ p.name }}</h2>
            <p class="mt-0.5 text-xs text-paper-mute">{{ p.vendor }}<span v-if="p.model"> · {{ p.model }}</span> · v{{ p.version }}</p>
            <p class="mt-2 text-xs text-paper-dim">Reader name <code class="font-mono text-brass-400">{{ p.id }}</code></p>
          </div>
          <div class="flex shrink-0 flex-col items-end gap-1.5">
            <StatusPill v-if="p.active" tone="brass" label="active" />
            <StatusPill
              :tone="p.status.configured ? 'ok' : 'warn'"
              :label="p.status.configured ? 'configured' : 'needs setup'"
            />
          </div>
        </div>

        <p class="mb-4 text-sm leading-relaxed text-paper-dim">{{ p.description }}</p>

        <div class="mb-5 flex flex-wrap gap-1.5">
          <span v-for="c in p.capabilities" :key="c" class="rounded-full border hairline bg-white/2 px-2.5 py-0.5 text-[0.6875rem] text-paper-mute">
            {{ c }}
          </span>
        </div>

        <div class="mt-auto flex flex-wrap items-center justify-between gap-2 border-t hairline pt-4">
          <span class="font-mono text-xs text-paper-mute tabular">
            {{ p.functionCount }} functions · {{ p.transports.join(' / ') }}
          </span>
          <div class="flex flex-wrap gap-2">
            <template v-if="!p.active">
              <button
                v-if="removing === p.id"
                class="btn-ghost !py-1.5 text-xs text-warn"
                type="button"
                @click="remove(p.id)"
              >
                Remove “{{ p.id }}” for good
              </button>
              <button v-else class="btn-ghost !py-1.5 text-xs" type="button" @click="locked ? requestUnlock() : (removing = p.id)">
                {{ locked ? 'Unlock to remove' : 'Remove' }}
              </button>
              <button class="btn-ghost !py-1.5 text-xs" type="button" @click="locked ? requestUnlock() : activate(p.id)">
                {{ locked ? 'Unlock to activate' : 'Make active' }}
              </button>
            </template>
            <NuxtLink :to="`/providers/${p.id}`" class="btn-primary !py-1.5 text-xs">Open</NuxtLink>
          </div>
        </div>
      </GlassCard>

      <!-- A second reader: its kind is fixed here; its connection is set on its own page. -->
      <GlassCard data-reveal class="flex flex-col">
        <h2 class="display text-2xl text-paper">Add a reader</h2>
        <p class="mb-4 mt-1 text-sm leading-relaxed text-paper-dim">
          For a second terminal on this PC. Pick its kind and a name your pages will call it by; you set its address on the next page.
        </p>
        <form class="mt-auto flex flex-col gap-3" @submit.prevent="locked ? requestUnlock() : add()">
          <label class="flex flex-col gap-1 text-xs text-paper-mute">
            Kind
            <select v-model="draft.kind" class="field" aria-label="Reader kind">
              <option v-for="k in kinds" :key="k.kind" :value="k.kind">{{ k.name }}</option>
            </select>
          </label>
          <label class="flex flex-col gap-1 text-xs text-paper-mute">
            Name
            <input
              v-model.trim="draft.id"
              class="field font-mono"
              placeholder="counter"
              maxlength="32"
              autocomplete="off"
              spellcheck="false"
              aria-describedby="reader-name-hint"
            >
            <span id="reader-name-hint" :class="nameProblem ? 'text-warn' : ''">
              {{ nameProblem ?? 'Lower-case letters, digits and -, up to 32 characters.' }}
            </span>
          </label>
          <div class="flex justify-end">
            <button class="btn-primary !py-1.5 text-xs" type="submit" :disabled="adding || (!locked && (!draft.id || !!nameProblem))">
              {{ locked ? 'Unlock to add' : adding ? 'Adding…' : 'Add reader' }}
            </button>
          </div>
        </form>
      </GlassCard>
    </div>
  </div>
</template>

<script setup lang="ts">
import type { ProviderSummary } from '~/composables/api'

const api = useApi()
const locked = useLocked()
const root = ref<HTMLElement>()
useReveal(root)

const providers = ref<ProviderSummary[]>([])
/** The reader whose Remove was pressed once; a second press removes it. */
const removing = ref<string | null>(null)
const adding = ref(false)
const draft = reactive({ id: '', kind: 'saman-ssp1126' })

/** One entry per kind on offer, named as its readers describe it. */
const kinds = computed(() => {
  const seen = new Map<string, string>()
  for (const p of providers.value) if (!seen.has(p.kind)) seen.set(p.kind, p.name)
  return [...seen].map(([kind, name]) => ({ kind, name }))
})

const nameProblem = computed(() => {
  const id = draft.id
  if (!id) return null
  if (!/^[a-z0-9-]{1,32}$/.test(id)) return 'Use lower-case letters, digits and - only.'
  if (id === 'active') return '“active” is reserved: it always means the active reader.'
  if (providers.value.some((p) => p.id === id)) return `A reader named “${id}” already exists.`
  return null
})

async function refresh() {
  try {
    providers.value = await api.providers()
    if (!kinds.value.some((k) => k.kind === draft.kind) && kinds.value[0]) draft.kind = kinds.value[0].kind
  } catch (e) {
    toast('error', e instanceof Error ? e.message : 'Failed to load providers')
  }
}

async function activate(id: string) {
  try {
    await api.setActive(id)
    toast('ok', `“${id}” is now the active provider`)
    refresh()
  } catch (e) {
    toast('error', e instanceof Error ? e.message : 'Failed to switch provider')
  }
}

async function add() {
  adding.value = true
  try {
    const created = await api.addReader({ id: draft.id, kind: draft.kind })
    toast('ok', `Reader “${created.metadata.id}” added — set its connection now`)
    draft.id = ''
    await navigateTo(`/providers/${created.metadata.id}`)
  } catch (e) {
    toast('error', e instanceof Error ? e.message : 'Failed to add the reader')
  } finally {
    adding.value = false
  }
}

async function remove(id: string) {
  removing.value = null
  try {
    await api.removeReader(id)
    toast('ok', `Reader “${id}” removed`)
    refresh()
  } catch (e) {
    toast('error', e instanceof Error ? e.message : 'Failed to remove the reader')
  }
}

onMounted(refresh)
</script>
