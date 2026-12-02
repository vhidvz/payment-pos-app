import { test } from 'node:test'
import assert from 'node:assert/strict'
import { mkdtempSync, writeFileSync, readFileSync, existsSync, statSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { patchGtkPlugin, ensureAppRun, dropCorruptTools, WAYLAND_MARKER, PIXBUF_MARKER } from './prepare-appimage-plugin.mjs'
import { conflictingLibraries, entryProblem } from './check-appimage.mjs'

const ELF = Buffer.concat([Buffer.from([0x7f, 0x45, 0x4c, 0x46, 2, 1, 1]), Buffer.alloc(57)])
// What GitHub's release CDN served as AppRun-x86_64 to the v1.3.0 build: the AppImage shipped it as its program.
const CDN_ERROR =
  '\n<?xml version="1.0" encoding="utf-8"?>\n<html>\n  <head>\n    <title>618 jwt:expired</title>\n  </head>\n' +
  '  <body>\n    <h1>Error 618 jwt:expired</h1>\n    <p>Varnish cache server</p>\n  </body>\n</html>\n'
const HOOK = '#! /usr/bin/env bash\nthis_dir="$(readlink -f "$(dirname "$0")")"\nexec "$this_dir"/AppRun.wrapped "$@"\n'

function scratch(t, files = {}) {
  const dir = mkdtempSync(join(tmpdir(), 'appimage-spec-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  for (const [name, body] of Object.entries(files)) writeFileSync(join(dir, name), body)
  return dir
}

/** A stand-in for fetch that answers each call with the next reply and records the URLs asked for. */
function replies(...list) {
  const urls = []
  const fetch = async (url) => {
    urls.push(url)
    const next = list.shift()
    if (!next) throw new Error('no reply left')
    if (next instanceof Error) throw next
    const [status, body] = next
    return { ok: status >= 200 && status < 300, status, arrayBuffer: async () => Uint8Array.from(Buffer.from(body)).buffer }
  }
  return { fetch, urls }
}

test('an AppImage whose wrapped program is a CDN error page is refused', (t) => {
  const root = scratch(t, { AppRun: HOOK, 'AppRun.wrapped': CDN_ERROR })
  assert.match(entryProblem(root) ?? '', /AppRun\.wrapped is not a program/)
})

test('an AppImage whose wrapped program is an ELF binary passes', (t) => {
  assert.equal(entryProblem(scratch(t, { AppRun: HOOK, 'AppRun.wrapped': ELF })), null)
})

test('without a hook wrapper, AppRun itself must be the program', (t) => {
  assert.match(entryProblem(scratch(t, { AppRun: CDN_ERROR })) ?? '', /^AppRun is not a program/)
  assert.equal(entryProblem(scratch(t, { AppRun: ELF })), null)
})

test('an AppImage without an AppRun is refused', (t) => {
  assert.match(entryProblem(scratch(t)) ?? '', /no AppRun/)
})

test('a corrupted cached AppRun is replaced by a verified download, retrying what the CDN gets wrong', async (t) => {
  const cache = scratch(t, { 'AppRun-x86_64': CDN_ERROR })
  const { fetch, urls } = replies([618, CDN_ERROR], [200, CDN_ERROR], [200, ELF])
  await ensureAppRun({ cache, arch: 'x86_64', fetch, delays: [0, 0] })
  const file = join(cache, 'AppRun-x86_64')
  assert.deepEqual(readFileSync(file), ELF)
  assert.ok(statSync(file).mode & 0o100, 'executable')
  assert.equal(urls.length, 3)
  assert.ok(urls.every((u) => u === 'https://github.com/tauri-apps/binary-releases/releases/download/apprun-old/AppRun-x86_64'))
})

test('a cached ELF AppRun is kept without downloading', async (t) => {
  const cache = scratch(t, { 'AppRun-x86_64': ELF })
  const { fetch, urls } = replies()
  await ensureAppRun({ cache, arch: 'x86_64', fetch, delays: [0, 0] })
  assert.equal(urls.length, 0)
  assert.deepEqual(readFileSync(join(cache, 'AppRun-x86_64')), ELF)
})

test('a cached linuxdeploy tool that is not an ELF binary is removed, so a retried build downloads it again', (t) => {
  const cache = scratch(t, { 'linuxdeploy-x86_64.AppImage': CDN_ERROR, 'linuxdeploy-plugin-appimage.AppImage': ELF })
  assert.deepEqual(dropCorruptTools({ cache, arch: 'x86_64' }), ['linuxdeploy-x86_64.AppImage'])
  assert.equal(existsSync(join(cache, 'linuxdeploy-x86_64.AppImage')), false)
  assert.equal(existsSync(join(cache, 'linuxdeploy-plugin-appimage.AppImage')), true)
  const i686 = scratch(t, { 'linuxdeploy-i386.AppImage': CDN_ERROR })
  assert.deepEqual(dropCorruptTools({ cache: i686, arch: 'i686' }), ['linuxdeploy-i386.AppImage'])
})

test('when every attempt fails, the cache holds no unverified AppRun and the error says why', async (t) => {
  const cache = scratch(t, { 'AppRun-x86_64': CDN_ERROR })
  const { fetch, urls } = replies([618, CDN_ERROR], new Error('socket hang up'), [200, CDN_ERROR])
  await assert.rejects(ensureAppRun({ cache, arch: 'x86_64', fetch, delays: [0, 0] }), /AppRun-x86_64.*not an ELF binary/s)
  assert.equal(urls.length, 3)
  assert.equal(existsSync(join(cache, 'AppRun-x86_64')), false)
})

const COPY = 'copy_tree "$gdk_pixbuf_binarydir" "$APPDIR/"'
const TAIL = 'sed -i "s|$gdk_pixbuf_moduledir/||g" "$APPDIR/$gdk_pixbuf_cache_file"'
const PLUGIN = `#! /usr/bin/env bash\nset -e\n${COPY}\n${TAIL}\nfind "$APPDIR"/usr/lib* -name 'libwebkit*' -exec sed -i -e "s|/usr|././|g" '{}' \\;\n`

test('the plugin always drops the bundled libwayland, after everything else it deploys', () => {
  const out = patchGtkPlugin(PLUGIN, { pixbufMissing: false })
  assert.ok(out.includes(WAYLAND_MARKER))
  assert.match(out, /rm -f[^\n]*"\$APPDIR"\/usr\/lib\*\/libwayland-\*\.so\*/)
  assert.ok(out.indexOf(WAYLAND_MARKER) > out.indexOf('libwebkit*'), 'appended at the end')
  assert.ok(!out.includes(PIXBUF_MARKER), 'the pixbuf guard only where the directory is gone')
})

test('patching twice changes nothing more', () => {
  const once = patchGtkPlugin(PLUGIN, { pixbufMissing: true })
  assert.equal(patchGtkPlugin(once, { pixbufMissing: true }), once)
  assert.ok(once.includes(PIXBUF_MARKER) && once.includes(WAYLAND_MARKER))
})

test('a plugin without the pixbuf block still gets the libwayland removal', () => {
  const out = patchGtkPlugin('#! /usr/bin/env bash\necho hi\n', { pixbufMissing: true })
  assert.ok(out.includes(WAYLAND_MARKER))
  assert.ok(!out.includes(PIXBUF_MARKER))
})

test('libwayland anywhere under usr/lib is a conflict; everything else is not', () => {
  assert.deepEqual(
    conflictingLibraries([
      'usr/lib/libwayland-client.so.0',
      'usr/lib/x86_64-linux-gnu/libwayland-egl.so.1',
      'usr/lib/libwayland-server.so.0.22.0',
      'usr/lib/libgtk-3.so.0',
      'usr/lib/gtk-3.0/3.0.0/immodules/im-wayland.so',
      'usr/share/doc/libwayland-client0/copyright',
    ]),
    ['usr/lib/libwayland-client.so.0', 'usr/lib/x86_64-linux-gnu/libwayland-egl.so.1', 'usr/lib/libwayland-server.so.0.22.0'],
  )
})
