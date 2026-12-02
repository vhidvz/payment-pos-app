/**
 * Prepare Tauri's cached AppImage tools before the AppImage is bundled. Three fixes:
 *
 * 0. **Only a verified AppRun** (always). The bundler downloads `AppRun-<arch>` when it is not
 *    cached and copies it into the AppImage as its program, never checking what it got. For
 *    v1.3.0 GitHub's CDN answered with an HTML error page (`Error 618 jwt:expired`, a status
 *    outside 4xx/5xx, so the download "succeeded") and the AppImage shipped it. This fetches it
 *    first — status and ELF header checked, retried — and replaces a cached copy that is not an
 *    ELF binary. When no verified copy can be had it fails the build in CI (where tauri-action's
 *    `retryAttempts` runs the build again); elsewhere it only warns, the bundler tries its own
 *    download, and `scripts/check-appimage.mjs` catches a bad result. The linuxdeploy tools are
 *    fetched the same unchecked way; a corrupt one fails loudly, but stays cached and fails every
 *    retry too, so a cached copy that is not an ELF binary is removed first.
 *
 * Then it patches the linuxdeploy GTK plugin:
 *
 * 1. **Never ship libwayland** (always). The AppImage is built on an old distribution so it
 *    runs on more of them, and linuxdeploy copies that distribution's `libwayland-*` in. But
 *    the GPU driver is never bundled — EGL comes from the host's Mesa — and a current Mesa
 *    needs symbols an old libwayland does not have (`wl_fixes_interface`,
 *    `wl_display_dispatch_queue_timeout`, `wl_display_create_queue_with_name`, Wayland 1.23).
 *    With the bundled copy loaded first, `libEGL_mesa.so.0` fails to load, WebKit's web
 *    process aborts with `Could not create default EGL display: EGL_BAD_PARAMETER`, and the
 *    window stays blank — on Arch, Manjaro, Fedora 41+ and every other distribution with a
 *    new Mesa, on Intel/AMD graphics. Every system that can run this AppImage has its own
 *    libwayland (GTK 3 itself links it), and libwayland is backwards compatible, so the host's
 *    copy is always the right one. The plugin is the last thing that deploys libraries before
 *    the AppImage is packed, so the removal goes at its end.
 *
 * 2. **Tolerate a missing gdk-pixbuf module directory** (only where it is missing).
 *    gdk-pixbuf 2.43+ compiles its loaders into the library and stopped installing
 *    `/usr/lib/gdk-pixbuf-2.0/2.10.0`, but its `.pc` file still advertises the path and the
 *    plugin copies it unconditionally — so bundling dies with `cp: cannot stat`. Nothing is
 *    lost by skipping that copy: the loaders are inside `libgdk_pixbuf-2.0.so`.
 *
 * Runs as `beforeBundleCommand`. Tauri downloads the plugin only when it is not cached, so
 * this fetches it first and patches the cached copy. The patch never fails the build; when it
 * cannot patch, it says so, and `scripts/check-appimage.mjs` catches an AppImage that still
 * carries libwayland.
 */
import { existsSync, readFileSync, writeFileSync, mkdirSync, rmSync, chmodSync, renameSync } from 'node:fs'
import { execFileSync } from 'node:child_process'
import { arch as osArch, homedir, platform } from 'node:os'
import { join, resolve } from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import { fileURLToPath } from 'node:url'
import { isElf } from './check-appimage.mjs'

const PLUGIN_URL =
  'https://raw.githubusercontent.com/tauri-apps/linuxdeploy-plugin-gtk/master/linuxdeploy-plugin-gtk.sh'
// Where the bundler looks: dirs::cache_dir(), i.e. $XDG_CACHE_HOME or ~/.cache.
const CACHE = join(process.env.XDG_CACHE_HOME || join(homedir(), '.cache'), 'tauri')
const PLUGIN = join(CACHE, 'linuxdeploy-plugin-gtk.sh')

export const PIXBUF_MARKER = '# patched: tolerate a missing gdk-pixbuf module directory'
export const WAYLAND_MARKER = "# patched: use the host's libwayland (scripts/prepare-appimage-plugin.mjs)"

const COPY = 'copy_tree "$gdk_pixbuf_binarydir" "$APPDIR/"'
const TAIL = 'sed -i "s|$gdk_pixbuf_moduledir/||g" "$APPDIR/$gdk_pixbuf_cache_file"'

/** The plugin with both fixes applied; applying it again changes nothing. */
export function patchGtkPlugin(script, { pixbufMissing }) {
  let out = script
  if (pixbufMissing && !out.includes(PIXBUF_MARKER) && out.includes(COPY) && out.includes(TAIL)) {
    const start = out.indexOf(COPY)
    const end = out.indexOf(TAIL) + TAIL.length
    out =
      out.slice(0, start) +
      `${PIXBUF_MARKER}\nif [ -d "$gdk_pixbuf_binarydir" ]; then\n` +
      out.slice(start, end) +
      '\nelse\n    echo "Skipping GDK PixBuf modules: $gdk_pixbuf_binarydir does not exist"\nfi' +
      out.slice(end)
  }
  if (!out.includes(WAYLAND_MARKER)) {
    out =
      out.replace(/\n*$/, '\n') +
      `\n${WAYLAND_MARKER}\n` +
      'echo "Removing the bundled libwayland: the host\'s copy matches its Mesa EGL"\n' +
      'rm -f "$APPDIR"/usr/lib*/libwayland-*.so* "$APPDIR"/usr/lib*/*/libwayland-*.so*\n'
  }
  return out
}

