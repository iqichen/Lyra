import assert from 'node:assert/strict'
import { test } from 'node:test'
import { readFileSync } from 'node:fs'
import vm from 'node:vm'
import ts from 'typescript'

const source = readFileSync(new URL('../src/clock.ts', import.meta.url), 'utf8')
test('latency shows immediately, ignores spikes, updates once per second and clears on stop', () => {
  const code = readFileSync(new URL('../src/latency.ts', import.meta.url), 'utf8')
  const env = { exports: {} }
  vm.runInNewContext(ts.transpile(code, { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 }), env)
  const view = new env.exports.LatencyDisplay()
  assert.equal(view.read(3, 'a', 0), 3)
  for (let t = 45; t < 1000; t += 45) assert.equal(view.read(t === 450 ? 37 : 4, 'a', t), 3)
  assert.equal(view.read(4.2, 'a', 1000), 4)
  assert.equal(view.read(null, 'a', 1010), 4)
  assert.equal(view.read(9, 'b', 1030), 9)
  assert.equal(view.read(null, '', 1050), null)
})
const js = ts.transpile(source, {
  target: ts.ScriptTarget.ES2022,
  module: ts.ModuleKind.CommonJS,
})

function setup() {
  let now = 100000
  const environment = {
    exports: {},
    performance: { now: () => now },
    Date: { now: () => now },
    requestAnimationFrame: () => 1,
    cancelAnimationFrame() {},
  }
  vm.runInNewContext(js, environment)
  const clock = new environment.exports.PlaybackClock()
  const sample = {
    connected: true, isPlaying: true, trackKey: 'a', trackGeneration: 1,
    positionMs: 20000, timestampMs: now, durationMs: 230000, playbackRate: 1,
  }
  return { clock, sample, advance: ms => (now += ms) }
}

test('a delayed cover update uses a fresh position and timestamp together', () => {
  const { clock, sample, advance } = setup()
  clock.ingest(sample)
  const timestampMs = advance(300)
  const positionMs = clock.now()
  clock.ingest({ ...sample, timestampMs, positionMs, coverId: 'new' })
  assert.equal(clock.now(), 20300)
})

test('rate applies to delivery time, local prediction and seek rollback', () => {
  const { clock, sample, advance } = setup()
  advance(100)
  clock.ingest({ ...sample, playbackRate: 1.5 })
  assert.equal(clock.now(), 20150)
  advance(200)
  assert.equal(clock.now(), 20450)
  clock.manualSeek(64000)
  advance(100)
  clock.revertSeek()
  assert.equal(clock.now(), 20600)
})

test('pause and a track switch override a pending seek', () => {
  const { clock, sample, advance } = setup()
  clock.ingest(sample)
  clock.manualSeek(90000)
  clock.ingest({ ...sample, isPlaying: false })
  advance(2000)
  assert.equal(clock.now(), 20000)
  clock.ingest({ ...sample, timestampMs: advance(20), trackGeneration: 2, positionMs: 0 })
  assert.equal(clock.now(), 0)
})
