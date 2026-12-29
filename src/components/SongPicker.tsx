import { useEffect, useRef, useState } from 'react'
import { isTauri } from '@tauri-apps/api/core'
import { api, formatTime } from '../api'
import { matchesSong } from '../catalog'
import type { CatalogSong, PlaybackState, SongPage } from '../types'

type Props = {
  open: boolean
  close: () => void
  playback: PlaybackState | null
  notify: (message: string) => void
}

export function SongPicker({ playback, notify, open, close }: Props) {
  const [input, setInput] = useState('')
  const [term, setTerm] = useState('')
  const [page, setPage] = useState(1)
  const [result, setResult] = useState<SongPage | null>(null)
  const [error, setError] = useState('')
  const [loading, setLoading] = useState(false)
  const [pending, setPending] = useState<CatalogSong | null>(null)
  const [sent, setSent] = useState(false)
  const field = useRef<HTMLInputElement>(null)
  const serial = useRef(0)
  useEffect(() => {
    if (open) field.current?.focus()
  }, [open])

  useEffect(() => {
    if (!sent || !pending || !matchesSong(pending, playback)) return
    notify('正在播放 · ' + pending.title + ' · ' + pending.artist)
    setPending(null)
    setSent(false)
    close()
  }, [pending, sent, playback, notify, close])

  useEffect(() => {
    if (!sent) return
    const timer = window.setTimeout(() => {
      setSent(false)
      setPending(null)
      notify('未确认切歌，请检查 QQ 音乐的播放状态与歌曲权限')
    }, 9000)
    return () => window.clearTimeout(timer)
  }, [sent, notify])

  const search = async (keyword: string, index: number) => {
    const q = keyword.trim()
    if (!q || pending) return
    if (!isTauri()) {
      setError('请在 Lyra 桌面端搜索点歌')
      setTerm(q)
      return
    }
    const request = ++serial.current
    setLoading(true)
    setError('')
    setResult(null)
    setTerm(q)
    setPage(index)
    try {
      const data = await api.searchSongs(q, index)
      if (request === serial.current) setResult(data)
    } catch (e) {
      if (request === serial.current) setError(String(e))
    } finally {
      if (request === serial.current) setLoading(false)
    }
  }

  const pick = async (song: CatalogSong) => {
    if (pending) return
    setPending(song)
    try {
      await api.requestSong(song.id)
      setSent(true)
    } catch (e) {
      notify(String(e))
      setPending(null)
    }
  }

  const nav = 'inline-flex items-center gap-1 panel-action disabled:opacity-30'
  if (!open) return null
  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="QQ 音乐点歌"
      className="panel fixed top-1/2 left-1/2 -translate-x-1/2 -translate-y-1/2 w-[min(540px,94vw)] max-w-[calc(100vw-24px)] max-h-[calc(100vh-168px)] flex flex-col overflow-y-auto"
    >
      <div className="shrink-0 px-4 pt-3.5 pb-3 border-b border-white/[0.07]">
        <form
          className="flex items-center gap-2"
          onSubmit={(e) => {
            e.preventDefault()
            search(input, 1)
          }}
        >
          <input
            ref={field}
            aria-label="搜索歌曲或歌手"
            value={input}
            maxLength={80}
            onChange={(e) => setInput(e.target.value)}
            placeholder="歌名、歌手，或两者一起搜"
            className="min-w-0 flex-1 rounded-xl px-3 py-2 bg-white/[0.05] border border-white/[0.08] outline-none focus:border-amber-300/40 text-sm placeholder:text-white/40"
          />
          <button
            type="submit"
            disabled={!input.trim() || !!pending || (loading && term === input.trim())}
            className="panel-action text-white/70 hover:text-white text-sm font-semibold disabled:opacity-50"
          >
            搜索
          </button>
        </form>
      </div>
      <div key={term + page} className="min-h-0 overflow-y-auto lyra-scroll p-2">
        {loading ? (
          <div role="status" className="py-8 text-xs text-white/65 flex justify-center gap-2">
            正在搜索…
          </div>
        ) : error ? (
          <div className="p-6 text-center text-xs text-white/70">
            {error}
            <button className={nav} onClick={() => search(term, page)}>
              重试
            </button>
          </div>
        ) : !result?.songs.length ? (
          <p className="p-5 text-center text-xs text-white/55">
            {result
              ? '没有找到可点播的歌曲，试试其他关键词'
              : '搜索时将关键词发送至 QQ 音乐，点击歌曲立即点播。'}
          </p>
        ) : (
          result.songs.map((song) => (
            <button
              key={song.id}
              disabled={!!pending}
              onClick={() => pick(song)}
              title={song.title + ' · ' + song.artist + ' · ' + song.album}
              className="flex items-center gap-3 w-full rounded-xl text-left py-2.5 px-3 hover:bg-white/[0.07] focus-visible:bg-white/10"
            >
              <span className="min-w-0 flex-1">
                <span className="block truncate text-[13px] font-medium">{song.title}</span>
                <span className="block truncate text-[11px] text-white/55 mt-1">
                  {[song.artist, song.album].filter(Boolean).join(' · ')}
                </span>
              </span>
              <span className="text-xs text-white/50 tabular-nums">
                {song.durationMs ? formatTime(song.durationMs) : '—'}
              </span>
              {pending?.id === song.id && '确认中'}
            </button>
          ))
        )}
      </div>
      <div className="flex items-center shrink-0 justify-between gap-2 border-t border-white/[0.07] px-4 py-2.5 text-[11px] text-white/60">
        <span role="status">
          {pending ? '等待 QQ 音乐确认播放…' : '由 QQ 音乐播放，点播可能改变当前队列'}
        </span>
        {result && (
          <div className="flex items-center gap-1">
            <button className={nav} disabled={page === 1 || !!pending} onClick={() => search(term, page - 1)}>
              上页
            </button>
            <span>{page}</span>
            <button
              className={nav}
              disabled={!result.more || !!pending}
              onClick={() => search(term, page + 1)}
            >
              下页
            </button>
          </div>
        )}
      </div>
    </div>
  )
}