/**
 * Make `<cache>/AppRun-<arch>` an ELF binary: keep a cached one that is, otherwise download it,
 * one try plus one per delay. Rejects, with every attempt's reason, when no try yields one —
 * and then leaves no file behind, so nothing unverified is bundled from the cache.
 */
export async function ensureAppRun({ cache, arch, fetch = globalThis.fetch, delays = [5_000, 20_000] }) {
  const file = join(cache, `AppRun-${arch}`)
  if (existsSync(file)) {
    if (isElf(readFileSync(file))) return 'cached'
    rmSync(file, { force: true })
  }
  const url = `https://github.com/tauri-apps/binary-releases/releases/download/apprun-old/AppRun-${arch}`
  const reasons = []
  for (let attempt = 0; attempt <= delays.length; attempt++) {
    if (attempt) await sleep(delays[attempt - 1])
    try {
      const res = await fetch(url, { signal: AbortSignal.timeout(60_000) })
      if (!res.ok) {
        reasons.push(`HTTP ${res.status}`)
        continue
      }
      const bytes = Buffer.from(await res.arrayBuffer())
      if (!isElf(bytes)) {
        const preview = bytes.toString('utf8').replace(/\s+/g, ' ').trim().slice(0, 60)
        reasons.push(`HTTP ${res.status} but not an ELF binary: "${preview}"`)
        continue
      }
      mkdirSync(cache, { recursive: true })
      const part = `${file}.part`
      writeFileSync(part, bytes)
      chmodSync(part, 0o755)
      renameSync(part, file)
      return 'fetched'
    } catch (e) {
      reasons.push(e.message)
    }
  }
  throw new Error(`could not download a verified AppRun-${arch} from ${url}: ${reasons.join('; ')}`)
}

/**
 * Remove the bundler's cached linuxdeploy tools that are not ELF binaries, and return their names.
 * Each is downloaded the same unchecked way as AppRun, but only when absent: a CDN error page
 * cached as one fails every later build with an exec format error. Removed, the next build (or
 * tauri-action's retry) downloads it again.
 */
export function dropCorruptTools({ cache, arch }) {
  const names = [`linuxdeploy-${arch === 'i686' ? 'i386' : arch}.AppImage`, 'linuxdeploy-plugin-appimage.AppImage']
  return names.filter((name) => {
    const file = join(cache, name)
    if (!existsSync(file) || isElf(readFileSync(file))) return false
    rmSync(file, { force: true })
    return true
  })
}

/** The bundler's name for the target's architecture: the target triple's first part. */
function toolsArch() {
  const triple = process.env.TAURI_ENV_TARGET_TRIPLE
  const first = triple ? triple.split('-')[0] : { x64: 'x86_64', arm64: 'aarch64', ia32: 'i686' }[osArch()]
  return first?.startsWith('armv7') ? 'armhf' : first
}

function pixbufDirMissing() {
  try {
    const dir = execFileSync('pkg-config', ['--variable=gdk_pixbuf_binarydir', 'gdk-pixbuf-2.0'], {
      encoding: 'utf8',
    }).trim()
    return Boolean(dir) && !existsSync(dir)
  } catch {
    return false
  }
}

async function main() {
  if (platform() !== 'linux') {
    console.log('prepare-appimage-plugin: nothing to do (not Linux)')
    return
  }
  const arch = toolsArch()
  if (arch) {
    for (const name of dropCorruptTools({ cache: CACHE, arch })) {
      console.log(`prepare-appimage-plugin: removed the cached ${name}: not an ELF binary, the bundler downloads it again`)
    }
  }
  try {
    if (!arch) throw new Error(`no AppRun for this architecture (${osArch()}) is known`)
    const how = await ensureAppRun({ cache: CACHE, arch })
    console.log(`prepare-appimage-plugin: AppRun-${arch} ${how === 'cached' ? 'cached and verified' : 'downloaded and verified'}`)
  } catch (e) {
    if (process.env.CI) {
      console.error(`prepare-appimage-plugin: ${e.message}; an AppImage bundled now would not start`)
      process.exitCode = 1
      return
    }
    console.warn(`prepare-appimage-plugin: WARNING ${e.message}; run scripts/check-appimage.mjs on the AppImage`)
  }
  if (!existsSync(PLUGIN)) {
    mkdirSync(CACHE, { recursive: true })
    try {
      const res = await fetch(PLUGIN_URL)
      if (!res.ok) throw new Error(`HTTP ${res.status}`)
      writeFileSync(PLUGIN, await res.text(), { mode: 0o755 })
      console.log('prepare-appimage-plugin: fetched the GTK plugin')
    } catch (e) {
      console.warn(
        `prepare-appimage-plugin: WARNING could not fetch the plugin (${e.message}); the AppImage ` +
          'will carry libwayland and show a blank window on hosts with a new Mesa',
      )
      return
    }
  }
  const script = readFileSync(PLUGIN, 'utf8')
  const patched = patchGtkPlugin(script, { pixbufMissing: pixbufDirMissing() })
  if (patched === script) {
    console.log('prepare-appimage-plugin: already patched')
    return
  }
  writeFileSync(PLUGIN, patched, { mode: 0o755 })
  console.log(`prepare-appimage-plugin: patched ${PLUGIN}`)
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) await main()
