import assert from 'node:assert/strict'
import { test } from 'node:test'
import { readFileSync } from 'node:fs'
import vm from 'node:vm'
import ts from 'typescript'

const code = readFileSync(new URL('../src/calibration.ts', import.meta.url), 'utf8')
const env = { exports: {} }
vm.runInNewContext(ts.transpile(code, { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 }), env)
const { VoiceCheck } = env.exports

function simulate(levels, treble = -16) {
  const check = new VoiceCheck('test', 0)
  levels.forEach((db, i) => {
    for (let ms = 0; ms < 5000; ms += 45) {
      const rms = ms < 800 ? -1 : db
      check.read(i * 5000 + ms, { inputRmsDb: rms, inputPeakDb: rms + 6, inputTrebleDb: rms + treble })
    }
  })
  return check.result()
}

test('calibration ignores transitions, preserves headroom and adjusts bright input', () => {
  const result = simulate([-57,-29,-40,-22], -8)
  assert.equal(result.gainDb, 14)
  assert.equal(result.deEss, 0.12)
  assert.equal(result.compression, 0.16)
  assert.equal(result.presence, -1)
  assert.equal(simulate([-60,-30,-36,-16]).gainDb, 8)
})

test('insufficient, quiet, noisy, clipped or reversed samples cannot be applied', () => {
  assert.throws(() => simulate([-48]), /采样不足/)
  assert.throws(() => simulate([-100,-100,-100,-100]), /声音太弱/)
  assert.throws(() => simulate([-28,-25,-28,-20]), /背景声/)
  assert.throws(() => simulate([-50,-25,-36,-6]), /过载/)
  assert.throws(() => simulate([-60,-25,-22,-35]), /轻唱/)
})
