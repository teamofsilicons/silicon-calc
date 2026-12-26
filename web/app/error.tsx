"use client";

/**
 * A page crashed while rendering: say so plainly, keep the digest for a report, and offer to try again. Buttons without
 * the motion library: this boundary is part of every page's script, the public pages included.
 */
import { useEffect } from "react";
import { RotateCcw } from "lucide-react";
import { Problem } from "@/components/foundation/feedback/problem";
import { PlainButton } from "@/components/foundation/plain-button";
import { Action } from "@/components/site/action";

export default function ErrorPage({ error, reset }: { error: Error & { digest?: string }; reset: () => void }) {
  useEffect(() => {
    console.error(error);
  }, [error]);
  return (
    <main id="main">
      <Problem
        icon={<RotateCcw strokeWidth={1.5} />}
        title="This page stopped working"
        reference={error.digest}
        actions={
          <>
            <PlainButton variant="secondary" onClick={reset}>Try again</PlainButton>
            <Action href="/" variant="ghost">Go to the home page</Action>
          </>
        }
      >
        <p>Something in the page failed{error.digest ? "" : `: ${error.message || "an unexpected error"}`}. Try again; if it keeps happening, quote the reference below when you report it.</p>
      </Problem>
    </main>
  );
}
