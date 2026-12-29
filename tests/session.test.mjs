import assert from 'node:assert/strict'
import { test } from 'node:test'
import { readFileSync } from 'node:fs'
import vm from 'node:vm'
import ts from 'typescript'

function load(name, deps = {}) {
  const source = readFileSync(new URL('../src/' + name + '.ts', import.meta.url), 'utf8')
  const env = { exports: {}, require: key => deps[key], performance, requestAnimationFrame: () => 1, cancelAnimationFrame() {} }
  vm.runInNewContext(ts.transpile(source, { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 }), env)
  return env.exports
}

const media = load('media')
const devices = load('devices')
test('missing remembered speakers never fall back to another output', () => {
  const tv = { id: '1', name: 'TV', kind: 'speaker' }
  const usb = { id: '2', name: 'USB', kind: 'other' }
  const choices = devices.speakerOptions([tv, usb, { kind: 'headphones' }, { kind: 'cable' }], '2')
  assert.equal(choices.length, 1)
  assert.equal(devices.speakerSelection(choices, 'USB'), undefined)
  assert.equal(devices.speakerSelection(choices, null), tv)
  assert.equal(devices.speakerSelection([tv, usb], null), undefined)
  assert.equal(devices.speakerSelection(choices, 'TV'), tv)
  const duplicate = { ...tv, id: '3' }
  assert.equal(devices.resolveDevice([tv, duplicate], 'TV'), undefined)
  assert.equal(devices.resolveDevice([tv, duplicate], '3'), duplicate)
})

test('raw levels skip stage renders while session, warning and recording changes update them', () => {
  const t = { sessionId: 1, monitorEnabled: true, inputPeakDb: -42 }
  assert.equal(devices.sameIndicators(t, { ...t, inputPeakDb: -15, vocalRmsDb: -29 }), true)
  for (const change of [{ inputPeakDb: -100 }, { sessionId: 2 }, { feedbackLimited: true },
    { bridgeReconnecting: true }, { recordingSec: 3 }, { monitorEnabled: false }]) {
    assert.equal(devices.sameIndicators(t, { ...t, ...change }), false)
  }
})

test('media controls notify on both rejection and transport errors', async () => {
  const notices = []
  for (const send of [async () => true, async () => false, async () => { throw Error('offline') }]) {
    await media.controlPlayback(send, 'play_pause', value => notices.push(value))
  }
  assert.equal(notices.length, 2)
  assert.match(notices[0], /QQ/)
  assert.match(notices[1], /offline/)
})

const initial = {
  connected: true, revision: 7, trackGeneration: 1, trackKey: 'A', positionMs: 60000,
  isPlaying: true, playbackRate: 1, durationMs: 180000, timestampMs: Date.now(),
}
const snapshot = { playback: initial, lyrics: { trackGeneration: 1, trackKey: 'A', lines: [] } }

// Exercise the real listener ordering with a delayed bootstrap and in-memory hook state.
async function startSession(early) {
  const state = [], events = {}, ingested = []
  const hooks = {
    useCallback: cb => cb, useEffect: run => run(), useRef: current => ({ current }),
    useState(value) {
      const k = state.push(value) - 1
      return [value, next => { state[k] = typeof next === 'function' ? next(state[k]) : next }]
    },
  }
  class PlaybackClock { ingest(pb) { ingested.push(pb.revision) } }
  const { useLyricSession } = load('lyricSync', { react: hooks, './media': media, './clock': { PlaybackClock } })
  const api = { getBootstrap: async () => { early?.(events); return snapshot } }
  for (const name of ['onPlayback', 'onLyrics', 'onSettings', 'onFonts', 'onMode']) {
    api[name] = async cb => { events[name] = cb; return () => {} }
  }
  useLyricSession({ api, resyncWhenKtvActive: true, samePlayback: () => false })
  await new Promise(resolve => setImmediate(resolve))
  return { state, events, ingested }
}

test('a same-song progress event overtaking startup keeps lyrics and the newer position', async () => {
  const { state, ingested } = await startSession(e => e.onPlayback({ ...initial, revision: 8, positionMs: 63000 }))
  assert.equal(state[1].positionMs, 63000)
  assert.equal(state[2], snapshot.lyrics)
  assert.deepEqual(ingested, [8])
})

test('a track change or album key refinement discards stale startup lyrics', async () => {
  for (const trackGeneration of [1, 2]) {
    const { state } = await startSession(e => e.onPlayback({ ...initial, revision: 8, trackKey: 'B', trackGeneration }))
    assert.equal(state[1].trackKey, 'B')
    assert.equal(state[2], null)
  }
})

test('late lyrics cannot rewind the clock or replace a newer translation', async () => {
  const { state, events, ingested } = await startSession()
  const translated = { ...snapshot.lyrics, hasTranslation: true }
  events.onLyrics({ playback: { ...initial, revision: 9 }, lyrics: translated })
  events.onLyrics(snapshot)
  events.onPlayback({ ...initial, revision: 8 })
  assert.equal(state[2], translated)
  assert.deepEqual(ingested, [7])
  events.onPlayback({ ...initial, revision: 10 })
  assert.deepEqual(ingested, [7, 10])
})
