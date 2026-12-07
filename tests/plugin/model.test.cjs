const { test } = require('node:test')
const assert = require('node:assert/strict')
const text = require('../../lib/TextSafety.js')
const model = require('../../lib/Model.js')

const { parseLine, parseList, parseRecover, resolveSelection, isSameDevice, normalizeSettings, mergeInlineEntry,
  findReceiverSettings, upsertReceiverSettings, buildLaunchArgv, deriveView, buildStatusJson,
  shouldNotifyReason, noticeForEnded, classifyCapabilities, frameChunk, classifyStopEvidence } = model

const wifi = (key = 'ipad-1', address = '192.0.2.4') => ({
  transport: 'wifi', key, install_id: key.startsWith('addr:') ? null : key, name: 'My iPad', encrypted: true, paired: true,
  wifi: { address, addresses: ['192.0.2.4'], port: 9000 }, usb: null, protocol_version: 3, known: true
})
const usb = (udid = 'test-usb-serial', id = 'ipad-1') => ({
  transport: 'usb', key: `udid:${udid}`, install_id: id, name: 'My iPad', wifi: null,
  usb: { udid, paired_name: true }, protocol_version: null, known: true
})
const selection = { transport: 'wifi', key: 'ipad-1', name: 'My iPad' }
const list = (receivers, errors = { wifi: null, usb: null }) => JSON.stringify({ schema: 1, receivers, errors })
const hello = (proto = 1) => ({ type: 'hello', proto, pid: 321, backend_version: '0.1.2', features: ['usb'] })
const wire = (doc) => parseLine(JSON.stringify(doc))
const line = (state, rest = {}) => wire({ type: 'state', state, ...rest })

test('plain display text drops controls and bidi marks, folds newlines, and caps without splitting a surrogate', () => {
  assert.equal(text.plainText(' \x00a\r\n\nb\u0085c\u2028d\u2029e\x1f\x7f\x9f\u061c\u200e\u200f\u202a\u202e\u2066\u2069 z '), 'a b c d e z')
  assert.equal(text.plainText(null), '')
  assert.equal(text.plainText(42), '42')
  assert.equal(text.plainText('abc', 0), '')
  assert.equal(text.plainText('abc😀', 4), 'abc')
  assert.equal(text.utf8Length('aï界😀'), Buffer.byteLength('aï界😀'))
  assert.equal(text.hostText('<b>Café & Studio</b> <img src="x">', 40), 'bCafé & Studio/b img src="x"')
  assert.equal(text.hostText('a<b\ud83d\ude00', 4), 'ab')
})

test('markup neutralization prevents raw tags and ampersands within the final cap', () => {
  assert.equal(text.neutralizeMarkup('<img src="http://127.0.0.1:9/x">&<b>'),
    '&lt;img src="http://127.0.0.1:9/x"&gt;&amp;&lt;b&gt;')
  assert.equal(text.neutralizeMarkup('1234<', 7), '1234')
  assert.equal(text.neutralizeMarkup('<&&>', 9), '&lt;&amp;')
  assert.equal(text.neutralizeMarkup('&lt;img'), '&amp;lt;img')
  assert.equal(text.neutralizeMarkup('&😀', 6), '&amp;')
})

test('tokens require whole-string allowlist matches and reject option and expansion syntax', () => {
  const re = /[A-Za-z0-9.-]+/
  for (const bad of ['-flag', 'a b', 'a%', '$HOME', 'a\tb', 'a\x00b', 'a\n', 'abc!', '', 42, null, 'ab\u200ecd'])
    assert.equal(text.validateToken(bad, re, 16), false, String(bad))
  assert.equal(text.validateToken('x.y-9', re, 5), true)
  assert.equal(text.validateToken('x.y-9', re, 4), false)
  assert.equal(text.validateBackendPath('/home/test/bin/opendisplay-hypr'), true)
  for (const bad of ['bin/tool', '-/bin/tool', '/bin/a b', '/bin/a%20b', '/$HOME/bin', '/bin/\x1btool', '/bin/a;tool', '/'])
    assert.equal(text.validateBackendPath(bad), false, bad)
})

