import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const pkgPath = path.join(root, 'package.json')
const pkg = JSON.parse(fs.readFileSync(pkgPath, 'utf8'))
const version = String(pkg.version || '').trim()

if (!/^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$/.test(version)) {
  console.error(`Invalid semver in package.json: "${version}"`)
  process.exit(1)
}

const updated = []

function syncFile(relPath, transform) {
  const fullPath = path.join(root, relPath)
  if (!fs.existsSync(fullPath)) return
  const before = fs.readFileSync(fullPath, 'utf8')
  const after = transform(before)
  if (after !== before) {
    fs.writeFileSync(fullPath, after, 'utf8')
    updated.push(relPath)
  }
}

syncFile('package-lock.json', (src) => {
  const data = JSON.parse(src)
  data.version = version
  if (data.packages && data.packages['']) {
    data.packages[''].version = version
  }
  return JSON.stringify(data, null, 2) + '\n'
})

syncFile('src-tauri/Cargo.toml', (src) =>
  src.replace(
    /(\[package\][\s\S]*?^name\s*=\s*"lyra"\r?\n^version\s*=\s*")[^"]+(")/m,
    `$1${version}$2`,
  ),
)

syncFile('src-tauri/Cargo.lock', (src) =>
  src.replace(
    /(\[\[package\]\]\r?\nname\s*=\s*"lyra"\r?\nversion\s*=\s*")[^"]+(")/m,
    `$1${version}$2`,
  ),
)

syncFile('src-tauri/tauri.conf.json', (src) => {
  const data = JSON.parse(src)
  data.version = version
  return JSON.stringify(data, null, 2) + '\n'
})

syncFile('README.md', (src) =>
  src
    .replace(/^# Lyra v\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?/m, `# Lyra v${version}`)
    .replace(/<h1>Lyra <code>v\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?<\/code><\/h1>/, `<h1>Lyra <code>v${version}</code></h1>`),
)

syncFile('docs/GUIDE.md', (src) =>
  src.replace(/^# Lyra v\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?/m, `# Lyra v${version}`),
)

syncFile('docs/index.html', (src) =>
  src
    .replace(/<span class="ver">v\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?<\/span>/g, `<span class="ver">v${version}</span>`)
    .replace(/releases\/download\/v\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?\/Lyra\.exe/g, `releases/download/v${version}/Lyra.exe`),
)

if (updated.length > 0) {
  console.log(`Synced version ${version} -> ${updated.join(', ')}`)
} else {
  console.log(`Version ${version} already in sync across all manifests.`)
}
