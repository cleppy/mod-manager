type Ripple = {
  x: number;
  y: number;
  born: number;
  strength: number;
};

const TIDE_GLYPHS = "  ··∙:÷+×*¤◎";
const DEPTH_GLYPHS = ".,-~:;=!*#$@";
const SPINNER = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

let active = false;
let rafId = 0;
let lastFrame = 0;
let spinBoost = 0;
let pointerX = -9999;
let pointerY = -9999;
let lastPointerRipple = 0;
let listenersBound = false;
const ripples: Ripple[] = [];

export function setAsciiThemeActive(enable: boolean) {
  document.documentElement.dataset.theme = enable ? "ascii" : "default";
  if (enable === active) return;
  active = enable;

  const bgCanvas = document.querySelector<HTMLCanvasElement>("#ascii-bg-canvas");
  const heroCanvas = document.querySelector<HTMLCanvasElement>("#ascii-hero-canvas");
  const telemetry = document.querySelector<HTMLElement>("#ascii-telemetry");

  if (!enable) {
    if (rafId) {
      cancelAnimationFrame(rafId);
      rafId = 0;
    }
    if (bgCanvas) bgCanvas.hidden = true;
    if (heroCanvas) heroCanvas.hidden = true;
    if (telemetry) telemetry.hidden = true;
    return;
  }

  bindInteractions();
  if (bgCanvas) bgCanvas.hidden = false;
  if (heroCanvas) heroCanvas.hidden = false;
  if (telemetry) telemetry.hidden = false;
  resizeCanvases();
  pulseAsciiShockwave(1.1);
  lastFrame = 0;
  rafId = requestAnimationFrame(tick);
}

export function pulseAsciiShockwave(strength = 1) {
  if (!active) return;
  spinBoost = Math.min(spinBoost + 1.8 * strength, 4.2);
  const cx = pointerX > 0 ? pointerX : window.innerWidth * 0.62;
  const cy = pointerY > 0 ? pointerY : window.innerHeight * 0.28;
  ripples.push({
    x: cx,
    y: cy,
    born: performance.now(),
    strength,
  });
  if (ripples.length > 8) ripples.shift();
}

function bindInteractions() {
  if (listenersBound) return;
  listenersBound = true;

  window.addEventListener("resize", () => {
    if (active) resizeCanvases();
  });

  window.addEventListener(
    "mousemove",
    (e) => {
      if (!active) return;
      pointerX = e.clientX;
      pointerY = e.clientY;
      const now = performance.now();
      if (now - lastPointerRipple > 120) {
        lastPointerRipple = now;
        ripples.push({ x: e.clientX, y: e.clientY, born: now, strength: 0.45 });
        if (ripples.length > 8) ripples.shift();
      }
    },
    { passive: true },
  );

  window.addEventListener(
    "pointerdown",
    (e) => {
      if (!active) return;
      pointerX = e.clientX;
      pointerY = e.clientY;
      pulseAsciiShockwave(0.95);
    },
    { passive: true },
  );
}

const IS_LINUX = /linux/i.test(navigator.userAgent || navigator.platform || "");

function canvasDpr(): number {
  return IS_LINUX ? 1 : Math.min(window.devicePixelRatio || 1, 2);
}

function resizeCanvases() {
  const bg = document.querySelector<HTMLCanvasElement>("#ascii-bg-canvas");
  if (bg) {
    const dpr = canvasDpr();
    bg.width = Math.max(1, Math.floor(window.innerWidth * dpr));
    bg.height = Math.max(1, Math.floor(window.innerHeight * dpr));
    const ctx = bg.getContext("2d");
    if (ctx) ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  }

  const hero = document.querySelector<HTMLCanvasElement>("#ascii-hero-canvas");
  const launch = document.querySelector<HTMLElement>(".launch");
  if (hero && launch) {
    const rect = launch.getBoundingClientRect();
    const dpr = canvasDpr();
    hero.width = Math.max(1, Math.floor(rect.width * dpr));
    hero.height = Math.max(1, Math.floor(rect.height * dpr));
    const ctx = hero.getContext("2d");
    if (ctx) ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  }
}

let phase = 0;

function tick(now: number) {
  if (!active) return;
  const reduced = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  const targetInterval = reduced ? 250 : 38;
  if (now - lastFrame < targetInterval) {
    rafId = requestAnimationFrame(tick);
    return;
  }
  const dt = Math.min((now - (lastFrame || now)) / 1000, 0.1);
  lastFrame = now;

  if (!document.hidden) {
    const speed = reduced ? 0.15 : 1 + spinBoost;
    phase += dt * speed;
    spinBoost *= Math.pow(0.18, dt);
    if (spinBoost < 0.01) spinBoost = 0;

    renderBackgroundField(now);
    renderHeroOrrery(now);
    renderTelemetry(now);
  }

  rafId = requestAnimationFrame(tick);
}