test('NDJSON accepts only known messages, exact terminal reasons, and <=64 KiB in UTF-8', () => {
  const limit = model.MAX_LINE_BYTES
  const raw = JSON.stringify({ type: 'stats' })
  assert.equal(parseLine(raw + ' '.repeat(limit - raw.length)).type, 'stats')
  assert.equal(parseLine(raw + ' '.repeat(limit - raw.length + 1)), null)
  assert.equal(parseLine(`{"type":"stats","extra":"${'é'.repeat(35000)}"}`), null)
  for (const rawLine of ['', '{', 'null', '[]', '{"type":"status"}', '{"type":"error"}'])
    assert.equal(parseLine(rawLine), null)
  assert.equal(line('error'), null)
  assert.equal(line('ended'), null)
  assert.equal(line('ended', { reason: 'crashed' }), null)
  assert.equal(wire({ type: 'bye', reason: 'crashed' }), null)
  for (const reason of ['stopped', 'lease_expired', 'receiver_closed', 'receiver_withdrawn', 'receiver_refused', 'identity_mismatch', 'error']) {
    assert.equal(line('ended', { reason }).reason, reason)
    assert.equal(wire({ type: 'bye', reason, last_error: 'test\x00\nerror' }).last_error, 'test error')
  }
  for (const state of ['starting', 'connecting', 'streaming', 'sleeping', 'retrying', 'stopping'])
    assert.equal(line(state, { reason: 'stopped' }).reason, undefined)
})

test('chunk framing bounds a partial line in UTF-8 and resumes only after the overflowing line ends', () => {
  const frame = { text: '', bytes: 0, skipping: false }
  const lines = []
  const feed = (chunk) => frameChunk(frame, chunk, (line) => { lines.push(line) })
  const prefix = 'é'.repeat(32768)
  feed(prefix)
  assert.deepEqual(frame, { text: prefix, bytes: model.MAX_LINE_BYTES, skipping: false })
  feed('é')
  assert.deepEqual(frame, { text: '', bytes: 0, skipping: true })
  feed('{"type":"bye","reason":"stopped"}')
  assert.deepEqual(lines, [])
  feed('\n{"type":"st')
  assert.deepEqual(frame, { text: '{"type":"st', bytes: 11, skipping: false })
  feed('ats","fps":19}\nignored\n')
  assert.deepEqual(lines.map(parseLine), [{ type: 'stats', fps: 19, encode_ms: null, queue_bytes: null, phone: null }, null])
  assert.deepEqual(frame, { text: '', bytes: 0, skipping: false })

  // Pure ASCII \uXXXX escape sequences split across chunk reads reassemble cleanly.
  const escFrame = { text: '', bytes: 0, skipping: false }
  const escLines = []
  const rawEsc = JSON.stringify({
    type: 'state',
    state: 'streaming',
    receiver: { transport: 'wifi', name: 'Caf\\u00e9 \\u2014 Studio\\u2019s iPad' }
  }).replace(/\\\\u/g, '\\u') + '\n'
  const cut = rawEsc.indexOf('\\u00e9') + 3
  frameChunk(escFrame, rawEsc.slice(0, cut), (l) => { escLines.push(l) })
  frameChunk(escFrame, rawEsc.slice(cut), (l) => { escLines.push(l) })
  assert.equal(parseLine(escLines[0]).receiver.name, 'Café — Studio’s iPad')
})

test('unit exit evidence distinguishes clean exit, crash and collected or unconfirmed unit', () => {
  const evidence = (stdout, overrides = {}) => classifyStopEvidence({ stdout, exitCode: 0, ...overrides })
  const clean = 'Result=success\nExecMainCode=1\nExecMainStatus=0\n'
  assert.equal(evidence(clean), 'stopped')
  assert.equal(evidence(clean, { exitCode: 1 }), 'unconfirmed')
  assert.equal(evidence(clean, { timedOut: true }), 'unconfirmed')
  assert.equal(evidence('Result=success\nExecMainCode=0\nExecMainStatus=0'), 'unconfirmed')
  assert.equal(evidence('Result=exit-code\nExecMainCode=1\nExecMainStatus=13'), 'crashed')
  assert.equal(evidence('Result=timeout\nExecMainCode=2\nExecMainStatus=9'), 'crashed')
  assert.equal(evidence('Result=exit-code\nExecMainCode=1'), 'unconfirmed')
})

