import { useEffect, useRef } from "react"

type Stop = [number, string]
type Curve = [number, number, number, number, number, number]

function fill(gradient: CanvasGradient, stops: Stop[]) {
  for (const [offset, color] of stops) gradient.addColorStop(offset, color)
  return gradient
}

// Render the glass texture once. Audio only changes the compositor transform.
function paintOrb(ctx: CanvasRenderingContext2D) {
  const size = ctx.canvas.width
  ctx.setTransform(size, 0, 0, size, 0, 0)
  ctx.save()
  ctx.beginPath()
  ctx.arc(0.5, 0.5, 0.498, 0, Math.PI * 2)
  ctx.clip()
  ctx.fillStyle = fill(ctx.createLinearGradient(0.8, 0, 0.23, 1), [
    [0, "#f5ebff"], [0.2, "#bfdcff"], [0.45, "#7aaeff"], [0.8, "#4e53d8"], [1, "#b195fd"],
  ])
  ctx.fillRect(0, 0, 1, 1)

  function glow(x: number, y: number, radius: number, color: string) {
    ctx.fillStyle = fill(ctx.createRadialGradient(x, y, 0, x, y, radius), [[0, color], [1, color.slice(0, 7) + "00"]])
    ctx.fillRect(0, 0, 1, 1)
  }
  glow(0.25, 0.23, 0.46, "#edffff")
  glow(0.77, 0.31, 0.38, "#ffceec")
  glow(0.12, 0.53, 0.28, "#66f1fc")

  function ribbon(start: number, top: Curve[], bottom: Curve[], colors: Stop[]) {
    ctx.fillStyle = fill(ctx.createLinearGradient(0.12, 0.24, 0.85, 0.9), colors)
    for (let i = 0; i < 58; i++) {
      const t = i / 58
      ctx.beginPath()
      ctx.moveTo(-0.2, start)
      top.forEach((curve, index) => {
        const points = curve.map((v, k) => v + (bottom[index][k] - v) * t) as Curve
        ctx.bezierCurveTo(...points)
      })
      if (i === 0) {
        ctx.lineTo(1.2, 1.2)
        ctx.lineTo(-0.2, 1.2)
        ctx.fill()
      }
      ctx.lineWidth = i === 0 ? 0.0035 : 0.0011
      ctx.strokeStyle = "#fff"
      ctx.globalAlpha = (1 - t) * (i === 0 ? 0.8 : 0.46)
      ctx.stroke()
      ctx.globalAlpha = 1
    }
  }

  ribbon(0.5,
    [[0.12, 0.68, 0.25, -0.16, 0.73, 0.31], [0.92, 0.51, 1.1, 0.68, 1.2, 0.5]],
    [[0.35, 0.14, 0.51, 0.96, 0.77, 0.68], [0.99, 0.4, 1.09, 0.5, 1.2, 0.65]],
    [[0, "#fbffff"], [0.26, "#7fbcfa"], [0.52, "#9d8bfb"], [0.8, "#ecb9eb"], [1, "#fff2e2"]])
  glow(0.71, 0.4, 0.28, "#fff6ef")
  ribbon(0.4,
    [[0.2, 0.12, 0.35, 0.83, 0.7, 0.44], [0.94, 0.17, 1.02, 0.2, 1.2, 0.48]],
    [[0.05, 1.14, 0.35, 0.2, 0.64, 0.68], [0.98, 0.96, 1.1, 0.04, 1.2, 0.7]],
    [[0, "#74e5ff"], [0.26, "#327afa"], [0.45, "#4554ea"], [0.56, "#836cfb"], [0.82, "#e3acfc"], [1, "#fff2de"]])
  glow(0.27, 0.65, 0.4, "#2147e5")
  glow(0.9, 0.46, 0.32, "#fff1e1")
  ribbon(0.76,
    [[0.19, 1.1, 0.34, 0.34, 0.68, 0.59], [0.87, 0.75, 0.99, 0.72, 1.2, 0.48]],
    [[0.55, 0.46, 0.46, 1.27, 0.75, 0.87], [0.91, 0.67, 1.08, 0.74, 1.2, 0.75]],
    [[0, "#9dfafa"], [0.4, "#47bbfe"], [0.58, "#5871fc"], [0.8, "#9984fc"], [1, "#ffddfc"]])
  glow(0.39, 0.94, 0.4, "#343be0")
  glow(0.61, 0.78, 0.23, "#4340deaa")
  glow(0.82, 0.7, 0.24, "#f3bafa")
  glow(0.17, 0.77, 0.28, "#54eafd")
  ctx.fillStyle = fill(ctx.createRadialGradient(0.5, 0.5, 0.32, 0.5, 0.5, 0.5), [
    [0, "#ffffff00"], [0.56, "#fff7ff30"], [0.85, "#c4ddff88"], [0.94, "#f7fcffce"], [1, "#90bfff80"],
  ])
  ctx.fillRect(0, 0, 1, 1)
  ctx.restore()
  const pixels = ctx.getImageData(0, 0, size, size)
  for (let i = 0; i < pixels.data.length; i += 4) {
    const grain = (Math.random() - 0.5) * 19
    for (let c = 0; c < 3; c++) pixels.data[i + c] += grain
  }
  ctx.putImageData(pixels, 0, 0)
}

export function VoiceOrb({ level }: { level: number }) {
  const ref = useRef<HTMLCanvasElement>(null)
  useEffect(() => {
    if (!window.CanvasRenderingContext2D) return
    const ctx = ref.current?.getContext("2d")
    if (ctx) paintOrb(ctx)
  }, [])
  return (
    <div className="orb-stage" aria-hidden="true">
      <div className="orb-pulse" style={{ scale: 1 + Math.sqrt(level) * 0.13 }}>
        <canvas ref={ref} width="600" height="600" />
      </div>
    </div>
  )
}
