"use client";

import { ThemeProvider as NextThemesProvider } from "next-themes";
import { MoonIcon, SunIcon } from "lucide-react";
import { useTheme } from "next-themes";

import { Button } from "@/components/ui/button";

export function ThemeProvider(props: React.ComponentProps<typeof NextThemesProvider>) {
  return <NextThemesProvider {...props} />;
}

type Point = { x: number; y: number };

const BLOOM_MS = 1100;
const PETALS = 60;

const rand = (a: number, b: number) => a + Math.random() * (b - a);

/** Petal colours: sakura pink into light, glowing wisteria into dark. */
function petalColours(toDark: boolean): string[] {
  return toDark
    ? ["#c4b5fd", "#a78bfa", "#d8b4fe", "#e9d5ff", "#8b5cf6"]
    : ["#f9a8d4", "#f472b6", "#fb7185", "#f9a8d4", "#ec4899"];
}

/**
 * A burst of petals from `from` that drifts down and away, swaying as it falls.
 * The layer carries its own view-transition name so it floats above both theme
 * snapshots while the bloom plays, then cleans itself up.
 */
function scatterPetals(from: Point, toDark: boolean): HTMLDivElement {
  const layer = document.createElement("div");
  layer.setAttribute("aria-hidden", "true");
  Object.assign(layer.style, {
    position: "fixed",
    inset: "0",
    pointerEvents: "none",
    zIndex: "2147483647",
    overflow: "hidden",
    viewTransitionName: "petals",
  });
  const colours = petalColours(toDark);
  const w = window.innerWidth;
  const h = window.innerHeight;
  const reach = Math.hypot(w, h);
  let longest = 0;

  for (let i = 0; i < PETALS; i++) {
    const size = rand(13, 23);
    const petal = document.createElement("div");
    const c = colours[i % colours.length];
    Object.assign(petal.style, {
      position: "absolute",
      left: `${from.x - size / 2}px`,
      top: `${from.y - size / 2}px`,
      width: `${size}px`,
      height: `${size * 0.72}px`,
      borderRadius: "100% 0 100% 0",
      background: `linear-gradient(135deg, #ffffff 0%, ${c} 45%, ${c} 100%)`,
      boxShadow: toDark ? `0 0 8px ${c}` : "0 1px 3px rgba(190, 24, 93, .3)",
      opacity: "0",
      willChange: "transform, opacity",
    });
    layer.appendChild(petal);

    // Mostly down and to the left: the button sits top right.
    const angle = rand(Math.PI * 0.45, Math.PI * 1.25);
    const dist = rand(0.25, 0.85) * reach;
    const dx = Math.cos(angle) * dist;
    const dy = Math.sin(angle) * dist + rand(0.1, 0.3) * h;
    const sway = rand(18, 50) * (Math.random() < 0.5 ? -1 : 1);
    const spin = rand(240, 720) * (Math.random() < 0.5 ? -1 : 1);
    const flip = rand(30, 140);
    const steps = 6;
    const frames: Keyframe[] = [];
    for (let s = 0; s <= steps; s++) {
      const t = s / steps;
      // Fast burst, then a slow drift.
      const e = 1 - Math.pow(1 - t, 2.2);
      const x = dx * e + Math.sin(t * Math.PI * 2.5) * sway * t;
      const y = dy * e;
      frames.push({
        offset: t,
        transform: `translate(${x}px, ${y}px) rotate(${spin * t}deg) rotateX(${flip * t}deg) scale(${0.6 + 0.4 * Math.min(1, t * 4)})`,
        opacity: t === 0 ? 0 : t < 0.12 ? 1 : t > 0.7 ? Math.max(0, 1 - (t - 0.7) / 0.3) : 1,
      });
    }
    const duration = rand(1500, 2600);
    const delay = rand(0, 260);
    longest = Math.max(longest, duration + delay);
    petal.animate(frames, { duration, delay, easing: "linear", fill: "forwards" });
  }

  document.body.appendChild(layer);
  window.setTimeout(() => layer.remove(), longest + 100);
  return layer;
}

/** A five-petal flower around `c`, `r` across at its tips, turned by `turn` radians. */
function flower(c: Point, r: number, turn: number): string {
  const n = 90;
  const pts: string[] = [];
  for (let i = 0; i < n; i++) {
    const a = (i / n) * Math.PI * 2;
    const rr = r * (0.72 + 0.28 * Math.cos(5 * a));
    pts.push(`${c.x + Math.cos(a + turn) * rr}px ${c.y + Math.sin(a + turn) * rr}px`);
  }
  return `polygon(${pts.join(", ")})`;
}

/**
 * Light/dark switch for the header, with a flower bloom: petals burst from the
 * button and drift across the page while the new theme opens out of it in a
 * turning five-petal shape (View Transitions API). Browsers without it get the
 * petals over an instant switch; people who ask for reduced motion get only the
 * switch.
 */
export function ThemeToggle() {
  const { resolvedTheme, setTheme } = useTheme();

  function toggle(e: React.MouseEvent<HTMLButtonElement>) {
    const next = resolvedTheme === "dark" ? "light" : "dark";
    const toDark = next === "dark";
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) {
      setTheme(next);
      return;
    }
    const r = e.currentTarget.getBoundingClientRect();
    const from = { x: r.left + r.width / 2, y: r.top + r.height / 2 };
    if (typeof document.startViewTransition !== "function") {
      setTheme(next);
      scatterPetals(from, toDark);
      return;
    }
    const w = window.innerWidth;
    const h = window.innerHeight;
    // The flower's narrowest point (between petals) must still pass the farthest corner.
    const far = Math.max(...[[0, 0], [w, 0], [0, h], [w, h]].map(([x, y]) => Math.hypot(x - from.x, y - from.y)));
    const full = far / 0.44 + 8;

    const root = document.documentElement;
    const transition = document.startViewTransition(() => {
      // Switch the class now so the "after" snapshot has the new theme;
      // next-themes then saves the choice and keeps React in step.
      root.classList.toggle("dark", toDark);
      root.classList.toggle("light", !toDark);
      root.style.colorScheme = next;
      setTheme(next);
      scatterPetals(from, toDark);
    });
    transition.ready
      .then(() => {
        const steps = 10;
        root.animate(
          Array.from({ length: steps + 1 }, (_, i) => {
            const t = i / steps;
            return { clipPath: flower(from, full * t, t * 1.4) };
          }),
          { duration: BLOOM_MS, easing: "cubic-bezier(0.55, 0.05, 0.25, 1)", pseudoElement: "::view-transition-new(root)" },
        );
        // The old page softens as it is covered.
        root.animate(
          { filter: ["blur(0) saturate(1)", "blur(3px) saturate(0.8)"], opacity: [1, 0.85] },
          { duration: BLOOM_MS, easing: "ease-in", pseudoElement: "::view-transition-old(root)" },
        );
      })
      .catch(() => undefined);
  }

  return (
    <Button variant="ghost" size="icon" aria-label="Toggle dark mode" onClick={toggle}>
      <SunIcon className="hidden dark:block" />
      <MoonIcon className="dark:hidden" />
    </Button>
  );
}
