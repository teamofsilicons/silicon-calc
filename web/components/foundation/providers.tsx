"use client";

/**
 * Everything the signed-in pages share, mounted once by their layout: the TanStack Query client (errors toast with
 * message and hint; a 401 ends the session), the Silicon UI toast stack, the squircle runtime for browsers without
 * corner-shape, Motion's reduced-motion setting, and the session keeper started with what the server rendered. The
 * sheet editor mounts them too, signed out as well (a public sheet): the keeper then does nothing. The public pages
 * (the landing page, sign-in) mount none of this.
 */
import { useEffect, useState, type ReactNode } from "react";
import { QueryClientProvider } from "@tanstack/react-query";
import { MotionConfig } from "motion/react";
import { ToastStack, ToastStackProvider, useToastStack } from "@/components/silicon-ui/toast-stack/toast-stack";
import { SquircleRuntime } from "@/components/foundation/squircle/squircle";
import type { SessionView } from "@/lib/account";
import { PageLinksProvider } from "@/lib/client/page-links";
import type { PageLinks } from "@/lib/page-links";
import { createQueryClient } from "@/lib/client/query";
import { startSessionKeeper } from "@/lib/client/session";
import { connectToasts } from "@/lib/notify";
import styles from "./providers.module.css";

/** Hands the mounted toast stack to lib/notify, so toasts can be raised from anywhere. */
function ToastBridge() {
  const { toast, update, dismiss } = useToastStack();
  useEffect(() => connectToasts({ toast, update, dismiss }), [toast, update, dismiss]);
  return null;
}

export function Providers({ session, links, children }: { session: SessionView; links: PageLinks; children: ReactNode }) {
  const [client] = useState(createQueryClient);

  useEffect(() => {
    const refresh = () => { void client.invalidateQueries({ queryKey: ["sheets"] }); void client.invalidateQueries({ queryKey: ["folder"] }); };
    window.addEventListener("calc:import-complete", refresh);
    return () => window.removeEventListener("calc:import-complete", refresh);
  }, [client]);

  // The keeper refreshes the sign-in ahead of expiry (lib/client/session.ts). A later render can hand it a newer expiry.
  useEffect(() => {
    startSessionKeeper(session);
  }, [session]);

  return (
    <MotionConfig reducedMotion="user">
      <QueryClientProvider client={client}>
        <ToastStackProvider>
          <SquircleRuntime />
          <PageLinksProvider links={links}>{children}</PageLinksProvider>
          <ToastBridge />
          <ToastStack label="Notifications" className={styles.toasts} />
        </ToastStackProvider>
      </QueryClientProvider>
    </MotionConfig>
  );
}
