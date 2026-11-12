"use client";

import { ThemeProvider as NextThemesProvider } from "next-themes";
import { MoonIcon, SunIcon } from "lucide-react";
import { useTheme } from "next-themes";

import { Button } from "@/components/ui/button";

export function ThemeProvider(props: React.ComponentProps<typeof NextThemesProvider>) {
  return <NextThemesProvider {...props} />;
}

type Point = { x: number; y: number };

const BLADE_MS = 170;
const CUT_MS = 680;

/** A thin glowing blade that sweeps from `a` to `b`, then fades. Resolves when the sweep lands. */
function swingBlade(a: Point, b: Point, toDark: boolean): Promise<HTMLDivElement> {
  const len = Math.hypot(b.x - a.x, b.y - a.y);
  const angle = Math.atan2(b.y - a.y, b.x - a.x);
  const blade = document.createElement("div");
  blade.setAttribute("aria-hidden", "true");
  Object.assign(blade.style, {
    position: "fixed",
    left: `${a.x}px`,
    top: `${a.y - 1.5}px`,
    width: `${len}px`,
    height: "3px",
    transformOrigin: "0 50%",
    transform: `rotate(${angle}rad)`,
    pointerEvents: "none",
    zIndex: "2147483647",
    borderRadius: "3px",
    // Steel core, crimson edge: a katana catching the light.
    background: toDark
      ? "linear-gradient(90deg, transparent, #e5e7eb 12%, #ffffff 50%, #e5e7eb 88%, transparent)"
      : "linear-gradient(90deg, transparent, #111827 12%, #ffffff 50%, #111827 88%, transparent)",
    boxShadow: "0 0 6px 1px rgba(255,255,255,.9), 0 0 18px 4px rgba(220,38,38,.75)",
  });
  document.body.appendChild(blade);
  const sweep = blade.animate(
    [
      { clipPath: "inset(0 100% 0 0)", opacity: 1 },
      { clipPath: "inset(0 0 0 0)", opacity: 1 },
    ],
    { duration: BLADE_MS, easing: "cubic-bezier(0.55, 0, 1, 0.45)", fill: "forwards" },
  );
  return sweep.finished.then(() => blade);
}

/** A band `half` px either side of the line a→b, as a clip-path polygon. */
function band(a: Point, b: Point, half: number): string {
  const len = Math.hypot(b.x - a.x, b.y - a.y) || 1;
  const nx = -(b.y - a.y) / len;
  const ny = (b.x - a.x) / len;
  const p = (pt: Point, s: number) => `${pt.x + nx * half * s}px ${pt.y + ny * half * s}px`;
  return `polygon(${p(a, 1)}, ${p(b, 1)}, ${p(b, -1)}, ${p(a, -1)})`;
}

/**
 * Light/dark switch for the header, with a samurai cut: a blade slashes from
 * the button to the bottom-left corner, the screen jolts, and the page splits
 * open along the cut to show the new theme (View Transitions API). Browsers
 * without it, and people who ask for reduced motion, get an instant switch.
 */
export function ThemeToggle() {
  const { resolvedTheme, setTheme } = useTheme();

  async function toggle(e: React.MouseEvent<HTMLButtonElement>) {
    const next = resolvedTheme === "dark" ? "light" : "dark";
    const reduce = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    if (typeof document.startViewTransition !== "function" || reduce) {
      setTheme(next);
      return;
    }
    const r = e.currentTarget.getBoundingClientRect();
    const w = window.innerWidth;
    const h = window.innerHeight;
    // The cut runs through the button to the bottom-left corner, past both ends.
    const from = { x: r.left + r.width / 2, y: r.top + r.height / 2 };
    const to = { x: 0, y: h };
    const len = Math.hypot(to.x - from.x, to.y - from.y) || 1;
    const dx = (to.x - from.x) / len;
    const dy = (to.y - from.y) / len;
    const pad = Math.max(w, h);
    const a = { x: from.x - dx * pad, y: from.y - dy * pad };
    const b = { x: to.x + dx * pad, y: to.y + dy * pad };
    // Wide enough to cover the farthest corner.
    const nx = -dy;
    const ny = dx;
    const reach = Math.max(...[[0, 0], [w, 0], [0, h], [w, h]].map(([cx, cy]) => Math.abs((cx - a.x) * nx + (cy - a.y) * ny))) + 4;

    const blade = await swingBlade(from, to, next === "dark");
    const root = document.documentElement;
    const transition = document.startViewTransition(() => {
      blade.remove();
      // Switch the class now so the "after" snapshot has the new theme;
      // next-themes then saves the choice and keeps React in step.
      root.classList.toggle("dark", next === "dark");
      root.classList.toggle("light", next === "light");
      root.style.colorScheme = next;
      setTheme(next);
    });
    transition.ready
      .then(() => {
        // The blow lands: a short jolt of the old page...
        root.animate(
          {
            transform: ["translate(0, 0)", "translate(-5px, 4px)", "translate(4px, -3px)", "translate(-2px, 1px)", "translate(0, 0)"],
            filter: ["brightness(1)", "brightness(1.25)", "brightness(1)"],
          },
          { duration: 220, easing: "ease-out", pseudoElement: "::view-transition-old(root)" },
        );
        // ...then it splits open along the cut.
        root.animate(
          [
            { clipPath: band(a, b, 0), offset: 0 },
            { clipPath: band(a, b, 3), offset: 0.22 },
            { clipPath: band(a, b, reach), offset: 1 },
          ],
          { duration: CUT_MS, easing: "cubic-bezier(0.7, 0, 0.2, 1)", pseudoElement: "::view-transition-new(root)" },
        );
      })
      .catch(() => blade.remove());
    transition.finished.finally(() => blade.remove());
  }

  return (
    <Button variant="ghost" size="icon" aria-label="Toggle dark mode" onClick={(e) => void toggle(e)}>
      <SunIcon className="hidden dark:block" />
      <MoonIcon className="dark:hidden" />
    </Button>
  );
}