test('hello version and typed fields in state and stats are sanitized', () => {
  assert.deepEqual(wire({ ...hello(), features: ['usb', 'fake', 'wifi', 'usb'], extra: true }),
    { ...hello(), features: ['wifi', 'usb'] })
  assert.equal(wire({ ...hello(), pid: 0 }), null)
  assert.equal(wire({ ...hello(), proto: '1' }), null)
  for (const features of [{}, 'usb', undefined]) {
    const live = wire({ ...hello(), features })
    assert.deepEqual(live, { ...hello(), features: [] }, JSON.stringify(features))
    assert.equal(model.compatible(live), false)
    assert.equal(classifyCapabilities({ exitCode: 0, stdout: JSON.stringify({ ...hello(), features }) }).phase, 'broken')
  }
  const doc = line('retrying', {
    since_ms: -1, attempt: 3, next_retry_ms: 4000,
    receiver: { transport: 'usb', name: 'I\u202eP\x00ad', address: '--other', udid: 'udid-12', install_id: '%i', protocol_version: 3 },
    output: { name: 'OD-test', width: 2560, height: 1440, scale: 2, position: { x: -1920, y: 24 }, extra: 1 },
    encoder: { backend: 'libx264\n', fps_target: '30', bitrate: 12000000 },
    lease: { attached: true, grace_s: 30 }, last_error: '<b>not markup here</b>', test: 'ignored'
  })
  assert.deepEqual(doc.receiver, { transport: 'usb', name: 'IPad', address: null, udid: 'udid-12', install_id: null, protocol_version: 3, security: null })
  assert.deepEqual(doc.output, { name: 'OD-test', width: 2560, height: 1440, scale: 2, position: { x: -1920, y: 24 } })
  assert.deepEqual(doc.encoder, { backend: 'libx264', fps_target: null, bitrate: 12000000 })
  assert.deepEqual(doc.lease, { attached: true, grace_s: 30 })
  assert.equal(doc.since_ms, null)
  assert.equal(doc.attempt, 3)
  assert.equal(doc.last_error, '<b>not markup here</b>')
  assert.equal(doc.test, undefined)
  assert.equal(line('starting', { output: { scale: 0 }, receiver: { transport: 'bogus' } }).output, null)
  assert.deepEqual(wire({ type: 'stats', fps: 28, encode_ms: -1, queue_bytes: 80, phone: { fps: 23.25, extra: 1 } }),
    { type: 'stats', fps: 28, encode_ms: null, queue_bytes: 80, phone: { fps: 23.25 } })
  assert.equal(wire({ type: 'stats', phone: { fps: '30' } }).phone.fps, null)
})

test('capabilities classify failed start, timeout, malformed/overflow/nonzero, and both protocol bounds', () => {
  const classify = (stdout, rest = {}) => classifyCapabilities({ exitCode: 0, stdout, ...rest }).phase
  assert.equal(classify('', { failedToStart: true }), 'missing')
  assert.equal(classify(JSON.stringify(hello()), { timedOut: true }), 'missing')
  assert.equal(classify('usage...'), 'broken')
  assert.equal(classify(JSON.stringify(hello()), { exitCode: 2 }), 'broken')
  assert.equal(classify(JSON.stringify(hello()), { overflow: true }), 'broken')
  assert.equal(classify(JSON.stringify(hello(0))), 'incompatible')
  assert.equal(classify(JSON.stringify(hello(3))), 'incompatible')
  assert.equal(classify(JSON.stringify(hello())), 'ok')
})

test('executable and live hello must advertise USB without Wi-Fi', () => {
  for (const [features, allowed] of [
    [['usb'], true], [['usb', 'future-feature'], true], [['wifi', 'usb'], false],
    [['wifi'], false], [['future-feature'], false], [[], false]
  ]) {
    const doc = { ...hello(), features }
    assert.equal(model.compatible(wire(doc)), allowed, JSON.stringify(features))
    assert.equal(model.classifyCapabilities({ exitCode: 0, stdout: JSON.stringify(doc) }).phase,
      allowed ? 'ok' : 'incompatible', JSON.stringify(features))
  }
})

test('list is byte- and row-bounded, follows exact key forms, validates identities and sanitizes errors', () => {
  assert.equal(parseList(' '.repeat(model.MAX_LIST_BYTES) + '{}'), null)
  assert.equal(parseList(`{"schema":1,"receivers":[],"errors":{"wifi":"${'é'.repeat(530000)}"}}`), null)
  assert.equal(parseList('{"schema":2,"receivers":[],"errors":{}}'), null)
  assert.equal(parseList('{"schema":1,"receivers":[],"errors":[]}'), null)
  const ipv6 = wifi('v6', '2001:db8::1')
  const rows = parseList(list([wifi(), usb(), ipv6, wifi('bad key'), wifi('id', 'example.test:99999'),
    { ...wifi(), install_id: '--nope' }, { ...usb(), key: 'udid:wrong' }],
  { wifi: 'not\x00\nfound', usb: '<b>unavailable</b>' }))
  assert.deepEqual(rows.receivers.map((r) => r.key), ['udid:test-usb-serial', 'ipad-1', ipv6.key])
  assert.deepEqual(rows.errors, { wifi: 'not found', usb: '<b>unavailable</b>' })
  assert.equal(rows.receivers[0].usb.paired_name, true)
  assert.equal(rows.receivers[2].install_id, 'v6')
  assert.equal(parseList(list(Array.from({ length: 80 }, (_, i) => wifi(`ipad-${i}`)))).receivers.length, 64)
})

