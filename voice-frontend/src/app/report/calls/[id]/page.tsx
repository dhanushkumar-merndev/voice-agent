import { Suspense } from "react";
import type { Metadata } from "next";

import { LeadReport } from "./view";

export const metadata: Metadata = { title: "Lead report" };

async function Content({ params }: { params: PageProps<"/report/calls/[id]">["params"] }) {
  const { id } = await params;
  return <LeadReport id={id} />;
}

/** A printable one-call lead report: details, summary, transcript, cost. Saved as PDF by the browser, so it is made on this computer and every Indian script prints correctly. */
export default function Page({ params }: PageProps<"/report/calls/[id]">) {
  return (
    <Suspense fallback={<p className="p-8 text-sm text-neutral-500">Loading report…</p>}>
      <Content params={params} />
    </Suspense>
  );
}
