import assert from 'node:assert/strict'
import {test} from 'node:test'
import {readFileSync} from 'node:fs'
import vm from 'node:vm'
import ts from 'typescript'

const source = readFileSync(new URL('../src/catalog.ts', import.meta.url), 'utf8')
const env = { exports: {} }
vm.runInNewContext(ts.transpile(source, { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 }), env)
const {matchesSong} = env.exports

const song = {title: '为你写诗', artist: '吴克群', album: '为你写诗', durationMs: 285000}
const pb = {...song, connected:true, isPlaying:true, durationMs:285707}
test('song confirmation waits for new duration and playing state', () => {
  assert.equal(matchesSong(song, {...pb, durationMs:235632}), false)
  assert.equal(matchesSong(song, {...pb, durationMs:0}), false)
  assert.equal(matchesSong(song, {...pb, isPlaying:false}), false)
  assert.equal(matchesSong(song, pb), true)
})
test('song confirmation distinguishes versions, artists and bilingual separators', () => {
  assert.equal(matchesSong(song, {...pb, title: '为你写诗 (Live)'}), false)
  assert.equal(matchesSong(song, {...pb, artist:'另一位歌手'}), false)
  assert.equal(matchesSong(song, {...pb, album:'演唱会'}), false)
  assert.equal(matchesSong({...song,artist:'A / B'}, {...pb,artist:'B、A'}), true)
})