test('selection re-resolves DHCP but rejects a different transport, absent keys and ambiguous matches beyond the cap', () => {
  const moved = wifi('ipad-1', '192.0.2.77')
  assert.equal(resolveSelection(selection, parseList(list([moved])).receivers).wifi.address, '192.0.2.77')
  assert.equal(resolveSelection(selection, [usb(), wifi('different')]), null)
  assert.equal(resolveSelection({ ...selection, transport: 'usb' }, [moved]), null)
  assert.equal(resolveSelection(selection, [moved, wifi()]), null)
  const rows = [moved, ...Array.from({ length: 64 }, (_, i) => wifi(`new-${i}`)), wifi()]
  assert.equal(resolveSelection(selection, parseList(list(rows)).receivers), null)
  assert.equal(resolveSelection(selection, parseList(list([moved, { ...wifi(), wifi: null }])).receivers), null)
  assert.equal(isSameDevice(moved, [moved, usb()]), true)
  assert.equal(isSameDevice(wifi('addr:192.0.2.4:9000'), [moved, usb()]), false)
})

test('recover trusts only exit 0 with a complete schema, or exit 10 for external', () => {
  assert.deepEqual(parseRecover('bad JSON', 10), { status: 'external' })
  for (const raw of ['', '{"schema":1}', '{"schema":1,"removed":[4],"forgotten":[],"skipped":[]}'])
    assert.deepEqual(parseRecover(raw, 0), { status: 'error' })
  const raw = '{"schema":1,"removed":["OD-test"],"forgotten":["OD-gone"],"skipped":["OD-present"]}'
  assert.deepEqual(parseRecover(raw, 11), { status: 'error' })
  assert.deepEqual(parseRecover(raw, 0), {
    status: 'ok', removed: ['OD-test'], forgotten: ['OD-gone'], skipped: ['OD-present']
  })
})

test('launch is fixed systemd argv; USB identity, flags, auto options and settings match the CLI', () => {
  const sockPath = '/run/user/1000/sidecarchy/control.sock'
  const systemd = ['systemd-run', '--user', '--unit=sidecarchy-session', '--collect',
    '-p', 'BindsTo=graphical-session.target', '-p', 'After=graphical-session.target', '-p', 'TimeoutStopSec=10', '--']
  const launch = (row, more = {}) => buildLaunchArgv({ backend: 'opendisplay-hypr', sockPath, row, ...more })
  assert.equal(launch(wifi()), null)
  assert.deepEqual(launch(usb(), {
    backend: '/opt/backend', receiverSettings: { position: 'above', scale: 2, encoder: 'x264',
      fps: 24, bitrate: 8000000, showCursor: false }
  }), [...systemd, '/opt/backend', `--control-socket=${sockPath}`, '--usb-only', '--transport=usb',
    '--usb-udid=test-usb-serial', '--expect-id=ipad-1', '--position=above', '--scale=2',
    '--encoder=x264', '--fps=24', '--bitrate=8000000', '--hidden-cursor'])
  assert.ok(launch(usb(), { receiverSettings: { fps: '60' } }).includes('--fps=60'))
  assert.equal(launch(usb(), { receiverSettings: { fps: 120 } }), null)
  assert.ok(!launch(usb('valid-UDID', null)).some((arg) => arg.startsWith('--expect-id=')))
  for (const more of [{ backend: 'other' }, { backend: '/tmp/%n' }, { sockPath: '/tmp/$HI' },
    { sockPath: '/' + 'x'.repeat(107) }, { receiverSettings: { fps: '24 --source=testpattern' } },
    { receiverSettings: { position: '%n' } }, { receiverSettings: { encoder: '--user' } }])
    assert.equal(launch(usb(), more), null)
  assert.equal(launch(wifi('id', 'evil.test:9000 --bad')), null)
  assert.equal(launch(wifi('id', '[fe80::1234%wlan0]:9000')), null)
  assert.equal(launch(usb('-leading-dash')), null)
  assert.equal(launch({ ...usb(), ambiguous: true }), null)
})

