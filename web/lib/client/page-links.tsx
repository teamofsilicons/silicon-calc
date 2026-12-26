"use client";

/** The links to other Silicon apps, as the server gave them to this page (never built into the browser's code). */
import { createContext, useContext, type ReactNode } from "react";
import type { PageLinks } from "@/lib/page-links";

const Links = createContext<PageLinks | null>(null);

export function PageLinksProvider({ links, children }: { links: PageLinks; children: ReactNode }) {
  return <Links.Provider value={links}>{children}</Links.Provider>;
}

export function usePageLinks(): PageLinks {
  const links = useContext(Links);
  if (!links) throw new Error("usePageLinks needs Providers above it (components/foundation/providers.tsx).");
  return links;
}
