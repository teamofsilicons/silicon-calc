/**
 * This site's public addresses for metadata and the public files (robots.txt, the sitemap, llms.txt, the social image),
 * and the links to other Silicon apps. They never throw: a server without its environment still answers its public files
 * (the boot check and proxy.ts report the missing settings), with this machine's address or the defaults.
 */
import { appConfig } from "../app.config";
import { ACCOUNTS_BACKEND, APPS_PAGES, CALC_BACKEND, CONTACTS_PAGES, DEVELOPERS_PAGES, ORGANIZATIONS_PAGES, TING_PAGES } from "../endpoints";
import type { PageLinks } from "../page-links";
import { accountsPages } from "./accounts";
import { serverEnv, type OtherPages } from "./env";

export function publicOrigin(): string {
  try {
    return serverEnv().publicUrl;
  } catch {
    return `http://localhost:${process.env.PORT || "8731"}`;
  }
}

/** Calc's backend, for the browser's own streams and uploads. */
export function backendAddress(): string {
  try {
    return serverEnv().backendUrl;
  } catch {
    return CALC_BACKEND.default;
  }
}

function otherPages(): OtherPages {
  try {
    return serverEnv().pages;
  } catch {
    return { ting: TING_PAGES.default, contacts: CONTACTS_PAGES.default, organizations: ORGANIZATIONS_PAGES.default, apps: APPS_PAGES.default, developers: DEVELOPERS_PAGES.default };
  }
}

async function accountsOrigin(): Promise<string> {
  try {
    // While Accounts can't be reached the link leads to its backend: the right company's, never another one's.
    return (await accountsPages())?.origin ?? serverEnv().accountsBackendUrl;
  } catch {
    return ACCOUNTS_BACKEND.default;
  }
}

export function docsAndStore(): Pick<PageLinks, "docs" | "store"> {
  const { developers, apps } = otherPages();
  return { docs: `${developers}/docs`, store: `${apps}/apps/${appConfig.appId}` };
}

/** Links to other Silicon apps' pages. */
export async function pageLinks(): Promise<PageLinks> {
  const { ting, contacts, organizations } = otherPages();
  return { accounts: await accountsOrigin(), ting, contacts, organizations, ...docsAndStore() };
}
