import { useLayoutEffect, useRef, useState } from 'react'
import { Check, ChevronDown, FolderOpen, RefreshCw, Volume2 } from 'lucide-react'
import type { Stage } from './useStage'

type SelectProps = {
  label: string
  value: string
  options: { id: string; label: string }[]
  disabled?: boolean
  up?: boolean
  active?: boolean
  openMenu: string | null
  setOpenMenu: (label: string | null) => void
  onChange: (id: string) => void
}

function GlassSelect({ label, value, options, disabled, up, active, openMenu, setOpenMenu, onChange }: SelectProps) {
  const open = openMenu === label && !disabled
  const selected = options.find((option) => option.id === value) ?? options[0]
  const menu = useRef<HTMLDivElement>(null)
  const trigger = useRef<HTMLButtonElement>(null)

  useLayoutEffect(() => {
    if (!open || !menu.current) return
    menu.current.querySelector('[aria-selected=true]')?.scrollIntoView({ block: 'nearest' })
    menu.current.scrollIntoView({ block: 'nearest' })
  }, [open])

  return (
    <div className="grid grid-cols-[62px_minmax(0,1fr)] items-center gap-2.5">
      <span className="flex items-center gap-1.5 text-xs text-white/60">
        {label}
        {active !== undefined && (
          <span
            className={`dot ${active ? 'bg-emerald-400/90' : 'bg-white/25'}`}
            title={active ? 'VB-Cable 伴奏已桥接' : 'VB-Cable 未连接'}
          />
        )}
      </span>
      <div
        className="relative"
        onBlur={(e) => {
          if (open && !e.currentTarget.contains(e.relatedTarget)) setOpenMenu(null)
        }}
      >
        <button
          ref={trigger}
          aria-label={label + ' ' + selected.label}
          aria-haspopup="listbox"
          aria-expanded={open}
          title={selected.label}
          disabled={disabled}
          className="w-full h-9 rounded-xl bg-white/[0.045] hover:bg-white/[0.08] border border-white/[0.08] px-3 flex items-center justify-between gap-2 text-xs text-white/85 transition-colors disabled:opacity-40"
          onClick={() => setOpenMenu(open ? null : label)}
        >
          <span className="truncate">{selected.label}</span>
          <ChevronDown size={13} className={`shrink-0 transition-transform duration-150 ${open ? 'rotate-180' : ''}`} />
        </button>
        {open && (
          <div
            ref={menu}
            role="listbox"
            aria-label={label}
            className={`absolute left-0 right-0 z-30 rounded-xl border border-white/[0.11] bg-[#0D101B]/95 backdrop-blur-2xl shadow-[0_14px_36px_rgba(0,0,0,0.55)] p-1 max-h-48 overflow-y-auto lyra-scroll ${up ? 'bottom-full mb-1' : 'top-full mt-1'}`}
          >
            {options.map((option) => (
              <button
                key={option.id}
                role="option"
                aria-selected={option === selected}
                title={option.label}
                className={`w-full rounded-lg px-2.5 py-2 text-xs flex items-center justify-between gap-2 hover:bg-white/[0.08] ${option === selected ? 'bg-amber-300/[0.14] text-amber-200' : 'text-white/80'}`}
                onClick={() => {
                  setOpenMenu(null)
                  trigger.current?.focus({ preventScroll: true })
                  onChange(option.id)
                }}
              >
                <span className="truncate">{option.label}</span>
                {option === selected && <Check size={13} className="shrink-0" />}
              </button>
            ))}
          </div>
        )}
      </div>
    </div>
  )
}

const action = 'inline-flex items-center gap-1 rounded-full px-2.5 py-1 text-[11px] text-white/60 hover:text-white hover:bg-white/[0.08] transition-colors'
const folder = 'flex items-center justify-center gap-1.5 h-8 rounded-xl bg-white/[0.04] hover:bg-white/[0.08] border border-white/[0.06] text-xs text-white/75 hover:text-white transition-colors'
const heading = 'text-[11px] tracking-wider text-white/40'
const deviceOption = ({ name }: { name: string }) => ({ id: name, label: name })
const systemDefault = { id: '', label: '系统默认' }

