import type { Stage } from './useStage'

export function EnginePopover({ stage }: { stage: Stage }) {
  const {
    api,
    settings: s,
    telemetry: t,
    latencyMs,
    inputDevices,
    outputDevices,
    fonts,
    speakerMode,
    setTelemetry,
    showToast,
    monitorOn,
    micSilent,
  } = stage
  if (!s) return null
  const report = (e: unknown) => showToast(String(e))
  const cable = inputDevices.some((d) => /cable output|vb-audio|virtual cable/i.test(d.name))
  const configure = (enabled: boolean, device: string | null) =>
    api.setExclusiveConfig(enabled, device).then(setTelemetry).catch(report)
  const deviceSelect = (label: string, input: boolean) => (
    <label>
      {label}
      <select
        disabled={speakerMode}
        value={(input ? s.inputDevice : s.outputDevice) ?? ''}
        onChange={(e) => {
          const name = e.target.value || null
          api
            .setAudioDevices(input ? name : s.inputDevice, input ? s.outputDevice : name)
            .then(setTelemetry)
            .catch(report)
        }}
      >
        <option value="">系统默认</option>
        {(input ? inputDevices : outputDevices).map((d) => (
          <option key={d.name}>{d.name}</option>
        ))}
      </select>
    </label>
  )
  return (
    <section
      role="dialog"
      aria-label="音频引擎与歌词设置"
      className="panel absolute top-14 left-1/2 -translate-x-1/2 w-[416px] max-w-[calc(100vw-24px)] max-h-[calc(100vh-168px)] overflow-y-auto lyra-scroll p-5 space-y-4"
    >
      <div className="space-y-3 border-b border-white/[0.07] pb-4">
        <div className="flex justify-between items-center">
          <button
            disabled={speakerMode}
            aria-pressed={s.exclusiveMode}
            onClick={() => configure(!s.exclusiveMode, s.bgmDevice)}
          >
            双独占极速模式 · {s.exclusiveMode ? '开' : '关'}
          </button>
          <span className="text-amber-300 tabular-nums">
            {latencyMs == null ? '—' : latencyMs.toFixed(1) + ' ms'}
          </span>
        </div>
        <p>
          VB-Cable ·{' '}
          {t?.bgmActive ? '伴奏已桥接 · ' + t.activeBgm : cable ? '未连接' : '未检测到，请参阅 SETUP.md'}
        </p>
        <label>
          伴奏采集
          <select
            disabled={speakerMode || !s.exclusiveMode}
            value={s.bgmDevice ?? ''}
            onChange={(e) => configure(true, e.target.value || null)}
          >
            <option value="">自动选择 VB-Cable</option>
            {inputDevices.map((d) => (
              <option key={d.name}>{d.name}</option>
            ))}
          </select>
        </label>
      </div>
      {deviceSelect('输入麦克风', true)}
      {deviceSelect('输出耳机', false)}
      <label>
        外放设备
        <select
          disabled={speakerMode || stage.switching || !stage.speakerDevices.length}
          value={stage.speakerTarget}
          onChange={(e) => stage.setSpeakerChoice(e.target.value)}
        >
          {!stage.speakerDevices.length && <option value="">暂无可用设备</option>}
          {stage.speakerDevices.map((d) => (
            <option key={d.name}>{d.name}</option>
          ))}
        </select>
      </label>
      <div className="flex justify-between">
        <button className="panel-action" onClick={() => stage.refreshDevices().catch(report)}>刷新设备</button>
        <button className="panel-action" onClick={stage.handleTestTone}>{speakerMode ? '测试外放' : '测试耳机'}</button>
      </div>
      {t?.error && <p>{t.error}</p>}
      {t?.clipping && <p>声音过载，请降低增益</p>}
      {monitorOn && micSilent && <p>麦克风暂无输入信号</p>}
      <div className="border-t border-white/[0.07] pt-4 flex gap-3 items-center">
        <span className="mr-auto">歌词偏移 · {(s.offsetMs / 1000).toFixed(1)}s</span>
        <button className="panel-action" onClick={() => api.adjustOffsetMs(-100).catch(report)}>-0.1s</button>
        <button className="panel-action" onClick={() => api.resetOffsetMs().catch(report)}>归零</button>
        <button className="panel-action" onClick={() => api.adjustOffsetMs(100).catch(report)}>+0.1s</button>
      </div>
      <button aria-pressed={s.bilingual} onClick={() => api.setBilingual(!s.bilingual).catch(report)}>
        双语翻译 · {s.bilingual ? '开' : '关'}
      </button>
      <label>
        歌词字体
        <select value={s.lyricFont} onChange={(e) => api.setLyricFont(e.target.value).catch(report)}>
          {!fonts.length && <option value="">fonts/ · 系统默认</option>}
          {fonts.map((f) => (
            <option key={f.id} value={f.id}>
              {f.label}
            </option>
          ))}
        </select>
      </label>
      <div className="flex gap-4">
        <button className="panel-action" onClick={() => api.openFontsDir().catch(report)}>打开目录</button>
        <button className="panel-action" onClick={() => api.refreshFonts().then(stage.setFonts).catch(report)}>刷新</button>
      </div>
      <details className="border-t border-white/[0.07] pt-3 leading-6 tabular-nums">
        <summary>高级诊断</summary>
        {t && (
          <>
            <p>
              输出 {t.outputRate} Hz · {t.outputFormat} · {t.outputPeriod} 帧
            </p>
            <p>伴奏 {t.bgmFormat || '—'}</p>
            <p>
              麦克风队列 {t.micQueueMs.toFixed(1)} ms · 丢帧 {t.droppedFrames} · XRUN {t.xruns}
            </p>
            <p>
              输入 {t.inputRmsDb.toFixed(1)} · 人声 {t.vocalRmsDb.toFixed(1)} · 输出{' '}
              {t.outputRmsDb.toFixed(1)} dB
            </p>
          </>
        )}
      </details>
    </section>
  )
}
