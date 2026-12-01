<template>
  <div ref="root">
    <PageHeader
      kicker="Settings · 05"
      title="Tuned to your desk."
      lede="Everything here is stored in a plain JSON file you also own — edit it from this screen, over the REST API, or in a text editor."
    >
      <template #actions>
        <button
          class="btn-primary"
          type="button"
          :disabled="saving || !model"
          @click="locked ? requestUnlock() : save()"
        >
          {{ locked ? 'Unlock to save' : saving ? 'Saving…' : 'Save changes' }}
        </button>
      </template>
    </PageHeader>

    <LockBanner what="Settings" />

    <div v-if="model" class="space-y-6" :class="locked && 'pointer-events-none opacity-60'" :aria-disabled="locked">
      <!-- server -->
      <GlassCard data-reveal>
        <h2 class="display mb-1 text-xl text-paper">REST API server</h2>
        <p class="mb-5 text-xs text-paper-mute">
          Changing these rebinds the server — API consumers may see a brief drop.
        </p>
        <div class="grid gap-5 sm:grid-cols-2">
          <div class="space-y-1">
            <label for="srv-host" class="font-mono text-[0.8125rem] text-paper">host</label>
            <input id="srv-host" v-model.trim="model.server.host" class="field font-mono" spellcheck="false" />
            <p class="text-xs text-paper-mute">Keep 127.0.0.1 unless other machines must reach the API.</p>
          </div>
          <div class="space-y-1">
            <label for="srv-port" class="font-mono text-[0.8125rem] text-paper">port</label>
            <input id="srv-port" v-model.number="model.server.port" type="number" min="1" max="65535" class="field font-mono tabular" />
            <p class="text-xs text-paper-mute">Default 4373.</p>
          </div>
          <div class="space-y-1 sm:col-span-2">
            <label for="srv-cors" class="font-mono text-[0.8125rem] text-paper">corsAllowedOrigins</label>
            <textarea id="srv-cors" v-model="corsText" rows="3" class="field font-mono text-[0.8125rem]" spellcheck="false" />
            <p class="text-xs text-paper-mute">One browser origin per line. Only affects browsers — curl/scripts are never blocked by CORS. This console’s own origins (<code class="font-mono">tauri://localhost</code>, <code class="font-mono">http://tauri.localhost</code>) are always allowed.</p>
          </div>
          <div class="flex items-center justify-between sm:col-span-2">
            <div>
              <div class="text-sm text-paper">Allow every origin</div>
              <p class="text-xs text-paper-mute">Any web page you visit could then call this API from your browser. Leave off unless you understand that.</p>
            </div>
            <TSwitch v-model="model.server.corsAllowAll" label="Allow every origin" />
          </div>
        </div>
      </GlassCard>

      <!-- app behavior -->
      <GlassCard data-reveal>
        <h2 class="display mb-5 text-xl text-paper">Desktop behavior</h2>
        <div class="space-y-5">
          <div class="flex items-center justify-between gap-6">
            <div>
              <div class="text-sm text-paper">Minimize to tray on close</div>
              <p class="text-xs text-paper-mute">Closing the window keeps the console in the system tray. The API runs in the background either way.</p>
            </div>
            <TSwitch v-model="model.app.minimizeToTrayOnClose" label="Minimize to tray on close" />
          </div>
          <div class="flex items-center justify-between gap-6">
            <div>
              <div class="text-sm text-paper">Open in the tray at login</div>
              <p class="text-xs text-paper-mute">Brings the console back to the tray when you log in. The API does not need it — it already starts at login.</p>
            </div>
            <TSwitch v-model="model.app.startAtBoot" label="Open in the tray at login" />
          </div>
          <div class="flex items-center justify-between gap-6">
            <div>
              <div class="text-sm text-paper">Start minimized</div>
              <p class="text-xs text-paper-mute">Every launch starts hidden in the tray, window on demand.</p>
            </div>
            <TSwitch v-model="model.app.startMinimized" label="Start minimized" />
          </div>
        </div>
        <p class="mt-5 text-[0.6875rem] leading-relaxed text-paper-mute">
          The API is served by <code class="font-mono">posd</code>, a background service this app installs and keeps
          running — closing or quitting this window never stops it.
          <NuxtLink to="/guide#background" class="text-brass-400 hover:text-brass-300">How it runs</NuxtLink>.
        </p>
      </GlassCard>

      <!-- appearance -->
      <GlassCard data-reveal>
        <h2 class="display mb-5 text-xl text-paper">Appearance</h2>
        <div class="flex items-center justify-between gap-6">
          <div>
            <div class="text-sm text-paper">Reduced visual effects</div>
            <p class="text-xs text-paper-mute">
              Solid panels instead of blur, glow and animation — for weak GPUs and Raspberry Pi class boards.
              Detected automatically on first run; applies immediately and is remembered per device.
            </p>
          </div>
          <TSwitch v-model="reducedFx" label="Reduced visual effects" />
        </div>
      </GlassCard>

      <!-- provider -->
      <GlassCard data-reveal>
        <h2 class="display mb-1 text-xl text-paper">Active provider</h2>
        <p class="mb-4 text-xs text-paper-mute">
          The default engine behind <code class="font-mono">/api/v1/providers/active</code>. Per-provider connection settings live on each
          <NuxtLink to="/providers" class="text-brass-400 hover:text-brass-300">provider page</NuxtLink>.
        </p>
        <select v-model="model.providers.active" class="field max-w-sm" aria-label="Active provider">
          <option v-for="p in providerList" :key="p.id" :value="p.id">{{ p.name }} ({{ p.id }})</option>
        </select>
      </GlassCard>

      <!-- desktop integration -->
      <GlassCard v-if="installInfo.available" data-reveal>
        <h2 class="display mb-1 text-xl text-paper">Desktop integration</h2>
        <p class="mb-5 text-xs leading-relaxed text-paper-mute">
          The portable file installs itself on its first run: the applications menu, the
          <code class="font-mono">posd</code> command and the background API — all in your home directory,
          no password needed. Uninstalling removes them; the API then stops when this window closes.
        </p>

        <div class="flex flex-wrap items-center justify-between gap-4">
          <div class="min-w-0">
            <div class="data-label mb-1">Status</div>
            <div class="truncate font-mono text-xs text-paper-dim">
              {{ installInfo.installed ? installInfo.installedPath : 'Not installed' }}
            </div>
          </div>
          <button
            type="button"
            :class="installInfo.installed ? 'btn-ghost' : 'btn-primary'"
            :disabled="installBusy"
            @click="installInfo.installed ? removeApp() : addApp()"
          >
            {{ installBusy ? 'Working…' : installInfo.installed ? 'Remove' : 'Install' }}
          </button>
        </div>

        <div v-if="installInfo.installed && installInfo.previousVersion" class="mt-4 flex flex-wrap items-center justify-between gap-4 border-t hairline pt-4">
          <div>
            <div class="data-label mb-1">Previous version</div>
            <div class="font-mono text-xs text-paper-dim">{{ installInfo.previousVersion }} — kept for one rollback</div>
          </div>
          <button type="button" class="btn-ghost" :disabled="installBusy" @click="rollBack">Roll back</button>
        </div>

        <p class="mt-4 text-[0.6875rem] leading-relaxed text-paper-mute">
          Removing takes back only what was installed. Your settings stay where they are.
          <strong class="text-paper-dim">To update</strong>, download the newer AppImage and open it: it offers
          <em>Update and restart</em>, finishing any sale in progress first.
        </p>
      </GlassCard>

      <!-- security pointer -->
      <GlassCard data-reveal>
        <div class="flex flex-wrap items-start justify-between gap-4">
          <div>
            <h2 class="display mb-1 text-xl text-paper">Lock, webhooks and signed receipts</h2>
            <p class="max-w-[60ch] text-xs leading-relaxed text-paper-mute">
              Set by the computer's administrator and kept outside this file, so they cannot be switched off with a text
              editor. Manage them on the Security screen.
            </p>
          </div>
          <NuxtLink to="/security" class="btn-ghost shrink-0 text-xs">Open Security →</NuxtLink>
        </div>
        <dl class="mt-4 grid grid-cols-3 gap-4">
          <div>
            <dt class="data-label mb-1">Password</dt>
            <dd class="text-sm text-paper-dim">{{ auth.status.value.passwordSet ? 'Set' : 'Not set' }}</dd>
          </div>
          <div>
            <dt class="data-label mb-1">Webhooks</dt>
            <dd class="text-sm text-paper-dim">{{ events ? events.subscriptions.filter((x) => x.enabled).length : '—' }}</dd>
          </div>
          <div>
            <dt class="data-label mb-1">Signed receipts</dt>
            <dd class="text-sm text-paper-dim">{{ events ? (events.receiptKeyId ? 'On' : 'Off') : '—' }}</dd>
          </div>
        </dl>
      </GlassCard>

      <!-- about -->
      <GlassCard data-reveal>
        <h2 class="display mb-1 text-xl text-paper">About</h2>
        <p class="mb-5 text-xs text-paper-mute">The version running, and how each data file stands.</p>
        <dl class="grid grid-cols-2 gap-x-6 gap-y-4 text-sm sm:grid-cols-5">
          <div>
            <dt class="data-label mb-1">Version</dt>
            <dd class="font-mono text-paper">{{ system?.version ?? '—' }}</dd>
          </div>
          <div v-for="(label, key) in DATA_FILES" :key="key" :title="DATA_HELP[key]">
            <dt class="data-label mb-1">{{ label }}</dt>
            <dd :class="system?.data[key] === 'ok' ? 'text-paper-dim' : 'text-warn'">
              {{ system ? STATUS_TEXT[system.data[key]] : '—' }}
            </dd>
          </div>
        </dl>
        <details class="mt-4">
          <summary class="disclosure">What these files are, and what the states mean</summary>
          <dl class="mt-3 grid gap-x-6 gap-y-2 text-xs leading-relaxed text-paper-dim sm:grid-cols-[auto_1fr]">
            <template v-for="(label, key) in DATA_FILES" :key="key">
              <dt class="text-paper">{{ label }}</dt>
              <dd>{{ DATA_HELP[key] }}</dd>
            </template>
            <dt class="text-paper">up to date</dt>
            <dd>Read normally. After an update each file is brought up to date once and the original kept beside it as <code class="font-mono">&lt;file&gt;.v&lt;N&gt;.bak</code>.</dd>
            <dt class="text-paper">newer — read-only</dt>
            <dd>Written by a newer version. This version reads it but never overwrites it, so going back a version loses nothing; settings cannot be saved until you update again.</dd>
            <dt class="text-paper">newer — locked</dt>
            <dd>The administrator file is from a newer version: the console stays locked rather than guess.</dd>
            <dt class="text-paper">recovered</dt>
            <dd>The file could not be read; it was set aside as <code class="font-mono">.invalid</code> and defaults used.</dd>
          </dl>
        </details>
      </GlassCard>

      <!-- file location -->
      <GlassCard data-reveal :pad="false" class="px-6 py-4">
        <div class="flex flex-wrap items-center justify-between gap-3">
          <div>
            <div class="data-label mb-1">Settings file</div>
            <button
              type="button"
              class="cursor-pointer text-left font-mono text-xs text-paper-dim transition-colors hover:text-brass-300"
              :title="'Click to copy'"
              @click="settingsFile && copyText(settingsFile)"
            >
              {{ settingsFile || '—' }}
            </button>
          </div>
          <button class="btn-ghost text-xs" type="button" @click="openApiDocs()">API docs ↗</button>
        </div>
      </GlassCard>
    </div>

    <div v-else-if="loadError" class="glass p-8 text-center text-danger">{{ loadError }}</div>
  </div>
</template>

<script setup lang="ts">
import type { EventsStatus, FileStatus, ProviderSummary, Settings, SystemInfo } from '~/composables/api'

const api = useApi()
const auth = useAuth()
const locked = useLocked()
const { info: installInfo, install: installApp, uninstall: uninstallApp, rollback: rollbackApp, refresh: refreshInstall } = useInstall()
const installBusy = ref(false)
const events = ref<EventsStatus | null>(null)

async function rollBack() {
  if (!confirm(`Put version ${installInfo.value.previousVersion} back on the applications menu? It runs from the next start; your data files are not changed.`)) return
  installBusy.value = true
  try {
    const v = await rollbackApp()
    toast('ok', `Rolled back to ${v}. Quit Ledger POS and open it again to run it.`)
  } catch (e) {
    toast('error', e instanceof Error ? e.message : String(e))
  } finally {
    installBusy.value = false
  }
}

async function addApp() {
  installBusy.value = true
  try {
    await installApp()
    toast('ok', 'Added to your applications menu')
  } catch (e) {
    toast('error', e instanceof Error ? e.message : 'Install failed')
  } finally {
    installBusy.value = false
  }
}

async function removeApp() {
  installBusy.value = true
  try {
    await uninstallApp()
    toast('ok', 'Removed from your applications menu')
  } catch (e) {
    toast('error', e instanceof Error ? e.message : 'Removal failed')
  } finally {
    installBusy.value = false
  }
}
const root = ref<HTMLElement>()
useReveal(root)

const model = ref<Settings | null>(null)
const providerList = ref<ProviderSummary[]>([])
const settingsFile = ref('')
const system = ref<SystemInfo | null>(null)

const DATA_FILES = { settings: 'Settings', admin: 'Administrator file', outbox: 'Webhook outbox', state: 'Run state' } as const
const DATA_HELP: Record<keyof typeof DATA_FILES, string> = {
  settings: 'settings.json — everything on this screen and each terminal\'s configuration. Yours to edit, here, over the API or by hand.',
  admin: 'admin.json — the password hash, auto-lock, webhooks and the receipt key. Only the computer\'s administrator writes it.',
  outbox: 'events-outbox.json — webhook messages not delivered yet, retried for 72 hours.',
  state: 'state.json — the last version that ran, so an update can say what changed.',
}
const STATUS_TEXT: Record<FileStatus, string> = {
  ok: 'up to date',
  readOnlyNewer: 'newer — read-only',
  recovered: 'recovered — see .invalid',
  failClosed: 'newer — locked',
}
const saving = ref(false)
const loadError = ref('')

const reducedFx = computed({
  get: () => useReducedEffects().value,
  set: (v: boolean) => setReducedEffects(v),
})

const corsText = computed({
  get: () => model.value?.server.corsAllowedOrigins.join('\n') ?? '',
  set: (v: string) => {
    if (model.value) {
      model.value.server.corsAllowedOrigins = v
        .split('\n')
        .map((s) => s.trim())
        .filter(Boolean)
    }
  },
})

async function load() {
  try {
    api.events().then((e) => (events.value = e)).catch(() => {})
    const [s, p, sys] = await Promise.all([api.settings(), api.providers(), api.system()])
    model.value = s
    providerList.value = p
    settingsFile.value = sys.settingsFile
    system.value = sys
  } catch (e) {
    loadError.value = e instanceof Error ? e.message : 'Failed to load settings'
  }
}

async function save() {
  if (!model.value) return
  saving.value = true
  try {
    // This page changes only which reader is active. The readers themselves are read fresh, so
    // one added or removed on Providers since this page opened is neither dropped nor revived.
    const fresh = await api.settings()
    const res = await api.saveSettings({
      ...model.value,
      providers: { ...fresh.providers, active: model.value.providers.active },
    })
    model.value = res.settings
    if (res.serverRestarting) {
      toast('info', 'Settings saved — server is rebinding to the new address')
      // Give the supervisor a moment, then follow the server to its new port.
      setTimeout(async () => {
        await resolveApiBase()
        load()
      }, 1200)
    } else {
      toast('ok', 'Settings saved')
    }
  } catch (e) {
    toast('error', e instanceof Error ? e.message : 'Failed to save settings')
  } finally {
    saving.value = false
  }
}

onMounted(() => {
  load()
  refreshInstall()
})
</script>
