import { formatSigned } from '../api'
import { Sparkles } from 'lucide-react'
import { useEffect, useState } from 'react'
import { startPreviewCheck, type Stage } from './useStage'
import { AdvancedSound } from './SoundControls'
import { prompts, stageMs, VoiceCheck } from '../calibration'
import type { AppSettings, AudioTelemetry, VoiceTuning } from '../types'

type Props = {
  api: Stage['api']
  samples: Stage['samples']
  telemetry: AudioTelemetry | null
  playing: boolean
  busy: boolean
  settings: AppSettings
  onApply: (next: AppSettings) => void
  notify: (text: string) => void
}

function Calibration({ api, samples, telemetry: t, playing, busy, settings, onApply, notify }: Props) {
  const [check, setCheck] = useState<VoiceCheck | null>(null)
  const [seconds, setSeconds] = useState(0)
  const [result, setResult] = useState<VoiceTuning | null>(null)
  const [pending, setPending] = useState(false)
  const [preparing, setPreparing] = useState(false)
  const canCheck = t?.online && !playing && !t.monitorEnabled && !t.recording && !busy
  const recording = !!t?.recording

  const start = async () => {
    if (!t) return
    setPending(true)
    try {
      if (playing && !(await api.mediaControl('play_pause'))) throw Error('无法暂停 QQ 音乐，请检查播放连接')
      if (t.monitorEnabled) await api.setMonitorEnabled(false, t.sessionId)
      setPreparing(true)
    } catch (e) {
      notify(String(e))
    } finally {
      setPending(false)
    }
  }

  useEffect(() => {
    if (!preparing) return
    if (canCheck && t) {
      if (import.meta.env.DEV) startPreviewCheck()
      setSeconds(0)
      setCheck(new VoiceCheck(t.activeInput, performance.now()))
      setPreparing(false)
    }
  }, [preparing, canCheck, t])

  useEffect(() => {
    if (!preparing) return
    const timeout = window.setTimeout(() => {
      setPreparing(false)
      notify('未确认播放或耳返已暂停，请重试')
    }, 5000)
    return () => window.clearTimeout(timeout)
  }, [preparing, notify])
  const stage = Math.min(prompts.length - 1, Math.floor(seconds / (stageMs / 1000)))

  useEffect(() => {
    if (!check) return
    if (!t || !canCheck || t.activeInput !== check.input) {
      setCheck(null)
      setResult(null)
      notify('校准已取消，请暂停伴奏、关闭人声监听并保持设备连接')
      return
    }
    if (result) return
    return samples.subscribe(sample => {
      if (!sample.online || sample.sessionId !== t.sessionId || sample.monitorEnabled) return
      const elapsed = performance.now() - check.start
      if (elapsed < prompts.length * stageMs) {
        setSeconds(Math.floor(elapsed / 1000))
        check.read(elapsed, sample)
        return
      }
      try {
        setResult(check.result())
      } catch (error) {
        notify((error as Error).message)
        setCheck(null)
      }
    })
  }, [t, canCheck, check, result, notify, samples])

  const apply = async (tuning: VoiceTuning | null, listen = false) => {
    setPending(true)
    try {
      onApply(await api.applyVoiceCheck(tuning))
      setCheck(null)
      setResult(null)
      if (listen && t) await api.setMonitorEnabled(true, t.sessionId)
      notify(tuning ? '声音校准已应用，可随时还原' : '已恢复校准前的音色和增益')
    } catch (e) {
      notify(String(e))
    } finally {
      setPending(false)
    }
  }

  const action = 'rounded-full px-2.5 py-1 text-[11px] bg-white/[0.06] hover:bg-white/[0.12] text-white/80 hover:text-white'
  return (
    <section className="rounded-xl bg-white/[0.03] border border-white/[0.06] px-3 py-2.5 space-y-2">
      <div className="flex items-center gap-2">
        <Sparkles size={14} className="text-amber-300/80" />
        <span className="mr-auto text-xs text-white/85">量身调音</span>
        {check ? (
          <button className={action} disabled={pending} onClick={() => {
            setCheck(null)
            setResult(null)
          }}>
            取消
          </button>
        ) : (
          <>
            {settings.profile && (
              <button className={action} title="恢复校准前设置" disabled={pending || recording || preparing} onClick={() => apply(null)}>
                恢复
              </button>
            )}
            <button
              className={action}
              title={recording ? '请先结束录音' : '自动暂停音乐和耳返，仅测量，不保存音频'}
              disabled={pending || preparing || !t?.online || recording || busy}
              onClick={start}
            >
              {preparing ? '准备采样…' : '开始 20s'}
            </button>
          </>
        )}
      </div>
      {result ? (
        <>
          <p className="leading-relaxed text-white/70">
            调音预览 · 建议增益 {formatSigned(result.gainDb)} dB · 压缩
            {result.compression < 0.2 ? '加强' : result.compression > 0.2 ? '减弱' : '不变'}
            <br />
            去齿音 {formatSigned(Math.round(result.deEss * 100))}% · 轻降噪 {formatSigned(result.reduction)} dB
            <br />
            厚度 {formatSigned(result.body)} dB · 清亮度 {formatSigned(result.presence)} dB
          </p>
          <button className="panel-confirm w-full" disabled={pending} onClick={() => apply(result)}>
            应用此调音
          </button>
          {!t?.speakerMode && (
            <button className="panel-action" disabled={pending} onClick={() => apply(result, true)}>
              应用并开启耳返试听
            </button>
          )}
        </>
      ) : check ? (
        <div aria-live="polite" className="leading-relaxed text-white/80">
          {stage + 1}/4 · {prompts[stage]} · {((stage + 1) * stageMs) / 1000 - seconds} 秒
          <div className="mt-2 rounded-full h-1 overflow-hidden bg-white/10">
            <div
              className="bg-gradient-to-r from-amber-400/80 to-amber-200/95 h-full transition-all"
              style={{ width: ((seconds + 1) / ((stageMs / 1000) * prompts.length)) * 100 + '%' }}
            />
          </div>
        </div>
      ) : null}
    </section>
  )
}

