/** Links to other Silicon apps' pages. The server builds them (lib/server/site.ts); browser code reads usePageLinks(). */
export interface PageLinks {
  /** Silicon Accounts, where a Carbon manages their account. */
  accounts: string;
  ting: string;
  contacts: string;
  organizations: string;
  /** This app's documentation. */
  docs: string;
  /** This app's page in the Silicon Apps store. */
  store: string;
}