test('inline write retains unknown keys, constrains settings, and keeps active selection even when oldest', () => {
  const inline = JSON.parse('{"__proto__":{"polluted":true},"future":{"intact":true}}')
  inline.selection = selection
  const many = Array.from({ length: 20 }, (_, i) => ({
    transport: 'wifi', key: `device-${i}`, lastUsedMs: 200 + i, fps: 1000
  }))
  const active = { ...selection, lastUsedMs: 1, scale: '2', fps: '24' }
  const entry = mergeInlineEntry(inline, { receiverSettings: [...many, active, null, { key: '%err' }] })
  assert.ok(Object.hasOwn(entry, '__proto__'))
  assert.equal(Object.getPrototypeOf(entry), Object.prototype)
  assert.equal(entry.polluted, undefined)
  assert.deepEqual(entry.future, { intact: true })
  assert.equal(entry.receiverSettings.length, 16)
  assert.equal(findReceiverSettings(entry, 'wifi', 'ipad-1').lastUsedMs, 1)
  assert.equal(findReceiverSettings(entry, 'wifi', 'ipad-1').scale, 2)
  assert.equal(findReceiverSettings(entry, 'wifi', 'device-19').fps, 30)
  assert.equal(findReceiverSettings(entry, 'wifi', 'device-0').key, undefined)
  const edited = upsertReceiverSettings(entry, 'wifi', 'device-19', { lastUsedMs: 999, scale: 2, key: 'some-other-key' })
  assert.equal(findReceiverSettings(edited, 'wifi', 'device-19').scale, 2)
  assert.equal(findReceiverSettings(edited, 'wifi', 'ipad-1').fps, 24)
  assert.equal(edited.future.intact, true)
  assert.equal(upsertReceiverSettings(entry, 'wifi', '-bad', { fps: 15 }), entry)
  assert.deepEqual(normalizeSettings({ receiverSettings: { malicious: {} }, selection: { transport: 'wifi', key: '$id' } }),
    { backendPath: '', receiverSettings: [], selection: null })
})

test('view maps the prototype states to glyph, label, tone, toggle and section visibility', () => {
  // Independently spell out the surface; false for hidden backend-absent
  // sections and disabled unresponsive/not-found controls is intentional.
  const dimEnd = noticeForEnded('receiver_closed', null)
  const cases = [
    [{ phase: 'idle' }, ['󰍹', '', 'idle', 'dim', false, false, true, true, true, false]],
    [{ phase: 'idle', scanning: true }, ['󰍹', '', 'scanning', 'dim', false, false, true, true, true, false]],
    [{ phase: 'idle', notice: { reason: 'not_found' } }, ['󰍹', '', 'not_found', 'dim', false, false, false, true, true, false]],
    [{ phase: 'attached', session: line('connecting') }, ['󰍹', '…', 'connecting', 'dim', true, true, false, true, true, true]],
    [{ phase: 'attached', session: line('streaming') }, ['󰍺', '', 'streaming', 'accent', true, false, true, true, true, true]],
    [{ phase: 'attached', session: line('sleeping') }, ['󰤄', '', 'sleeping', 'dim', true, false, true, true, true, true]],
    [{ phase: 'attached', session: line('retrying', { attempt: 3 }) }, ['󰑐', '3', 'retrying', 'dim', true, false, true, true, true, true]],
    [{ phase: 'ended', notice: dimEnd }, ['󰅙', '', 'ended', 'dim', false, false, true, true, true, false]],
    [{ phase: 'ended', notice: noticeForEnded('receiver_refused', null) }, ['󰅙', '', 'ended', 'urgent', false, false, true, true, true, false]],
    [{ phase: 'stale' }, ['󰍹', '!', 'stale', 'dim', false, false, false, true, true, false]],
    [{ phase: 'unresponsive' }, ['󰀦', '', 'unresponsive', 'urgent', false, false, false, true, true, false]],
    [{ phase: 'external' }, ['󰌾', '', 'external', 'dim', false, false, false, false, false, false]],
    [{ phase: 'missing' }, ['󰀦', '', 'missing', 'dim', false, false, false, false, false, false]],
    [{ phase: 'broken' }, ['󰀦', '', 'broken', 'urgent', false, false, false, false, false, false]],
    [{ phase: 'incompatible' }, ['󰀦', '', 'incompatible', 'urgent', false, false, false, false, false, false]]
  ]
  for (const [fields, expected] of cases) {
    const values = deriveView({ selection: usb(), ...fields })
    const v = values
    assert.deepEqual([v.glyph, v.label, v.wordKey.slice(6), v.tone, v.toggleChecked, v.toggleBusy, v.toggleEnabled,
      v.showList, v.showSettings, v.showSession], expected, JSON.stringify(fields))
  }
  assert.equal(deriveView({ phase: 'idle', selection: null }).toggleEnabled, false)
  assert.equal(deriveView({ phase: 'idle', scanning: true }).scanDot, true)
  const input = { phase: 'attached', session: line('streaming', { receiver: { transport: 'wifi', install_id: 'ipad-1' } }) }
  assert.equal(deriveView(input).identityGlyph, '󰋗')
  assert.equal(deriveView({ ...input, expectedId: 'ipad-1' }).verified, true)
  assert.equal(deriveView({ ...input, expectedId: 'other' }).verified, false)
  assert.equal(deriveView({ ...input, stats: { fps: 30, phone: { fps: 0 } } }).fps, 0)
  assert.equal(deriveView({ ...input, stats: { fps: 30, phone: { fps: 0 } } }).fpsWordKey, 'session.fps_delivered')
  assert.equal(deriveView({ ...input, stats: { fps: 30, phone: {} } }).fpsWordKey, 'session.fps_capture')
})

