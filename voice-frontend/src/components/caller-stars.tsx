import { FlagIcon } from "lucide-react";

import { cn } from "@/lib/utils";

/** Stars at or below which a caller is flagged (abusive language). */
export const FLAG_AT = 2;

export const CALLER_RATING_LABEL: Record<number, string> = {
  1: "Abusive, no details",
  2: "Abusive, gave details",
  3: "Rude or annoying",
  4: "Annoyed but answered",
  5: "Smooth",
};

function Star({ filled, className }: { filled: boolean; className?: string }) {
  return (
    <svg viewBox="0 0 20 20" aria-hidden className={cn("shrink-0", className)}>
      <path
        d="M10 1.6l2.47 5.2 5.7.68-4.2 3.92 1.1 5.64L10 14.27 4.93 17.04l1.1-5.64-4.2-3.92 5.7-.68z"
        className={filled ? "fill-amber-400 stroke-amber-500" : "fill-transparent stroke-muted-foreground/40"}
        strokeWidth={1.2}
        strokeLinejoin="round"
      />
    </svg>
  );
}

/**
 * How the caller behaved: five drawn stars, and a red flag at 1-2 stars
 * (vulgar or abusive language). Nothing when the call was not rated.
 */
export function CallerStars({
  rating,
  reason,
  size = "sm",
  showLabel = false,
}: {
  rating: number | null | undefined;
  reason?: string | null;
  size?: "sm" | "md";
  showLabel?: boolean;
}) {
  if (!rating) return null;
  const flagged = rating <= FLAG_AT;
  const label = CALLER_RATING_LABEL[rating] ?? "";
  const star = size === "md" ? "size-5" : "size-3.5";
  return (
    <span
      className="inline-flex items-center gap-1.5"
      title={`Caller behaviour: ${rating} of 5 – ${label}${reason ? `. ${reason}` : ""}`}
      role="img"
      aria-label={`Caller behaviour ${rating} of 5 stars${flagged ? ", flagged" : ""}`}
    >
      {flagged && <FlagIcon className={cn("shrink-0 fill-red-500 text-red-500", size === "md" ? "size-4" : "size-3")} />}
      <span className="inline-flex">
        {[1, 2, 3, 4, 5].map((n) => (
          <Star key={n} filled={n <= rating} className={star} />
        ))}
      </span>
      {showLabel && <span className={cn("text-sm", flagged ? "font-medium text-red-600 dark:text-red-400" : "text-muted-foreground")}>{label}</span>}
    </span>
  );
}