export function EnginePopover({ stage }: { stage: Stage }) {
  const [openMenu, setOpenMenu] = useState<string | null>(null)
  const menu = { openMenu, setOpenMenu }
  const {
    api, settings: s, telemetry: t, inputDevices, outputDevices, fonts, speakerMode,
    setTelemetry, showToast, monitorOn, micSilent, speakerDevices,
  } = stage
  if (!s) return null
  const report = (e: unknown) => showToast(String(e))
  const warnings = [t?.error, t?.clipping && '声音过载，请降低增益', monitorOn && micSilent && '麦克风暂无输入信号'].filter(Boolean)
  return (
    <section
      role="dialog"
      aria-label="音频引擎与歌词设置"
      className="panel absolute top-full right-0 w-[368px] max-w-[calc(100vw-24px)] max-h-[calc(100vh-148px)] flex flex-col text-left whitespace-normal"
    >
      <div className="panel-scroll lyra-scroll space-y-4">
        <div className="space-y-2.5">
          <div className="flex items-center justify-between">
            <h3 className={heading}>音频设备</h3>
            <div className="flex gap-1">
              <button className={action} onClick={() => stage.refreshDevices().catch(report)}>
                <RefreshCw size={12} />刷新
              </button>
              <button className={action} onClick={stage.handleTestTone}>
                <Volume2 size={12} />{speakerMode ? '测试外放' : '测试耳机'}
              </button>
            </div>
          </div>
          <GlassSelect
            {...menu}
            label="麦克风"
            disabled={speakerMode}
            value={s.inputDevice ?? ''}
            options={[systemDefault, ...inputDevices.map(deviceOption)]}
            onChange={(id) => api.setAudioDevices(id || null, s.outputDevice).then(setTelemetry).catch(report)}
          />
          <GlassSelect
            {...menu}
            label="耳机"
            disabled={speakerMode}
            value={s.outputDevice ?? ''}
            options={[systemDefault, ...outputDevices.map(deviceOption)]}
            onChange={(id) => api.setAudioDevices(s.inputDevice, id || null).then(setTelemetry).catch(report)}
          />
          <GlassSelect
            {...menu}
            label="外放"
            disabled={speakerMode || stage.switching || !speakerDevices.length}
            value={stage.speakerTarget}
            options={speakerDevices.length ? speakerDevices.map(deviceOption) : [{ id: '', label: '暂无可用设备' }]}
            onChange={stage.setSpeakerChoice}
          />
          <GlassSelect
            {...menu}
            label="伴奏桥"
            up
            active={!!t?.bgmActive}
            disabled={speakerMode}
            value={s.bgmDevice ?? ''}
            options={[{ id: '', label: '自动选择 VB-Cable' }, ...inputDevices.map(deviceOption)]}
            onChange={(id) => api.setBgmDevice(id || null).then(setTelemetry).catch(report)}
          />
          {!!warnings.length && (
            <p className="rounded-xl bg-amber-300/[0.07] px-3 py-2 text-[11px] text-amber-200/85 break-words">
              {warnings.join(' · ')}
            </p>
          )}
        </div>
        <div className="border-t border-white/[0.07] pt-3.5 space-y-2.5">
          <div className="flex items-center justify-between">
            <h3 className={heading}>歌词与文件</h3>
            <button className={action} onClick={() => api.refreshFonts().then(stage.setFonts).catch(report)}>
              <RefreshCw size={12} />刷新
            </button>
          </div>
          <GlassSelect
            {...menu}
            label="字体"
            up
            value={s.lyricFont}
            options={fonts.length ? fonts : [{ id: '', label: 'fonts/ · 系统默认' }]}
            onChange={(id) => api.setLyricFont(id).catch(report)}
          />
          <div className="grid grid-cols-2 gap-2 pt-1">
            <button className={folder} onClick={() => api.openFontsDir().catch(report)}><FolderOpen size={13} />字体目录</button>
            <button className={folder} onClick={() => api.openRecordingsDir().catch(report)}><FolderOpen size={13} />录音目录</button>
          </div>
        </div>
      </div>
    </section>
  )
}