test('synthetic status reports controller phase without stale wire output; attached returns last observed state', () => {
  const session = line('sleeping', { receiver: { transport: 'wifi', name: 'iPad' } })
  const attached = JSON.parse(buildStatusJson({ phase: 'attached', session, selection, scan: {
    atMs: 42, receivers: [wifi()], errors: { wifi: null, usb: null }
  } }))
  assert.equal(attached.state, 'sleeping')
  assert.equal(attached.phase, 'attached')
  assert.equal(attached.receiver.name, 'iPad')
  assert.equal(attached.scan.count, 1)
  const stale = JSON.parse(buildStatusJson({ phase: 'unresponsive', session, scanning: true }))
  assert.equal(stale.state, 'unresponsive')
  assert.equal(stale.receiver, null)
  assert.equal(stale.scanning, true)
  const streaming = line('streaming', { receiver: { transport: 'wifi', name: 'iPad' },
    output: { name: 'OD-test', width: 2560, height: 1440, scale: 2, position: { x: 0, y: 0 } } })
  const stopping = JSON.parse(buildStatusJson({ phase: 'stopping', session: streaming }))
  assert.equal(stopping.phase, 'stopping')
  assert.equal(stopping.state, 'streaming')
  assert.deepEqual(stopping.output, streaming.output)
  assert.deepEqual(stopping.receiver, streaming.receiver)
  const notice = noticeForEnded('stopped', null)
  const syntheticEnd = JSON.parse(buildStatusJson({ phase: 'ended', notice }))
  assert.equal(syntheticEnd.reason, 'stopped')
  const terminalState = line('ended', { reason: 'stopped', since_ms: 45 })
  const observedEnd = JSON.parse(buildStatusJson({ phase: 'ended', terminalState, notice }))
  assert.equal(observedEnd.since_ms, 45)
})

test('end notices encode exact notification gating, severity and next action; strings exist in catalog', () => {
  const en = require('../../i18n/en.json')
  const reasons = new Map([
    ['stopped', [false, 'dim']], ['stop_unconfirmed', [false, 'dim']], ['receiver_closed', [false, 'dim']],
    ['shell_was_away', [false, 'dim']],
    ['lease_expired', [true, 'dim']], ['receiver_withdrawn', [true, 'dim']], ['receiver_refused', [true, 'urgent']],
    ['identity_mismatch', [true, 'urgent']], ['error', [true, 'urgent']], ['crashed', [true, 'urgent']],
    ...['peer_not_paired', 'tls_auth_failed', 'alpn_mismatch', 'receiver_busy'].map(r => [r, [true, 'urgent']])
  ])
  for (const [reason, [notify, tone]] of reasons) {
    const notice = noticeForEnded(reason, { name: 'iPad\0', error: '\u202eToo\nlate', removed: true })
    assert.equal(shouldNotifyReason(reason), notify)
    assert.equal(notice.tone, tone)
    assert.equal(notice.name, 'iPad')
    assert.equal(notice.detail, 'Too late')
    assert.equal(typeof en[notice.titleKey], 'string')
    assert.equal(typeof en[notice.bodyKey], 'string')
    for (const action of notice.actions) assert.equal(typeof en[`action.${action}`], 'string')
  }
  assert.equal(shouldNotifyReason('unknown'), false)
  assert.equal(noticeForEnded('unknown', null), null)
  assert.deepEqual(noticeForEnded('identity_mismatch', null).actions, ['rescan', 'openLogs'])
  assert.deepEqual(noticeForEnded('error', null).actions, ['recover', 'reconnect', 'openLogs'])
  assert.deepEqual(noticeForEnded('stop_unconfirmed', null).actions, ['reconnect', 'openLogs'])
  assert.equal(noticeForEnded('crashed', { removed: true }).titleKey, 'end.crash_removed.title')
  assert.equal(en['receiver.count'].one, '%1 receiver')
  assert.equal(en['receiver.count'].other, '%1 receivers')
})

