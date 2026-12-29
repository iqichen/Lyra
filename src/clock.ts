import type { PlaybackState } from './types'

type ClockListener = (posMs: number) => void

/**
 * Smooth, jitter-resistant playback clock decoupled from React top-level state.
 * - Track change, pause, or disconnect ALWAYS preempt any active seek hold.
 * - Preserves last authoritative anchor so rejected seeks revert immediately.
 * - Completely halts RAF and suppresses subscriber callbacks while window is hidden.
 */
export class PlaybackClock {
  private anchorPosMs = 0
  private anchorPerf = 0
  private playing = false
  private rate = 1
  private trackKey = ''
  private trackGen = 0
  private durationMs = 0
  private driftOffsetMs = 0
  private seekHoldUntilPerf = 0
  private active = true
  private rafId = 0
  private listeners = new Set<ClockListener>()

  // Last authoritative SMTC anchor for instant rollback on rejected seeks
  private authPosMs = 0
  private authPerf = 0
  private authPlaying = false

  setActive(active: boolean) {
    if (this.active === active) return
    this.active = active
    this.syncLoop()
    if (active) {
      this.notifyAll()
    }
  }

  ingest(pb: PlaybackState) {
    const nowPerf = performance.now()
    const trackChanged = pb.trackGeneration !== this.trackGen || pb.trackKey !== this.trackKey
    const playChanged = pb.isPlaying !== this.playing
    const rate = pb.playbackRate > 0 ? pb.playbackRate : 1
    const rateChanged = rate !== this.rate
    this.rate = rate

    const ageMs =
      pb.isPlaying && pb.timestampMs > 0
        ? Math.min(250, Math.max(0, Date.now() - pb.timestampMs))
        : 0
    const rawIncoming = pb.positionMs + ageMs * rate
    const incomingPos =
      pb.durationMs > 1000
        ? Math.min(pb.durationMs, Math.max(0, rawIncoming))
        : Math.max(0, rawIncoming)

    this.durationMs = pb.durationMs
    this.authPosMs = incomingPos
    this.authPerf = nowPerf
    this.authPlaying = pb.isPlaying

    // Track change, pause, or disconnect ALWAYS preempt seek-hold protection!
    if (trackChanged || !pb.connected || !pb.isPlaying) {
      this.seekHoldUntilPerf = 0
      this.trackKey = pb.trackKey
      this.trackGen = pb.trackGeneration
      this.playing = pb.connected && pb.isPlaying
      this.anchorPosMs = incomingPos
      this.anchorPerf = nowPerf
      this.driftOffsetMs = 0
      this.syncLoop()
      if (this.active) this.notifyAll()
      return
    }

    // While playing the same track, briefly ignore stale pre-seek SMTC snapshots
    if (nowPerf < this.seekHoldUntilPerf) {
      if (Math.abs(incomingPos - this.now()) > 1800) {
        return
      }
      this.seekHoldUntilPerf = 0
    }

    if (playChanged || rateChanged) {
      this.playing = true
      this.anchorPosMs = incomingPos
      this.anchorPerf = nowPerf
      this.driftOffsetMs = 0
    } else {
      const predicted = this.now()
      const err = incomingPos - predicted
      if (Math.abs(err) < 30) {
        // Tiny SMTC jitter — keep local monotonic clock rock-steady
      } else if (Math.abs(err) <= 220) {
        // Gentle catch-up without jarring backward jumps
        this.anchorPosMs = predicted
        this.anchorPerf = nowPerf
        this.driftOffsetMs = err
      } else {
        // External seek or single-track loop restart in QQ Music
        this.anchorPosMs = incomingPos
        this.anchorPerf = nowPerf
        this.driftOffsetMs = 0
      }
    }

    this.syncLoop()
    if (this.active) this.notifyAll()
  }

  manualSeek(targetMs: number) {
    const nowPerf = performance.now()
    this.anchorPosMs =
      this.durationMs > 1000
        ? Math.min(this.durationMs, Math.max(0, targetMs))
        : Math.max(0, targetMs)
    this.anchorPerf = nowPerf
    this.driftOffsetMs = 0
    this.seekHoldUntilPerf = nowPerf + 1800
    if (this.active) this.notifyAll()
  }

  /** Immediately reverts an optimistic manual seek back to the last authoritative SMTC anchor. */
  revertSeek() {
    this.seekHoldUntilPerf = 0
    const nowPerf = performance.now()
    const elapsed = this.authPlaying ? Math.max(0, nowPerf - this.authPerf) * this.rate : 0
    let restored = this.authPosMs + elapsed
    if (this.durationMs > 1000 && restored > this.durationMs) {
      restored = this.durationMs
    }
    this.playing = this.authPlaying
    this.anchorPosMs = Math.max(0, restored)
    this.anchorPerf = nowPerf
    this.driftOffsetMs = 0
    this.syncLoop()
    if (this.active) this.notifyAll()
  }

  now(): number {
    if (!this.playing) return this.anchorPosMs
    const elapsed = Math.max(0, performance.now() - this.anchorPerf)
    let pos = this.anchorPosMs + elapsed * this.rate
    if (this.driftOffsetMs !== 0) {
      const frac = Math.min(1, elapsed / 260)
      pos += this.driftOffsetMs * frac
    }
    if (this.durationMs > 1000 && pos > this.durationMs) {
      pos = this.durationMs
    }
    return pos
  }

  subscribe(fn: ClockListener): () => void {
    this.listeners.add(fn)
    fn(this.now())
    this.syncLoop()
    return () => {
      this.listeners.delete(fn)
      this.syncLoop()
    }
  }

  destroy() {
    this.listeners.clear()
    this.stopLoop()
  }

  private notifyAll() {
    const pos = this.now()
    this.listeners.forEach((fn) => fn(pos))
  }

  private syncLoop() {
    const shouldRun = this.active && this.playing && this.listeners.size > 0
    if (shouldRun && this.rafId === 0) {
      const tick = () => {
        if (!this.active || !this.playing || this.listeners.size === 0) {
          this.rafId = 0
          return
        }
        this.notifyAll()
        this.rafId = requestAnimationFrame(tick)
      }
      this.rafId = requestAnimationFrame(tick)
    } else if (!shouldRun && this.rafId !== 0) {
      this.stopLoop()
    }
  }

  private stopLoop() {
    if (this.rafId !== 0) {
      cancelAnimationFrame(this.rafId)
      this.rafId = 0
    }
  }
}
