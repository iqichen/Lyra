import { useEffect, useState } from 'react'
import { startPreviewCheck, type Stage } from './useStage'
import { AdvancedSound } from './SoundControls'
import { prompts, stageMs, VoiceCheck } from '../calibration'
import type { AppSettings, AudioTelemetry, VoiceTuning } from '../types'

type Props = {
  api: Stage['api']
  telemetry: AudioTelemetry | null
  playing: boolean
  busy: boolean
  settings: AppSettings
  onApply: (next: AppSettings) => void
  notify: (text: string) => void
}

function Calibration({ api, telemetry: t, playing, busy, settings, onApply, notify }: Props) {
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
      if (t.monitorEnabled) await api.setMonitorEnabled(false)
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
    const elapsed = performance.now() - check.start
    if (elapsed < prompts.length * stageMs) {
      setSeconds(Math.floor(elapsed / 1000))
      check.read(elapsed, t)
      return
    }
    try {
      setResult(check.result())
    } catch (error) {
      notify((error as Error).message)
      setCheck(null)
    }
  }, [t, canCheck, check, result, notify])

  const apply = async (tuning: VoiceTuning | null, listen = false) => {
    setPending(true)
    try {
      onApply(await api.applyVoiceCheck(tuning))
      setCheck(null)
      setResult(null)
      if (listen) await api.setMonitorEnabled(true)
      notify(tuning ? '声音校准已应用，可随时还原' : '已恢复校准前的音色和增益')
    } catch (e) {
      notify(String(e))
    } finally {
      setPending(false)
    }
  }

  return (
    <section className="space-y-2 border-y border-white/[0.07] py-3">
      <div className="flex justify-between items-center">
        <button className="panel-action" disabled={pending || preparing || !!check || !t?.online || recording || busy} onClick={start}>
          {preparing ? '准备采样…' : '20 秒量身调音'}
        </button>
        {check ? (
          <button
            className="panel-action"
            disabled={pending}
            onClick={() => {
              setCheck(null)
              setResult(null)
            }}
          >
            取消
          </button>
        ) : (
          settings.profile && (
            <button className="panel-action" disabled={pending || recording || preparing} onClick={() => apply(null)}>
              恢复校准前设置
            </button>
          )
        )}
      </div>
      {result ? (
        <>
          <p className="leading-relaxed text-white/70">
            调音预览 · 建议增益 {result.gainDb} dB · 压缩
            {result.compression < 0.2 ? '加强' : result.compression > 0.2 ? '减弱' : '不变'}
            <br />
            去齿音 +{Math.round(result.deEss * 100)}% · 轻降噪 {result.reduction > 0 ? '+' : ''}
            {result.reduction} dB
            <br />
            厚度 +{result.body} dB · 清亮度 {result.presence} dB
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
              className="bg-white/70 h-full"
              style={{ width: ((seconds + 1) / ((stageMs / 1000) * prompts.length)) * 100 + '%' }}
            />
          </div>
        </div>
      ) : (
        <p className="text-[11px] leading-relaxed text-white/55">
          {recording
            ? '请先结束录音'
            : '自动暂停音乐和耳返，依次安静、说话、轻唱、唱副歌。仅测量，不保存音频。'}
        </p>
      )}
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
      className="panel absolute bottom-full mb-3 left-1 min-[900px]:left-4 min-[1280px]:left-6 w-[380px] max-w-[calc(100vw-24px)] max-h-[calc(100vh-168px)] overflow-y-auto lyra-scroll p-4 space-y-3.5"
    >
      <div className="flex items-center gap-3">
        <span className="mr-auto">人声预设</span>
        <button
          aria-pressed={settings.vocal.bypass}
          onClick={() => updateVocal({ bypass: !settings.vocal.bypass })}
        >
          原声对比
        </button>
        <button className="panel-action" disabled={!savedMix} onClick={() => selectPreset('restore')}>
          还原音色
        </button>
      </div>
      <div className="grid grid-cols-4">
        {groups.map((name) => (
          <button key={name} aria-pressed={name === group} onClick={() => setGroup(name)}>
            {name}
          </button>
        ))}
      </div>
      <div className="grid grid-cols-2 gap-1">
        {presets
          .filter((p) => p.group === group)
          .map((p) => (
            <button
              className="text-left"
              key={p.id}
              aria-pressed={!settings.vocal.bypass && settings.vocalPreset === p.id}
              onClick={() => selectPreset(p.id)}
            >
              {p.label}
              <small className="block text-white/50">{p.desc}</small>
            </button>
          ))}
      </div>
      <Calibration
        api={stage.api}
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
      <div className="flex justify-between">
        <button className="panel-action" onClick={() => stage.api.openRecordingsDir().catch((e) => showToast(String(e)))}>
          录音文件夹
        </button>
      </div>
      <AdvancedSound stage={stage} settings={settings} />
    </section>
  )
}
