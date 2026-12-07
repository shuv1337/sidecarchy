const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const textSafety = require('../../lib/TextSafety.js')

const ROOT = path.resolve(__dirname, '../..')

function listFiles(dir, predicate, results = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === '.git' || entry.name === 'target' || entry.name === 'node_modules') continue
    const full = path.join(dir, entry.name)
    if (entry.isSymbolicLink()) {
      if (predicate(full, entry)) results.push(full)
      continue
    }
    if (entry.isDirectory()) listFiles(full, predicate, results)
    else if (predicate(full, entry)) results.push(full)
  }
  return results
}

function stripCommentsAndStrings(src) {
  let out = ''
  let i = 0
  while (i < src.length) {
    const ch = src[i]
    const next = src[i + 1]
    if (ch === '/' && next === '/') {
      while (i < src.length && src[i] !== '\n') i++
      continue
    }
    if (ch === '/' && next === '*') {
      i += 2
      while (i < src.length && !(src[i] === '*' && src[i + 1] === '/')) {
        if (src[i] === '\n') out += '\n'
        i++
      }
      i += 2
      continue
    }
    if (ch === '"' || ch === "'" || ch === '`') {
      const quote = ch
      out += ' '
      i++
      while (i < src.length) {
        if (src[i] === '\\') {
          i += 2
          continue
        }
        if (src[i] === quote) {
          i++
          break
        }
        if (src[i] === '\n') out += '\n'
        i++
      }
      continue
    }
    out += ch
    i++
  }
  return out
}

function extractBlocks(code, headerRe) {
  const blocks = []
  let match
  while ((match = headerRe.exec(code)) !== null) {
    const start = match.index + match[0].length - 1
    let depth = 0
    let end = start
    for (let i = start; i < code.length; i++) {
      if (code[i] === '{') depth++
      else if (code[i] === '}') {
        depth--
        if (depth === 0) {
          end = i
          break
        }
      }
    }
    blocks.push(code.slice(start + 1, end))
  }
  return blocks
}

const uiQmlFiles = () => [
  path.join(ROOT, 'BarWidget.qml'),
  ...listFiles(path.join(ROOT, 'ui'), (p) => p.endsWith('.qml'))
]

const allQmlAndJsFiles = () => [
  path.join(ROOT, 'Service.qml'),
  path.join(ROOT, 'BarWidget.qml'),
  ...listFiles(path.join(ROOT, 'lib'), (p) => p.endsWith('.qml') || p.endsWith('.js')),
  ...listFiles(path.join(ROOT, 'ui'), (p) => p.endsWith('.qml') || p.endsWith('.js')),
  ...listFiles(path.join(ROOT, 'tests/plugin'), (p) => p.endsWith('.qml') || p.endsWith('.js'))
]

