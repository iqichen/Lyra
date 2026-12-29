import type { AudioTelemetry, VoiceTuning } from './types'

export const prompts = ['保持安静', '正常说话，读「四季的风吹过山谷」', '用较轻的声音唱一句', '用平时唱副歌的音量再唱一句']
export const stageMs = 5000

type Sample = Pick<AudioTelemetry, 'inputPeakDb' | 'inputRmsDb' | 'inputTrebleDb'>
function percentile(xs: number[], fraction: number) {
  return [...xs].sort((a,b) => a-b)[Math.floor((xs.length - 1) * fraction)]
}

export class VoiceCheck {
  private samples: Sample[][] = [[], [], [], []]
  constructor(readonly input: string, readonly start: number) {}

  read(ms: number, sample: Sample) {
    const stage = Math.floor(ms / stageMs)
    if (stage < 0 || stage >= prompts.length || ms % stageMs < 800) return
    if ([sample.inputPeakDb, sample.inputRmsDb, sample.inputTrebleDb].every(Number.isFinite)) {
      this.samples[stage].push(sample)
    }
  }

  result(): VoiceTuning {
    if (this.samples.some(s => s.length < 30)) throw Error('采样不足，请保持 K 歌台开启后重试')
    const [room, talk, soft, loud] = this.samples
    const floor = percentile(room.map(s => s.inputRmsDb), 0.65)
    if (floor > -32) throw Error('背景声过大，请暂停伴奏，安静后重试')
    const voiced = [talk, soft, loud].map(s => s.filter(p => p.inputRmsDb > Math.max(-65, floor + 7)))
    if (voiced.some(s => s.length < 12)) throw Error('声音太弱或环境太吵，请检查麦克风并完成每一段')
    const peaks = voiced.flat().map(p => p.inputPeakDb)
    if (Math.max(...peaks) > -0.5) throw Error('麦克风接近过载，请稍微拉开距离再试')
    const speech = percentile(voiced[0].map(p => p.inputPeakDb), 0.85)
    const quiet = percentile(voiced[1].map(p => p.inputRmsDb), 0.65)
    const strong = percentile(voiced[2].map(p => p.inputRmsDb), 0.85)
    if (strong < quiet + 2) throw Error('轻唱和副歌太接近，请拉开两段音量再试')
    // Aim for speech near -9 dBFS while reserving peak headroom for loud phrases.
    const gainDb = Math.max(-12, Math.min(22, Math.round(Math.min(-9 - speech, -2 - percentile(peaks, 0.98)))))
    const brightness = percentile(voiced.flat().map(p => p.inputTrebleDb - p.inputRmsDb), 0.88)
    const bright = brightness > -9
    return {
      gainDb,
      compression: strong - quiet > 16 ? 0.16 : strong - quiet < 7 ? 0.23 : 0.20,
      reduction: quiet - floor < 12 ? -2 : floor > -53 ? 3 : floor < -66 ? -2 : 0,
      deEss: bright ? 0.12 : brightness > -15 ? 0.05 : 0,
      presence: bright ? -1 : brightness < -23 ? 0.5 : 0,
      body: bright ? 0.5 : 0,
    }
  }
}