test('executable and socket negotiate encrypted Wi-Fi independently of USB compatibility', () => {
  for (const proto of [1, 2]) {
    for (const features of [['usb'], ['usb', 'wifi-mtls'], ['usb', 'wifi'], ['usb', 'wifi', 'wifi-mtls']]) {
      const doc = { ...hello(proto), features }
      const caps = classifyCapabilities({ stdout: JSON.stringify(doc), exitCode: 0 })
      const compatible = !features.includes('wifi')
      const encrypted = compatible && proto === 2 && features.includes('wifi-mtls')
      assert.equal(caps.phase === 'ok', compatible)
      assert.equal(model.compatible(wire(doc)), compatible)
      assert.equal(model.supportsWifiMtls(wire(doc)), encrypted)
      assert.equal(deriveView({ phase: 'idle', backend: caps }).wifiMtlsEnabled, encrypted)
    }
  }
})

test('real proto 2 discovery keys normalize to the paired identity; only encrypted rows survive', () => {
  const real = { ...wifi(), key: 'wifi:ipad-1' }
  const parsed = parseList(list([real, usb()])).receivers
  assert.deepEqual(parsed.map(r => r.key), [usb().key, 'ipad-1'])
  assert.deepEqual(parsed[1].wifi, real.wifi)
  assert.equal(parsed[1].paired, true)
  assert.equal(parseList(list([{ ...real, paired: false }])).receivers[0].paired, false)
  for (const patch of [{ encrypted: false }, { encrypted: undefined }, { encrypted: 'true' },
    { key: 'wifi:another' }, { install_id: null }])
    assert.deepEqual(parseList(list([{ ...real, ...patch }])).receivers, [])
  assert.equal(parseList(list([real, wifi()])).receivers.every(r => r.ambiguous), true)
})

test('Wi-Fi launch requires fresh paired encrypted identity, uses only authenticated transport flags', () => {
  const launch = (row, supported = true) => buildLaunchArgv({ backend: 'opendisplay-hypr', sockPath: '/run/s.sock',
    row, wifiMtlsSupported: supported })
  const args = launch(wifi())
  assert.deepEqual(args.slice(args.indexOf('--') + 1), ['opendisplay-hypr', '--control-socket=/run/s.sock',
    '--wifi-mtls', '--transport=wifi', '--paired-id=ipad-1', '--encoder=auto', '--fps=30'])
  assert.ok(!args.some(a => /^--(host|port)=/.test(a)))
  assert.ok(!launch(usb()).includes('--wifi-mtls'))
  assert.equal(launch(wifi(), false), null)
  for (const patch of [{ paired: false }, { encrypted: false }, { ambiguous: true }, { install_id: null }])
    assert.equal(launch({ ...wifi(), ...patch }), null)
  for (const address of ['1.2.3.999', '1::2::3', '10.1.2', '--host=x', 'a:1:b', '1.2.3.4\n'])
    assert.equal(launch(wifi('id', address)), null)
  const noRoute = launch({ ...wifi(), wifi: { addresses: [] } })
  assert.ok(noRoute && !noRoute.some(a => /^--(host|port)=/.test(a)))
})

const pin = 'sha256:' + Buffer.from(Array.from({ length: 32 }, (_, i) => 255 - i)).toString('base64url')
test('only a verified streaming state supplies the security badge and digest prefix', () => {
  const receiver = { transport: 'wifi', install_id: 'ipad-1', security: { mode: 'tls13-mtls', peer_fp: pin, peer_fp_short: 'CAFE-BABE' } }
  const view = (phase, state, r, expectedId) => deriveView({ phase, session: line(state, { receiver: r }), scan: { receivers: [receiver] }, expectedId })
  assert.equal(view('attached', 'streaming', receiver, 'ipad-1').livePeerFpShort, 'FFFE-FDFC')
  assert.equal(view('attached', 'streaming', receiver, 'ipad-1').liveSecurityMode, 'tls13-mtls')
  assert.equal(view('attached', 'streaming', receiver, 'other-ipad').liveSecurityMode, null)
  assert.equal(view('attached', 'streaming', receiver, 'other-ipad').livePeerFpShort, null)
  for (const [phase, state, r] of [['attaching', 'streaming', receiver], ['attached', 'connecting', receiver],
    ['attached', 'sleeping', receiver], ['attached', 'retrying', receiver], ['attached', 'streaming', {}],
    ['attached', 'streaming', { ...receiver, transport: 'usb' }],
    ['attached', 'streaming', { ...receiver, security: { mode: 'tls13-mtls', peer_fp: 'sha256:bad' } }]]) {
    assert.equal(view(phase, state, r).liveSecurityMode, null)
    assert.equal(view(phase, state, r).livePeerFpShort, null)
  }
  const cable = view('attached', 'streaming', { transport: 'usb', security: { mode: 'usb-usbmuxd' } })
  assert.equal(cable.liveSecurityMode, 'usb-usbmuxd')
  assert.equal(cable.livePeerFpShort, null)
})