test('every Text block in BarWidget.qml and ui/*.qml explicitly sets textFormat: Text.PlainText', () => {
  for (const file of uiQmlFiles()) {
    const code = stripCommentsAndStrings(fs.readFileSync(file, 'utf8'))
    const blocks = extractBlocks(code, /\bText\s*\{/g)
    for (const block of blocks) {
      assert.match(block, /\btextFormat\s*:\s*Text\.PlainText\b/,
        `${path.relative(ROOT, file)} has a Text {} block missing textFormat: Text.PlainText`)
    }
  }
})

test('multiline labels with receiver or backend text use word wrap with long-token fallback', () => {
  const bindings = {
    'ui/ConditionNotice.qml': ['root.titleText', 'root.bodyText', 'root.versionLine', 'root.detailLine', 'root.commandText'],
    'ui/PanelContent.qml': ['receiver.not_found_detail'],
    'ui/PairingSheet.qml': ['pair.manualHint'],
    'ui/SessionBlock.qml': ['root.receiverText', 'root.outputText', 'root.encoderText']
  }
  for (const [file, markers] of Object.entries(bindings)) {
    const blocks = extractBlocks(fs.readFileSync(path.join(ROOT, file), 'utf8'), /\bPlainLabel\s*\{/g)
    for (const marker of markers) {
      const label = blocks.find(block => (block.split(/\btext\s*:/)[1] || '').includes(marker))
      assert.ok(label, `${file} is missing the label for ${marker}`)
      assert.match(label, /\bwrapMode\s*:\s*Text\.Wrap\b/, `${file} must wrap ${marker}`)
    }
  }
})

test('BarWidget.qml and ui/*.qml declare zero IpcHandler or ShellIpc elements and never double-handle Enter', () => {
  for (const file of uiQmlFiles()) {
    const code = stripCommentsAndStrings(fs.readFileSync(file, 'utf8'))
    assert.doesNotMatch(code, /\b(IpcHandler|ShellIpc)\b/,
      `${path.relative(ROOT, file)} must not declare IpcHandler or ShellIpc`)
    assert.ok(!(code.includes('onReturnRequested') && code.includes('onActivateRequested')),
      `${path.relative(ROOT, file)} must not handle both onReturnRequested and onActivateRequested`)
  }
})

test('all QML and JS plugin files avoid optional chaining (?.) and nullish coalescing (??) for Qt 6 qmllint', () => {
  for (const file of allQmlAndJsFiles()) {
    const code = stripCommentsAndStrings(fs.readFileSync(file, 'utf8'))
    assert.doesNotMatch(code, /\?\./, `${path.relative(ROOT, file)} contains optional chaining (?.)`)
    assert.doesNotMatch(code, /\?\?/, `${path.relative(ROOT, file)} contains nullish coalescing (??)`)
  }
})

test('UI QML files use Omarchy theme tokens rather than hardcoded hex colors', () => {
  for (const file of uiQmlFiles()) {
    const raw = fs.readFileSync(file, 'utf8')
    assert.doesNotMatch(raw, /#[0-9A-Fa-f]{3,8}\b/,
      `${path.relative(ROOT, file)} contains a hardcoded hex color literal`)
  }
})

test('interactive QR data stays out of IPC, clipboard argv, logs, and inline settings', () => {
  for (const name of ['lib/PairingSession.qml', 'ui/PairingSheet.qml']) {
    const code = stripCommentsAndStrings(fs.readFileSync(path.join(ROOT, name), 'utf8'))
    assert.doesNotMatch(code, /\b(qr_uri|tok|console|copyCommand|updateEntryInline|OneShot|IpcHandler)\b/)
  }
  const serviceCode = stripCommentsAndStrings(fs.readFileSync(path.join(ROOT, 'Service.qml'), 'utf8'))
  const secretTokenRe = /\b(qr_uri|tok|pairingSecret)\b/
  for (const line of serviceCode.split('\n')) {
    if (/\b(console|updateEntryInline|execDetached|exec)\b/.test(line)) {
      assert.doesNotMatch(line, secretTokenRe, `Service.qml sensitive sink must not reference pairing secrets: ${line.trim()}`)
    }
  }
  for (const fnName of ['snapshot', 'persist', 'copyCommand', 'notifyEnded', 'openLogs']) {
    const blocks = extractBlocks(serviceCode, new RegExp(`\\bfunction\\s+${fnName}\\s*\\([^)]*\\)\\s*\\{`, 'g'))
    assert.ok(blocks.length === 1, `Expected Service.qml function ${fnName}`)
    assert.doesNotMatch(blocks[0], secretTokenRe, `Service.qml ${fnName}() must not reference pairing secrets`)
  }
  for (const ipcBlock of extractBlocks(serviceCode, /\bIpcHandler\s*\{/g)) {
    assert.doesNotMatch(ipcBlock, secretTokenRe, 'Service.qml IpcHandler must not reference pairing secrets')
  }
  const modelCode = stripCommentsAndStrings(fs.readFileSync(path.join(ROOT, 'lib/Model.js'), 'utf8'))
  const statusBlocks = extractBlocks(modelCode, /\bfunction\s+buildStatusJson\s*\([^)]*\)\s*\{/g)
  assert.equal(statusBlocks.length, 1, 'Expected lib/Model.js buildStatusJson()')
  assert.doesNotMatch(statusBlocks[0], /\b(qr_uri|tok)\b/, 'buildStatusJson() must not expose qr_uri or tok')
  assert.equal(JSON.parse(fs.readFileSync(path.join(ROOT, 'manifest.json'))).version, '0.1.2')
})

test('repository contains zero symlinks outside .git and no root Panel.qml shadowing qs.Ui.Panel', () => {
  const symlinks = listFiles(ROOT, (_full, entry) => entry.isSymbolicLink())
  assert.deepEqual(symlinks, [], `Unexpected symlinks found: ${symlinks.join(', ')}`)
  assert.equal(fs.existsSync(path.join(ROOT, 'Panel.qml')), false,
    'Root Panel.qml would shadow qs.Ui.Panel and must not exist')
})

test('manifest.json declares valid service + bar-widget metadata and i18n/en.json parses cleanly', () => {
  const manifest = JSON.parse(fs.readFileSync(path.join(ROOT, 'manifest.json'), 'utf8'))
  assert.equal(manifest.schemaVersion, 1)
  assert.equal(manifest.id, 'dev.shuv.sidecarchy')
  assert.equal(manifest.keepLoaded, true)
  assert.deepEqual(manifest.kinds, ['service', 'bar-widget'])
  assert.equal(manifest.entryPoints.service, 'Service.qml')
  assert.equal(manifest.entryPoints.barWidget, 'BarWidget.qml')
  assert.equal(fs.existsSync(path.join(ROOT, manifest.entryPoints.service)), true)
  assert.equal(fs.existsSync(path.join(ROOT, manifest.entryPoints.barWidget)), true)
  assert.equal(manifest.barWidget.displayName, 'Sidecarchy')
  assert.equal(manifest.barWidget.category, 'Hardware')
  assert.equal(manifest.barWidget.allowMultiple, false)
  assert.ok(['left', 'centerBegin', 'center', 'centerEnd', 'tray', 'right'].includes(manifest.barWidget.defaultSection))

  const en = JSON.parse(fs.readFileSync(path.join(ROOT, 'i18n/en.json'), 'utf8'))
  assert.equal(typeof en, 'object')
  assert.ok(Object.keys(en).length > 50)
  for (const [key, value] of Object.entries(en)) {
    if (typeof value === 'string') {
      assert.ok(value.length > 0, `Empty translation for ${key}`)
    } else {
      assert.equal(typeof value, 'object', `Invalid translation entry for ${key}`)
      assert.equal(typeof value.one, 'string', `Missing 'one' plural for ${key}`)
      assert.equal(typeof value.other, 'string', `Missing 'other' plural for ${key}`)
    }
  }
})

test('formatArgs substitutes placeholders in a single pass without expanding untrusted %N tokens', () => {
  assert.equal(textSafety.formatArgs('%1 · %2', ['iPad %2', 'Wi-Fi']), 'iPad %2 · Wi-Fi')
  assert.equal(textSafety.formatArgs('Sidecarchy · %1 · %2', ['Streaming', '%1 <b>x</b>']),
    'Sidecarchy · Streaming · %1 <b>x</b>')
})

test('plugin QML avoids StdioCollector, runtime FileView, and tracked .scratch files', () => {
  const pluginQml = [
    path.join(ROOT, 'Service.qml'),
    path.join(ROOT, 'BarWidget.qml'),
    ...listFiles(path.join(ROOT, 'lib'), (p) => p.endsWith('.qml')),
    ...listFiles(path.join(ROOT, 'ui'), (p) => p.endsWith('.qml'))
  ]
  for (const file of pluginQml) {
    const code = stripCommentsAndStrings(fs.readFileSync(file, 'utf8'))
    assert.doesNotMatch(code, /\bStdioCollector\b/,
      `${path.relative(ROOT, file)} must not use StdioCollector`)
    const raw = fs.readFileSync(file, 'utf8')
    const blocks = extractBlocks(code, /\bFileView\s*\{/g)
    for (const block of blocks) {
      assert.match(raw, /Qt\.resolvedUrl\(\s*"i18n\//,
        `${path.relative(ROOT, file)} FileView must only load bundled i18n JSON`)
      assert.doesNotMatch(block, /\b(setText|atomicWrites)\b/,
        `${path.relative(ROOT, file)} FileView must not perform runtime writes`)
    }
  }
  assert.equal(fs.existsSync(path.join(ROOT, '.scratch')), false,
    '.scratch directory must not exist in repository')
  const manifest = JSON.parse(fs.readFileSync(path.join(ROOT, 'manifest.json'), 'utf8'))
  assert.equal(manifest.license, 'GPL-3.0-only')
  const preview = path.join(ROOT, 'preview.png')
  assert.equal(fs.existsSync(preview), true, 'root preview.png must exist')
  assert.ok(fs.statSync(preview).size < 512 * 1024, 'preview.png must stay under 512 KiB')
})