export function SoundPopover({ stage }: { stage: Stage }) {
  const {
    settings,
    telemetry,
    group,
    setGroup,
    groups,
    presets,
    selectPreset,
    savedMix,
    updateVocal,
    routeBusy,
    showToast,
  } = stage
  if (!settings) return null
  return (
    <section
      role="dialog"
      aria-label="声音预设"
      className="panel absolute bottom-full mb-3 left-1 min-[900px]:left-4 min-[1280px]:left-6 w-[356px] max-w-[calc(100vw-24px)] max-h-[calc(100vh-168px)] flex flex-col"
    >
      <div className="panel-scroll lyra-scroll space-y-3.5">
        <div className="flex items-center gap-2">
          <div role="radiogroup" aria-label="音色分类" className="flex-1 grid grid-cols-4 p-0.5 rounded-xl bg-white/[0.045] border border-white/[0.06]">
            {groups.map((name) => (
              <button
                key={name}
                role="radio"
                aria-checked={name === group}
                className={`h-7 rounded-[9px] ${name === group ? 'bg-white/[0.13] text-white font-medium' : 'text-white/50 hover:text-white/85'}`}
                onClick={() => setGroup(name)}
              >
                {name}
              </button>
            ))}
          </div>
          <button
            role="switch"
            aria-checked={settings.vocal.bypass}
            className={`h-8 px-2.5 rounded-xl text-xs border transition-colors ${settings.vocal.bypass
              ? 'bg-amber-300/[0.14] border-amber-300/35 text-amber-100 shadow-[0_0_16px_rgba(251,191,36,0.12)]'
              : 'bg-white/[0.045] border-white/[0.06] text-white/60 hover:text-white hover:bg-white/[0.08]'}`}
            onClick={() => updateVocal({ bypass: !settings.vocal.bypass })}
          >
            原声
          </button>
          {savedMix && (
            <button className="text-white/60 hover:text-white" onClick={() => selectPreset('restore')}>还原</button>
          )}
        </div>
        <div role="radiogroup" aria-label="音色" className="grid grid-cols-2 gap-2">
          {presets.filter((p) => p.group === group).map((p) => {
            const selected = !settings.vocal.bypass && settings.vocalPreset === p.id
            return (
              <button
                key={p.id}
                role="radio"
                aria-checked={selected}
                className={`relative min-w-0 rounded-xl px-3 py-2.5 text-left transition-all border ${selected
                  ? 'bg-amber-300/[0.14] border-amber-300/35 text-amber-100 shadow-[0_0_20px_rgba(251,191,36,0.12)]'
                  : 'bg-white/[0.035] hover:bg-white/[0.075] border-white/[0.05] text-white/85'}`}
                onClick={() => selectPreset(p.id)}
              >
                {selected && <span className="absolute top-3 right-3 w-1.5 h-1.5 rounded-full bg-amber-300" />}
                <span className="block text-[13px] font-medium leading-tight">{p.label}</span>
                <small className={`block truncate text-[11px] mt-1 ${selected ? 'text-amber-200/70' : 'text-white/45'}`}>{p.desc}</small>
              </button>
            )
          })}
        </div>
        <Calibration
          api={stage.api}
          samples={stage.samples}
          telemetry={telemetry}
          playing={!!stage.playback?.isPlaying}
          busy={routeBusy}
          settings={settings}
          notify={showToast}
          onApply={(next) => {
            stage.setSettings(next)
            stage.setSavedMix(null)
            setGroup(presets.find((p) => p.id === next.vocalPreset)?.group ?? group)
          }}
        />
        <AdvancedSound stage={stage} settings={settings} />
      </div>
    </section>
  )
}
