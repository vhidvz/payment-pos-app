/**
 * Fail when a built AppImage cannot run as shipped.
 *
 *   node scripts/check-appimage.mjs [<file.AppImage>…]   # default: every AppImage in the bundle dir
 *
 * Two checks:
 *
 * 1. **No library that must come from the host.** Today that is libwayland: a bundled old copy
 *    stops the host's Mesa EGL from loading and the window stays blank (see
 *    scripts/prepare-appimage-plugin.mjs).
 * 2. **The entry program is a program.** The bundler copies a downloaded `AppRun` in unchecked,
 *    and linuxdeploy's plugins move it to `AppRun.wrapped` behind a hook script. The v1.3.0 build
 *    got an HTML error page from GitHub's CDN instead and shipped it, so the AppImage only printed
 *    `syntax error near unexpected token`. Whatever `AppRun` ends up running must be an ELF binary.
 *
 * The AppImage lists its own contents with `--appimage-extract`, run in a scratch directory and
 * removed afterwards.
 */
import { execFileSync } from 'node:child_process'
import { closeSync, existsSync, mkdtempSync, openSync, readSync, readdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, relative, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const ELF_MAGIC = Buffer.from([0x7f, 0x45, 0x4c, 0x46])

/** Whether these bytes start an ELF binary. */
export function isElf(bytes) {
  return bytes.length >= ELF_MAGIC.length && Buffer.from(bytes.subarray(0, ELF_MAGIC.length)).equals(ELF_MAGIC)
}

/** Paths (relative to the AppImage root) of libraries that must not be bundled. */
export function conflictingLibraries(paths) {
  return paths.filter((p) => /^usr\/lib[^/]*\/(?:.*\/)?libwayland-[^/]*\.so(?:\.|$)/.test(p))
}

function head(file, size = 120) {
  const buf = Buffer.alloc(size)
  const fd = openSync(file, 'r')
  try {
    return buf.subarray(0, readSync(fd, buf, 0, size, 0))
  } finally {
    closeSync(fd)
  }
}

/** Why the program the extracted AppImage at `root` starts is not one, or null when it is. */
export function entryProblem(root) {
  const wrapped = join(root, 'AppRun.wrapped')
  const entry = existsSync(wrapped) ? wrapped : join(root, 'AppRun')
  if (!existsSync(entry)) return 'no AppRun'
  const bytes = head(entry)
  if (isElf(bytes)) return null
  const preview = bytes.toString('utf8').replace(/\s+/g, ' ').trim().slice(0, 80)
  return `${relative(root, entry)} is not a program (no ELF header): "${preview}"`
}

function walk(dir, root = dir) {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const p = join(dir, e.name)
    return e.isDirectory() ? walk(p, root) : [relative(root, p)]
  })
}

/** Every problem the AppImage has; empty when it is fine. */
function problems(appimage) {
  const scratch = mkdtempSync(join(tmpdir(), 'check-appimage-'))
  try {
    execFileSync(resolve(appimage), ['--appimage-extract'], { cwd: scratch, stdio: 'ignore' })
    const root = join(scratch, 'squashfs-root')
    const found = conflictingLibraries(walk(root)).map((p) => `bundles a library that must come from the host: ${p}`)
    const entry = entryProblem(root)
    return entry ? [...found, entry] : found
  } finally {
    rmSync(scratch, { recursive: true, force: true })
  }
}

function main(args) {
  const here = dirname(fileURLToPath(import.meta.url))
  const bundleDir = join(here, '..', 'src-tauri/target/release/bundle/appimage')
  const files = args.length
    ? args
    : existsSync(bundleDir)
      ? readdirSync(bundleDir).filter((f) => f.endsWith('.AppImage')).map((f) => join(bundleDir, f))
      : []
  if (!files.length) {
    console.error('check-appimage: no AppImage to check')
    return 1
  }
  let failed = 0
  for (const file of files) {
    const bad = problems(file)
    if (bad.length) {
      failed++
      console.error(`check-appimage: ${file} cannot ship:\n  ${bad.join('\n  ')}`)
    } else {
      console.log(`check-appimage: ${file} — ok`)
    }
  }
  return failed ? 1 : 0
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.exitCode = main(process.argv.slice(2))
}
