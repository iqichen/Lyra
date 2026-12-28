import { useEffect, useState } from 'react'
import { coverAssetUrl } from './api'

/**
 * Reliable album-cover preloader for `lyracover://`:
 * - Decodes offscreen before swapping to eliminate flash/broken-image icons.
 * - Automatically retries up to 2 times on transient protocol/decode failure.
 * - Cancels stale loads immediately on fast track skipping.
 */
export function useCoverAsset(coverId: string | null | undefined, enabled = true): string | null {
  const [loadedSrc, setLoadedSrc] = useState<string | null>(null)

  useEffect(() => {
    if (!coverId) {
      setLoadedSrc(null)
      return
    }
    if (!enabled) {
      return
    }

    let cancelled = false
    let retryTimer: number | null = null
    const baseUrl = coverAssetUrl(coverId)
    if (!baseUrl) {
      setLoadedSrc(null)
      return
    }

    const attemptLoad = (attempt: number) => {
      if (cancelled) return
      const img = new Image()
      const url = attempt === 0 ? baseUrl : `${baseUrl}?r=${attempt}`
      img.decoding = 'async'
      img.onload = () => {
        if (cancelled) return
        const commit = () => {
          if (!cancelled) setLoadedSrc(url)
        }
        if (typeof img.decode === 'function') {
          img.decode().then(commit).catch(commit)
        } else {
          commit()
        }
      }
      img.onerror = () => {
        if (cancelled) return
        if (attempt < 2) {
          retryTimer = window.setTimeout(() => attemptLoad(attempt + 1), attempt === 0 ? 280 : 850)
        } else {
          setLoadedSrc(null)
        }
      }
      img.src = url
    }

    attemptLoad(0)

    return () => {
      cancelled = true
      if (retryTimer !== null) window.clearTimeout(retryTimer)
    }
  }, [coverId, enabled])

  return loadedSrc
}
