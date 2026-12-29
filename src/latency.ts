/** Pace the readout only. Keep audio processing and all level meters live. */
export class LatencyDisplay {
  private route = ''
  private lastUpdate = 0
  private value: number | null = null
  private samples: number[] = []

  read(ms: number | null, route: string, now: number): number | null {
    if (route !== this.route || !route) {
      this.route = route
      this.samples.length = 0
      this.value = null
    }
    if (!route) return null
    if (ms !== null && Number.isFinite(ms)) this.samples.push(ms)
    if (this.value !== null && now - this.lastUpdate < 1000) return this.value
    this.lastUpdate = now
    this.samples.sort((a, b) => a - b)
    this.value = this.samples[Math.floor(this.samples.length / 2)] ?? null
    this.samples.length = 0
    return this.value
  }
}
