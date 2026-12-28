import { useEffect, useRef, useState } from 'react'
import { fontAssetUrl } from './api'
import type { FontOption } from './types'

const FALLBACK_STACK = "'Microsoft YaHei UI', 'Segoe UI', sans-serif"

// Per-WebView on-demand FontFace cache (max 2 active fonts to keep memory lean even with 20MB CJK fonts)
const loadedFaces = new Map<string, FontFace>()
const inflightLoads = new Map<string, Promise<FontFace>>()
const lruKeys: string[] = []

function touchLru(key: string) {
  const idx = lruKeys.indexOf(key)
  if (idx >= 0) lruKeys.splice(idx, 1)
  lruKeys.push(key)
  while (lruKeys.length > 2) {
    const evictedKey = lruKeys.shift()
    if (!evictedKey) break
    const face = loadedFaces.get(evictedKey)
    if (face) {
      document.fonts.delete(face)
      loadedFaces.delete(evictedKey)
    }
  }
}

async function ensureLocalFontLoaded(font: FontOption): Promise<void> {
  const cacheKey = `${font.id}__${font.revision}`
  if (loadedFaces.has(cacheKey)) {
    touchLru(cacheKey)
    return
  }

  let promise = inflightLoads.get(cacheKey)
  if (!promise) {
    const url = fontAssetUrl(font)
    const face = new FontFace(font.family, `url("${url}")`)
    promise = face
      .load()
      .then((loaded) => {
        document.fonts.add(loaded)
        loadedFaces.set(cacheKey, loaded)
        touchLru(cacheKey)
        return loaded
      })
      .finally(() => {
        inflightLoads.delete(cacheKey)
      })
    inflightLoads.set(cacheKey, promise)
  }

  await promise
}

export function resolveFontOption(fonts: FontOption[], selectedId?: string): FontOption | null {
  if (fonts.length === 0) return null
  if (selectedId) {
    const found = fonts.find((f) => f.id === selectedId)
    if (found) return found
  }
  return fonts[0]
}

/**
 * On-demand local font loader backed by `<Lyra>/fonts/` + Tauri `lyrafont://` protocol.
 * - Retains the previous rendered font until the new FontFace finishes loading (zero flash).
 * - Defers loading while the window is hidden (`active === false`).
 * - Discards stale responses during rapid font cycling.
 */
export function useLyricFont(
  fonts: FontOption[],
  selectedId: string | undefined,
  active: boolean,
): { activeFont: FontOption | null; fontFamily: string } {
  const target = resolveFontOption(fonts, selectedId)
  const [renderedFamily, setRenderedFamily] = useState<string>(FALLBACK_STACK)
  const seqRef = useRef(0)

  useEffect(() => {
    if (!target) {
      setRenderedFamily(FALLBACK_STACK)
      return
    }
    if (!active) return

    const reqId = ++seqRef.current
    ensureLocalFontLoaded(target)
      .then(() => {
        if (seqRef.current === reqId) {
          setRenderedFamily(`'${target.family}', ${FALLBACK_STACK}`)
        }
      })
      .catch(() => {
        // Keep previous working font if a broken file is placed in fonts/
      })
  }, [target?.id, target?.revision, active])

  return { activeFont: target, fontFamily: renderedFamily }
}
