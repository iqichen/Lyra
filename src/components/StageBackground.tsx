import { type RefObject, useEffect, useLayoutEffect, useRef, useState } from 'react'

const arcMask =
  'radial-gradient(ellipse 76% 86% at 50% 50%, black 42%, rgba(0,0,0,0.65) 70%, transparent 100%)'
const edgeMask =
  'linear-gradient(to right, black 0%, rgba(0,0,0,0.75) 14%, rgba(0,0,0,0.22) 26%, transparent 36%, transparent 64%, rgba(0,0,0,0.22) 74%, rgba(0,0,0,0.75) 86%, black 100%)'

function averageLuminance(image: HTMLImageElement) {
  try {
    const canvas = document.createElement('canvas')
    canvas.width = canvas.height = 16
    const ctx = canvas.getContext('2d')
    if (!ctx) return 0.5
    ctx.drawImage(image, 0, 0, 16, 16)
    const pixels = ctx.getImageData(0, 0, 16, 16).data
    let sum = 0
    for (let i = 0; i < pixels.length; i += 4) {
      sum += pixels[i] * 0.2126 + pixels[i + 1] * 0.7152 + pixels[i + 2] * 0.0722
    }
    return sum / (256 * 255)
  } catch {
    return 0.5
  }
}

function drawPanorama(canvas: HTMLCanvasElement, image: HTMLImageElement) {
  const ctx = canvas.getContext('2d')
  if (!ctx) return
  const { width: W, height: H } = canvas
  const { naturalWidth: width, naturalHeight: height } = image
  const cropFrac = 0.76
  const srcH = height * cropFrac
  const srcY = height * (1 - cropFrac) * 0.24
  const aspect = W / H
  const k = aspect / (width / srcH)
  if (k <= 1.02) {
    const h = Math.min(srcH, width / aspect)
    const w = Math.min(width, h * aspect)
    ctx.drawImage(image, (width - w) / 2, (height - h) * 0.24, w, h, 0, 0, W, H)
    return
  }

  // Reserve at least 5% of the source for the edges even on narrow portrait covers.
  const u0 = Math.min(0.95 / k, Math.max(0.32, Math.min(0.68, 0.76 / k)))
  const s0 = k * u0
  const du = 1 - u0
  const ds = 1 - s0
  const slope = (k * du) / ds
  const p = Math.max(1.2, Math.min(4.2, slope))
  function sourceX(x: number) {
    const u = (x / W) * 2 - 1
    const au = Math.abs(u)
    if (au <= u0) return (1 + u * k) * width / 2
    const t = Math.min(1, (au - u0) / du)
    // The denominator is 1 unless p is clamped. Keep the join derivative equal to k.
    const remaining = (1 - t) / (1 + (slope / p - 1) * t)
    const su = Math.sign(u) * (s0 + ds * (1 - Math.pow(remaining, p)))
    return Math.min(width, Math.max(0, (1 + su) * width / 2))
  }

  for (let x = 0; x < W; x += 2) {
    const end = Math.min(W, x + 2.5)
    const sx = sourceX(x)
    const sw = Math.max(0.01, sourceX(end) - sx)
    ctx.drawImage(image, Math.min(sx, width - sw), srcY, sw, srcH, x, 0, end - x, H)
  }
}

type Cover = { id: number; image: HTMLImageElement; luminance: number }

function Panorama({ cover }: { cover: Cover }) {
  const layer = useRef<HTMLDivElement>(null)
  const main = useRef<HTMLCanvasElement>(null)
  const edges = useRef<HTMLCanvasElement>(null)
  useLayoutEffect(() => {
    const canvas = main.current!
    const blur = edges.current!
    const host = layer.current!
    let frame = 0
    function render() {
      frame = 0
      const { clientWidth: w, clientHeight: h } = host
      if (!w || !h) return
      const scale = Math.min(1440 / w, 540 / h)
      const width = Math.max(1, Math.round(w * scale))
      const height = Math.max(1, Math.round(h * scale))
      if (canvas.width === width && canvas.height === height) return
      canvas.width = blur.width = width
      canvas.height = blur.height = height
      drawPanorama(canvas, cover.image)
      blur.getContext('2d')?.drawImage(canvas, 0, 0)
    }
    render()
    const fade = host.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 320, easing: 'ease-out' })
    const observer = new ResizeObserver(() => {
      if (!frame) frame = requestAnimationFrame(render)
    })
    observer.observe(host)
    return () => {
      observer.disconnect()
      cancelAnimationFrame(frame)
      fade.cancel()
    }
  }, [cover])

  const highlight = Math.min(1, Math.max(0, (cover.luminance - 0.5) / 0.35))
  const brightness = 0.62 - 0.08 * highlight
  const centerDim = 0.18 + 0.12 * highlight
  return (
    <div ref={layer} className="absolute inset-0 bg-[#06070A]">
      <div className="absolute inset-0" style={{ maskImage: arcMask, WebkitMaskImage: arcMask }}>
        <canvas
          ref={main}
          className="absolute inset-0 w-full h-full object-cover scale-[1.04]"
          style={{ filter: `blur(8px) saturate(1.18) brightness(${brightness})` }}
        />
        <canvas
          ref={edges}
          className="absolute inset-0 w-full h-full object-cover scale-[1.04]"
          style={{
            filter: `blur(20px) saturate(1.18) brightness(${brightness - 0.07})`,
            opacity: 0.9,
            maskImage: edgeMask,
            WebkitMaskImage: edgeMask,
          }}
        />
      </div>
      <div
        className="absolute inset-0"
        style={{
          background: `radial-gradient(ellipse 74% 80% at 50% 48%, rgba(6,7,11,${centerDim}) 0%, rgba(6,7,11,0.38) 65%, rgba(6,7,11,0.92) 100%)`,
        }}
      />
    </div>
  )
}

export function StageBackground({ coverUrl, lightRef }: { coverUrl: string | null; lightRef: RefObject<HTMLDivElement> }) {
  const [covers, setCovers] = useState<Cover[]>([])
  const sequence = useRef(0)

  useEffect(() => {
    if (!coverUrl) {
      setCovers([])
      return
    }
    const id = ++sequence.current
    const image = new Image()
    image.src = coverUrl
    let cancelled = false
    image.decode().then(() => {
      if (cancelled) return
      const cover = { id, image, luminance: averageLuminance(image) }
      setCovers(previous => [...previous.slice(-1), cover])
    }, () => {
      // Keep the last decoded cover if the replacement is unavailable.
    })
    return () => { cancelled = true }
  }, [coverUrl])

  useEffect(() => {
    if (covers.length < 2) return
    const timer = window.setTimeout(() => setCovers([covers[1]]), 320)
    return () => window.clearTimeout(timer)
  }, [covers])

  return (
    <div
      aria-hidden
      className="absolute inset-0 overflow-hidden pointer-events-none bg-[#06070A]"
      style={{ backgroundImage: 'radial-gradient(ellipse at center, #30261e30, transparent 72%)' }}
    >
      {covers.map(cover => <Panorama key={cover.id} cover={cover} />)}
      <div
        ref={lightRef}
        className="absolute inset-0 opacity-0 transition-opacity duration-300"
        style={{
          background: 'radial-gradient(ellipse 42% 26%, #ffb45338, transparent)',
        }}
      />
    </div>
  )
}