function renderBackgroundField(now: number) {
  const canvas = document.querySelector<HTMLCanvasElement>("#ascii-bg-canvas");
  if (!canvas) return;
  const ctx = canvas.getContext("2d");
  if (!ctx) return;

  const w = window.innerWidth;
  const h = window.innerHeight;
  ctx.clearRect(0, 0, w, h);

  const cellW = 18;
  const cellH = 20;
  const cols = Math.ceil(w / cellW);
  const rows = Math.ceil(h / cellH);

  ctx.font = '12px "Cascadia Mono", "Consolas", "Liberation Mono", monospace';
  ctx.textBaseline = "middle";
  ctx.textAlign = "center";

  // Prune expired ripples
  while (ripples.length > 0 && now - ripples[0]!.born > 2200) {
    ripples.shift();
  }

  const t = phase * 0.65;

  for (let r = 0; r < rows; r++) {
    const py = r * cellH + cellH * 0.5;
    for (let c = 0; c < cols; c++) {
      const px = c * cellW + cellW * 0.5;

      // Skip area under fixed left sidebar for cleaner rail contrast
      if (px < 248 && w > 860) continue;

      let wave =
        Math.sin(c * 0.15 + t) * Math.cos(r * 0.16 - t * 0.72) +
        0.55 * Math.sin((c - r) * 0.09 + t * 0.45);

      let rippleEnergy = 0;
      for (let i = 0; i < ripples.length; i++) {
        const rp = ripples[i]!;
        const age = (now - rp.born) / 1000;
        const dx = px - rp.x;
        const dy = py - rp.y;
        const dist = Math.hypot(dx, dy);
        const radius = age * 290;
        const band = Math.abs(dist - radius);
        if (band < 46) {
          const fade = Math.max(0, 1 - age / 2.2) * rp.strength;
          rippleEnergy += (1 - band / 46) * fade;
        }
      }

      const combined = (wave + 1.55) / 3.1 + rippleEnergy * 0.85;
      const idx = Math.min(
        TIDE_GLYPHS.length - 1,
        Math.max(0, Math.floor(combined * TIDE_GLYPHS.length)),
      );
      const ch = TIDE_GLYPHS[idx];
      if (!ch || ch === " ") continue;

      if (rippleEnergy > 0.22) {
        const alpha = Math.min(0.62, 0.16 + rippleEnergy * 0.5);
        ctx.fillStyle =
          rippleEnergy > 0.52
            ? `rgba(94, 234, 212, ${alpha.toFixed(3)})`
            : `rgba(245, 176, 65, ${alpha.toFixed(3)})`;
      } else {
        const alpha = 0.045 + idx * 0.014;
        ctx.fillStyle = `rgba(148, 169, 201, ${alpha.toFixed(3)})`;
      }
      ctx.fillText(ch, px, py);
    }
  }
}

