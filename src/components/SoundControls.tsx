import React from 'react'
import { clamp01 } from '../api'
import type { Stage } from './useStage'
import type { AppSettings } from '../types'

export const ControlSlider = React.memo(function ControlSlider({
  label,
  value,
  min,
  max,
  step = 1,
  display,
  onChange,
}: {
  label: string
  value: number
  min: number
  max: number
  step?: number
  display: string
  onChange: (v: number) => void
}) {
  const pct = clamp01((value - min) / (max - min)) * 100
  return (
    <div className="space-y-2 pb-1">
      <div className="flex items-center justify-between text-xs">
        <span className="text-white/75">{label}</span>
        <span className="font-mono text-[11px] text-white/70">{display}</span>
      </div>
      <input
        aria-label={label}
        type="range"
        className="lyra-slider block w-full"
        min={min}
        max={max}
        step={step}
        value={value}
        style={{ backgroundSize: `${pct}% 100%` }}
        onChange={(e) => onChange(Number(e.target.value))}
      />
    </div>
  )
})

type Props = { stage: Stage; settings: AppSettings }

export function AdvancedSound({ stage, settings }: Props) {
  const { telemetry, updateVocal } = stage
  return (
    <details className="space-y-3">
      <summary>进阶细节调节</summary>
      <ControlSlider
        label="麦克风增益"
        value={settings.vocal.gainDb}
        min={-12}
        max={30}
        step={0.5}
        display={`${settings.vocal.gainDb > 0 ? '+' : ''}${settings.vocal.gainDb.toFixed(1)} dB`}
        onChange={(v) => updateVocal({ gainDb: v })}
      />
      {settings.vocal.bypass ? (
        <div className="text-xs text-white/70 leading-relaxed">
          原声旁路已开启，仅保留增益、人声音量和总输出保护。
        </div>
      ) : (
        <>
          <ControlSlider
            label="动态去齿音"
            value={Math.round(settings.vocal.deEss * 100)}
            min={0}
            max={100}
            display={`${Math.round(settings.vocal.deEss * 100)}%`}
            onChange={(v) => updateVocal({ deEss: v / 100 }, 'custom')}
          />
          <ControlSlider
            label="停唱轻降噪"
            value={settings.vocal.quietReductionDb}
            min={0}
            max={18}
            display={settings.vocal.quietReductionDb ? `−${settings.vocal.quietReductionDb} dB` : '关闭'}
            onChange={(v) => updateVocal({ quietReductionDb: v }, 'custom')}
          />
          <ControlSlider
            label="中低频厚度 (320 Hz)"
            value={settings.vocal.bodyDb}
            min={-6}
            max={4}
            step={0.5}
            display={`${settings.vocal.bodyDb > 0 ? '+' : ''}${settings.vocal.bodyDb.toFixed(1)} dB`}
            onChange={(v) => updateVocal({ bodyDb: v }, 'custom')}
          />
          <ControlSlider
            label="混响湿声比例"
            value={Math.round(settings.vocal.wet * 100)}
            min={0}
            max={100}
            display={`${Math.round(settings.vocal.wet * 100)}%`}
            onChange={(v) => updateVocal({ wet: v / 100 }, 'custom')}
          />
          <ControlSlider
            label="混响空间大小"
            value={Math.round(settings.vocal.room * 100)}
            min={10}
            max={100}
            display={`${Math.round(settings.vocal.room * 100)}%`}
            onChange={(v) => updateVocal({ room: v / 100 }, 'custom')}
          />
          <ControlSlider
            label="人声清亮润色 (4.2 kHz)"
            value={settings.vocal.presenceDb}
            min={-4}
            max={8}
            step={0.5}
            display={`${settings.vocal.presenceDb > 0 ? '+' : ''}${settings.vocal.presenceDb.toFixed(1)} dB`}
            onChange={(v) => updateVocal({ presenceDb: v }, 'custom')}
          />
          <ControlSlider
            label="低切防喷麦 (HPF)"
            value={Math.round(settings.vocal.highpassHz)}
            min={0}
            max={240}
            step={5}
            display={`${Math.round(settings.vocal.highpassHz)} Hz`}
            onChange={(v) => updateVocal({ highpassHz: v }, 'custom')}
          />
          <ControlSlider
            label="AI 环境降噪"
            value={Math.round((settings.vocal.denoise ?? 0) * 100)}
            min={0}
            max={100}
            display={
              Math.round((settings.vocal.denoise ?? 0) * 100) === 0
                ? '关闭（极限低延迟）'
                : `${Math.round((settings.vocal.denoise ?? 0) * 100)}%`
            }
            onChange={(v) => updateVocal({ denoise: v / 100 })}
          />
          <p className="text-[11px] leading-relaxed text-white/60">
            {telemetry?.online && telemetry.outputRate !== 48000
              ? '当前输出不是 48 kHz，AI 降噪已旁路。'
              : telemetry?.denoiseDelayMs
                ? `AI 降噪额外延迟约 ${telemetry.denoiseDelayMs.toFixed(1)} ms`
                : '停唱轻降噪不增加音频缓冲。AI 降噪会额外等待约 10–20 ms。'}
          </p>
        </>
      )}
    </details>
  )
}
