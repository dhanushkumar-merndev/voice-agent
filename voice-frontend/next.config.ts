import { readFileSync } from "node:fs";
import path from "node:path";
import { parseEnv } from "node:util";
import type { NextConfig } from "next";

// Both apps share one env file at the repo root (../.env). Variables already in
// the environment win, and a missing file is fine (production sets real ones).
try {
  const shared = parseEnv(readFileSync(path.join(import.meta.dirname, "..", ".env"), "utf8"));
  for (const [key, value] of Object.entries(shared)) process.env[key] ??= value;
} catch {}

const nextConfig: NextConfig = {
  // A self-contained server in .next/standalone (see Dockerfile).
  output: "standalone",
  outputFileTracingRoot: import.meta.dirname,
  cacheComponents: true,
  // Sent with every page and API answer: the dashboard may not be shown
  // inside another site's frame (a hidden frame could trick someone into
  // pressing Call), and browsers must not guess file types.
  async headers() {
    return [
      {
        source: "/:path*",
        headers: [
          { key: "X-Frame-Options", value: "DENY" },
          { key: "Content-Security-Policy", value: "frame-ancestors 'none'" },
          { key: "X-Content-Type-Options", value: "nosniff" },
          { key: "Referrer-Policy", value: "same-origin" },
          { key: "Permissions-Policy", value: "camera=(), microphone=(), geolocation=()" },
        ],
      },
    ];
  },
  partialPrefetching: true,
  turbopack: {
    rules: {
      "*.css": {
        loaders: ["@tailwindcss/turbopack"],
        as: "*.css",
      },
    },
  },
};

export default nextConfig;