function renderHeroOrrery(now: number) {
  const canvas = document.querySelector<HTMLCanvasElement>("#ascii-hero-canvas");
  const launch = document.querySelector<HTMLElement>(".launch");
  if (!canvas || !launch) return;
  const ctx = canvas.getContext("2d");
  if (!ctx) return;

  const w = launch.clientWidth;
  const h = launch.clientHeight;
  if (w <= 0 || h <= 0) return;

  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  if (canvas.width !== Math.floor(w * dpr) || canvas.height !== Math.floor(h * dpr)) {
    canvas.width = Math.floor(w * dpr);
    canvas.height = Math.floor(h * dpr);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  }

  ctx.clearRect(0, 0, w, h);

  const cellW = 8.5;
  const cellH = 13;
  const cols = Math.max(24, Math.floor((w * 0.58) / cellW));
  const rows = Math.max(12, Math.floor(h / cellH));
  const offsetX = w - cols * cellW - 8;

  const size = cols * rows;
  const zbuf = new Float32Array(size).fill(-999);
  const cbuf = new Array<string>(size).fill(" ");
  const tone = new Uint8Array(size); // 0=amber, 1=cyan, 2=ivory

  const a = phase * 0.85;
  const b = phase * 0.53;

  const plot3D = (x: number, y: number, z: number, lum: number, colorKind: number, overrideChar?: string) => {
    const dist = 4.3 + z;
    if (dist <= 0.4) return;
    const inv = 1 / dist;
    const sx = Math.floor(cols * 0.52 + x * cols * 0.92 * inv);
    const sy = Math.floor(rows * 0.5 + y * rows * 0.95 * inv);
    if (sx < 0 || sx >= cols || sy < 0 || sy >= rows) return;
    const idx = sy * cols + sx;
    if (inv > zbuf[idx]!) {
      zbuf[idx] = inv;
      if (overrideChar) {
        cbuf[idx] = overrideChar;
      } else {
        const gi = Math.min(
          DEPTH_GLYPHS.length - 1,
          Math.max(0, Math.floor(lum * DEPTH_GLYPHS.length)),
        );
        cbuf[idx] = DEPTH_GLYPHS[gi] ?? "*";
      }
      tone[idx] = colorKind;
    }
  };

  // Three gyroscopic astrolabe rings with 3D rotation
  const rings = [
    { radius: 1.55, tiltX: a, tiltY: b * 0.7, tiltZ: 0.3, color: 0 },
    { radius: 1.18, tiltX: -b * 1.15, tiltY: a * 0.8, tiltZ: 1.05, color: 1 },
    { radius: 0.78, tiltX: a * 1.4 + 0.8, tiltY: -a * 0.6, tiltZ: -0.6, color: 0 },
  ];

  for (const ring of rings) {
    const cx = Math.cos(ring.tiltX);
    const sx = Math.sin(ring.tiltX);
    const cy = Math.cos(ring.tiltY);
    const sy = Math.sin(ring.tiltY);
    const cz = Math.cos(ring.tiltZ);
    const sz = Math.sin(ring.tiltZ);

    for (let u = 0; u < Math.PI * 2; u += 0.045) {
      for (let v = -0.07; v <= 0.07; v += 0.07) {
        const px = (ring.radius + v) * Math.cos(u);
        const py = (ring.radius + v) * Math.sin(u);
        const pz = v * 0.8;

        // Rotate Z -> X -> Y
        const x1 = px * cz - py * sz;
        const y1 = px * sz + py * cz;
        const z1 = pz;

        const y2 = y1 * cx - z1 * sx;
        const z2 = y1 * sx + z1 * cx;

        const x3 = x1 * cy + z2 * sy;
        const z3 = -x1 * sy + z2 * cy;

        const lum = Math.max(0.12, Math.min(0.99, (0.65 - z3 * 0.32)));
        plot3D(x3, y2, z3, lum, ring.color);
      }
    }
  }

  // Orbiting satellite glyphs
  for (let m = 0; m < 3; m++) {
    const ang = a * (1.2 + m * 0.35) + m * 2.1;
    const rad = 1.72 - m * 0.34;
    const mx = Math.cos(ang) * rad;
    const my = Math.sin(ang * 0.8) * (0.45 + m * 0.22);
    const mz = Math.sin(ang) * rad * 0.75;
    plot3D(mx, my, mz, 0.98, 2, m === 0 ? "✦" : m === 1 ? "◈" : "◎");
  }

  // Pulsing central star core
  const pulse = Math.sin(now * 0.005) > 0 ? "☼" : "❖";
  plot3D(0, 0, 0, 1, 2, pulse);

  ctx.font = '11.5px "Cascadia Mono", "Consolas", "Liberation Mono", monospace';
  ctx.textBaseline = "top";
  ctx.textAlign = "left";

  for (let r = 0; r < rows; r++) {
    for (let c = 0; c < cols; c++) {
      const idx = r * cols + c;
      const ch = cbuf[idx];
      if (!ch || ch === " ") continue;
      const z = zbuf[idx]!;
      const alpha = Math.min(0.92, Math.max(0.18, (z - 0.16) * 2.6));
      if (tone[idx] === 1) {
        ctx.fillStyle = `rgba(94, 234, 212, ${alpha.toFixed(2)})`;
      } else if (tone[idx] === 2) {
        ctx.fillStyle = `rgba(255, 247, 224, ${Math.min(1, alpha + 0.2).toFixed(2)})`;
      } else {
        ctx.fillStyle = `rgba(245, 176, 65, ${alpha.toFixed(2)})`;
      }
      ctx.fillText(ch, offsetX + c * cellW, r * cellH);
    }
  }
}

function renderTelemetry(now: number) {
  const el = document.querySelector<HTMLElement>("#ascii-telemetry");
  if (!el) return;
  const spin = SPINNER[Math.floor(now / 90) % SPINNER.length] ?? "⠋";
  const deg = ((phase * 32) % 360).toFixed(1).padStart(5, "0");
  el.textContent = `⟦ ${spin} ASTRO.ORRERY // AZIMUTH ${deg}° // LINK:ONLINE ⟧`;
}
