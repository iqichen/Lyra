import { ControlSlider } from './SoundControls'
import type { Stage } from './useStage'

export function VolumePopover({ stage }: { stage: Stage }) {
  const { settings, speakerMode, speakerPercent, changeSpeakerVolume, updateVocal } = stage
  if (!settings) return null
  return (
    <section
      role="dialog"
      aria-label="音量"
      className="panel absolute bottom-full mb-3 right-1 min-[900px]:right-4 min-[1280px]:right-6 w-[280px] max-w-[calc(100vw-24px)] max-h-[calc(100vh-168px)] overflow-y-auto lyra-scroll p-4 space-y-3.5"
    >
      <ControlSlider
        label="总音量"
        min={0}
        max={100}
        value={speakerPercent}
        display={speakerPercent + '%'}
        onChange={changeSpeakerVolume}
      />
      <ControlSlider
        label="人声音量"
        value={Math.round(settings.vocal.monitorVolume * 100)}
        min={0}
        max={100}
        display={`${Math.round(settings.vocal.monitorVolume * 100)}%`}
        onChange={(v) => updateVocal({ monitorVolume: v / 100 })}
      />
      {(settings.exclusiveMode || speakerMode) ? (
        <ControlSlider
          label="伴奏音量"
          value={Math.round((settings.vocal.bgmVolume ?? 0.5) * 100)}
          min={0}
          max={120}
          display={`${Math.round((settings.vocal.bgmVolume ?? 0.5) * 100)}%`}
          onChange={(v) => updateVocal({ bgmVolume: v / 100 })}
        />
      ) : (
        <p className="text-[11px] text-white/55">伴奏音量仅在双独占或外放桥接时可调</p>
      )}
      {speakerMode && stage.telemetry?.feedbackLimited && (
        <p className="text-amber-200 text-[11px]" role="status">疑似啸叫，已自动降低人声约 12 dB，请拉低总音量并移开麦克风</p>
      )}
    </section>
  )
}
