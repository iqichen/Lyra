import { useCallback, useEffect, useRef, useState } from 'react'
import { Search } from 'lucide-react'
import { isTauri } from '@tauri-apps/api/core'
import { api, formatTime } from '../api'
import { matchesSong } from '../catalog'
import type { CatalogSong, PlaybackState, SongPage } from '../types'

type Props = {
  focusNonce: number
  open: boolean
  onOpen: () => void
  close: () => void
  playback: PlaybackState | null
  notify: (message: string) => void
}

export function SongPicker({ playback, notify, focusNonce, open, onOpen, close }: Props) {
  const [input, setInput] = useState('')
  const [term, setTerm] = useState('')
  const [page, setPage] = useState(1)
  const [result, setResult] = useState<SongPage | null>(null)
  const [error, setError] = useState('')
  const [loading, setLoading] = useState(false)
  const [topSongs, setTopSongs] = useState<CatalogSong[] | null>(null)
  const [topLoading, setTopLoading] = useState(false)
  const [topError, setTopError] = useState('')
  const [pending, setPending] = useState<CatalogSong | null>(null)
  const [sent, setSent] = useState(false)
  const field = useRef<HTMLInputElement>(null)
  const serial = useRef(0)

  const loadTopSongs = useCallback(async (force = false) => {
    if (!isTauri()) return
    if (!force && (topSongs !== null || topLoading)) return
    setTopLoading(true)
    setTopError('')
    try {
      const list = await api.getTopSongs()
      setTopSongs(list.slice(0, 5))
    } catch (e) {
      setTopError(String(e))
    } finally {
      setTopLoading(false)
    }
  }, [topSongs, topLoading])

  useEffect(() => {
    if (focusNonce) field.current?.focus()
  }, [focusNonce])

  useEffect(() => {
    if (open && !term) {
      void loadTopSongs()
    }
  }, [open, term, loadTopSongs])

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
    if (pending) return
    if (!open) onOpen()
    if (!q) {
      serial.current++
      setTerm('')
      setLoading(false)
      setResult(null)
      setError('')
      void loadTopSongs()
      return
    }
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

  const showingTop = !term
  const nav = 'inline-flex items-center gap-1 panel-action disabled:opacity-30'

  const renderSongRow = (song: CatalogSong, rank?: number) => (
    <button
      key={song.id}
      disabled={!!pending}
      onClick={() => pick(song)}
      title={[song.title, song.artist, song.album].filter(Boolean).join(' · ')}
      className="flex items-center gap-2.5 w-full rounded-xl text-left py-2 px-2.5 hover:bg-white/[0.07] focus-visible:bg-white/10"
    >
      {rank != null && (
        <span
          className={
            'w-4 shrink-0 text-center font-mono text-[11px] tabular-nums ' +
            (rank <= 3 ? 'text-amber-300/85 font-semibold' : 'text-white/35')
          }
        >
          {rank}
        </span>
      )}
      <span className="min-w-0 flex-1">
        <span className="block truncate text-[13px] font-medium text-white/90">{song.title}</span>
        <span className="block truncate text-[11px] text-white/55 mt-0.5">
          {[song.artist, song.album].filter(Boolean).join(' · ')}
        </span>
      </span>
      <span className="text-[11px] text-white/45 tabular-nums shrink-0">
        {pending?.id === song.id ? '确认中' : song.durationMs ? formatTime(song.durationMs) : '—'}
      </span>
    </button>
  )

  return (
    <div data-panel className="relative h-9 w-[176px] min-[860px]:w-[240px] min-[1280px]:w-[280px] min-w-0">
      <div
        className={
          'absolute top-0 left-0 w-full transition-[background-color,border-color] duration-150 ' +
          (open
            ? 'panel max-[759px]:min-w-[240px] max-h-[calc(100vh-156px)] rounded-2xl flex flex-col overflow-hidden whitespace-normal text-left'
            : 'h-9 rounded-[18px] focus-within:border-amber-300/35 focus-within:bg-white/[0.08] bg-white/[0.05] hover:bg-white/[0.08] border border-white/[0.08] flex items-center')
        }
      >
        <form
          className={
            'flex items-center gap-2 shrink-0 h-9 px-3 w-full ' +
            (open ? 'border-b border-white/[0.07]' : '')
          }
          onSubmit={(e) => {
            e.preventDefault()
            search(input, 1)
          }}
        >
          <Search size={14} className={'shrink-0 ' + (open ? 'text-amber-300/80' : 'text-white/45')} />
          <input
            aria-expanded={open}
            ref={field}
            data-trigger="picker"
            aria-label="搜索歌曲或歌手"
            value={input}
            maxLength={80}
            onFocus={() => {
              if (!open) onOpen()
            }}
            onClick={() => {
              if (!open) onOpen()
            }}
            onChange={(e) => {
              const next = e.target.value
              setInput(next)
              if (!next.trim() && term) {
                serial.current++
                setTerm('')
                setLoading(false)
                setResult(null)
                setError('')
              }
            }}
            placeholder="搜索点歌…"
            className="min-w-0 flex-1 bg-transparent outline-none text-xs min-[1280px]:text-[13px] text-white/90 placeholder:text-white/40"
          />
        </form>
        {open && (
          <>
            <div key={term + page} className="min-h-0 flex-1 overflow-y-auto lyra-scroll p-1.5">
              {showingTop ? (
                topLoading && !topSongs ? (
                  <div role="status" className="py-7 text-xs text-white/60 flex justify-center">
                    加载热歌榜…
                  </div>
                ) : topError && !topSongs ? (
                  <div className="flex flex-col items-center gap-2.5 px-4 py-6 text-center text-xs leading-relaxed text-white/65">
                    <p className="max-w-full [overflow-wrap:anywhere]">{topError}</p>
                    <button className={nav} onClick={() => void loadTopSongs(true)}>
                      重试
                    </button>
                  </div>
                ) : topSongs?.length ? (
                  <div>
                    <div className="px-2.5 pt-1 pb-1.5 text-[11px] tracking-wider text-white/40">
                      热歌榜 · Top 5
                    </div>
                    {topSongs.map((song, idx) => renderSongRow(song, idx + 1))}
                  </div>
                ) : (
                  <p className="px-3 py-6 text-center text-xs leading-relaxed text-white/55">
                    输入歌名或歌手，按回车搜索点播
                  </p>
                )
              ) : loading ? (
                <div role="status" className="py-8 text-xs text-white/65 flex justify-center gap-2">
                  正在搜索…
                </div>
              ) : error ? (
                <div className="flex flex-col items-center gap-3 px-4 py-6 text-center text-xs leading-relaxed text-white/70">
                  <p className="max-w-full [overflow-wrap:anywhere]">{error}</p>
                  <button className={nav} onClick={() => search(term, page)}>
                    重试
                  </button>
                </div>
              ) : !result?.songs.length ? (
                <p className="px-3 py-6 text-center text-xs leading-relaxed text-white/55">
                  没有找到可点播的歌曲，试试其他关键词
                </p>
              ) : (
                result.songs.map((song) => renderSongRow(song))
              )}
            </div>
            <div className="flex flex-wrap items-center shrink-0 justify-between gap-2 border-t border-white/[0.06] px-3.5 py-2 text-[11px] text-white/45">
              <span role="status">
                {pending
                  ? '等待 QQ 音乐确认播放…'
                  : showingTop
                    ? '点击热歌点播 · 回车搜索更多'
                    : '点击歌曲由 QQ 音乐播放'}
              </span>
              {!showingTop && result && (
                <div className="flex items-center gap-1 shrink-0">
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
          </>
        )}
      </div>
    </div>
  )
}