test('pairing event projection validates the QR, URI, identity, pins, endpoint and terminal vocabulary', () => {
  const tx_id = '85df5e02-7fda-40d8-a7ae-ed569f955d6c'
  const parse = doc => model.parsePairingEvent(JSON.stringify(doc))
  const matrix = Array.from({ length: 21 }, () => Array(21).fill(0))
  const validUri = 'sidecarchy://pair?v=1&sid=71beafee-a3c6-4603-9e88-d9cb23a8e969&sfp=xqRfj6KFR_jWV771835IYLqcI7eJFiraxeqGyxH7WG0&tok=AAECAwQFBgcICQoLDA0ODw'
  const ready = { type: 'ready', tx_id, qr_matrix: matrix, sender_fp_short: 'FFFE-FDFC', expires_in_s: 120 }
  assert.deepEqual(parse({ ...ready, tok: 'hidden' }), { ...ready, qr_uri: null })
  assert.deepEqual(parse({ ...ready, qr_uri: validUri, tok: 'hidden' }), { ...ready, qr_uri: validUri })
  for (const badUri of [
    'hidden',
    '',
    'https://pair?v=1&sid=abc&sfp=' + 'A'.repeat(43) + '&tok=' + 'B'.repeat(22),
    'sidecarchy://pair?v=2&sid=abc&sfp=' + 'A'.repeat(43) + '&tok=' + 'B'.repeat(22),
    'sidecarchy://pair?v=1&sid=abc&sfp=' + 'A'.repeat(42) + '&tok=' + 'B'.repeat(22),
    'sidecarchy://pair?v=1&sid=abc&sfp=' + 'A'.repeat(43) + '&tok=' + 'B'.repeat(21),
    'sidecarchy://pair?v=1&sid=abc&sfp=' + 'A'.repeat(43) + '&tok=' + 'B'.repeat(22) + '&extra=1',
    'sidecarchy://pair?v=1&sid=' + 'a'.repeat(200) + '&sfp=' + 'A'.repeat(43) + '&tok=' + 'B'.repeat(22),
    'sidecarchy://pair?v=1&sid=bad space&sfp=' + 'A'.repeat(43) + '&tok=' + 'B'.repeat(22),
    123
  ]) assert.deepEqual(parse({ ...ready, qr_uri: badUri }), { ...ready, qr_uri: null })
  for (const patch of [{ qr_matrix: [] }, { qr_matrix: matrix.slice(1) }, { qr_matrix: [[], ...matrix.slice(1)] },
    { qr_matrix: matrix.map(row => row.map(() => true)) }, { expires_in_s: 121 }, { tx_id: '--bad' },
    { sender_fp_short: '<img>' }, { tok: 'é'.repeat(33000) }]) assert.equal(parse({ ...ready, ...patch }), null)
  const candidate = { type: 'candidate', tx_id, receiver_id: 'ipad', name: 'iPad', peer_fp: pin,
    peer_fp_short: 'FFFE-FDFC', address: '[2001:db8::a]:9443' }
  assert.deepEqual(parse({ ...candidate, name: 'i\u202ePad', qr_uri: validUri }), candidate)
  for (const patch of [{ peer_fp_short: 'AAAA-BBBB' }, { peer_fp: 'abc' }, { receiver_id: '--flag' },
    { address: 'example.org:443' }, { address: '1.1.1.1:0' }, { address: '[ffff:::]:42' }])
    assert.equal(parse({ ...candidate, ...patch }), null)
  const terminal = { type: 'terminal', tx_id, status: 'paired' }
  assert.deepEqual(parse({ ...terminal, error: 'secret', result: 'secret' }), terminal)
  assert.equal(parse({ ...terminal, status: 'unknown' }), null)

  const statusJson = model.buildStatusJson({
    phase: 'idle',
    session: null,
    terminalState: null,
    stats: null,
    notice: null,
    selection: null,
    backend: null,
    scanning: false,
    scan: null,
    qr_uri: validUri,
    tok: 'AAECAwQFBgcICQoLDA0ODw'
  })
  assert.ok(!statusJson.includes('qr_uri'))
  assert.ok(!statusJson.includes('tok'))
  assert.ok(!statusJson.includes('AAECAwQFBgcICQoLDA0ODw'))
})
