import { Suspense } from "react";

import { LoadingBlock } from "@/components/common";

import { ContactView } from "./view";

async function Content({ params }: { params: PageProps<"/contacts/[id]">["params"] }) {
  const { id } = await params;
  return <ContactView id={id} />;
}

export default function Page({ params }: PageProps<"/contacts/[id]">) {
  return (
    <Suspense fallback={<LoadingBlock rows={4} />}>
      <Content params={params} />
    </Suspense>
  );
}
