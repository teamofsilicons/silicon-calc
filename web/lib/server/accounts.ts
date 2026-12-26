/**
 * What this site needs to know about Silicon Accounts beyond its backend address: the page that signs a Carbon in. It is
 * read from {SILICON_ACCOUNTS_BACKEND_URL}/.well-known/openid-configuration, so a company with its own Accounts sets one
 * address. Tokens, codes and the app secret go to the backend address itself, never to an address the document names.
 */
import { addressProblem, serverEnv } from "./env";

export interface AccountsPages {
  /** The hosted sign-in page (`authorization_endpoint`). */
  signIn: string;
  /** The origin of Accounts' pages. */
  origin: string;
}

const KEEP_MS = 60 * 60_000;
const RETRY_MS = 5_000;

interface Known {
  backend: string;
  pages: AccountsPages | null;
  /** When to ask again. */
  until: number;
}
let known: Known | null = null;
let asking: { backend: string; answer: Promise<AccountsPages | null> } | null = null;

async function discover(backend: string): Promise<AccountsPages | null> {
  try {
    const response = await fetch(`${backend}/.well-known/openid-configuration`, { headers: { Accept: "application/json" }, cache: "no-store", redirect: "error", signal: AbortSignal.timeout(5_000) });
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    const signIn = ((await response.json()) as { authorization_endpoint?: unknown }).authorization_endpoint;
    if (typeof signIn !== "string") throw new Error("it names no authorization_endpoint");
    const problem = addressProblem("authorization_endpoint", signIn, "base");
    if (problem) throw new Error(problem);
    return { signIn, origin: new URL(signIn).origin };
  } catch (error) {
    console.error(`Silicon Accounts at ${backend} did not say where its sign-in page is: ${error instanceof Error ? error.message : String(error)}`);
    return null;
  }
}

/** Accounts' pages, or null while its backend can't be reached. Asked once an hour; an old answer outlives an outage. */
export async function accountsPages(): Promise<AccountsPages | null> {
  const backend = serverEnv().accountsBackendUrl;
  const last = known?.backend === backend ? known : null;
  if (last && last.until > Date.now()) return last.pages;
  if (asking?.backend !== backend) asking = { backend, answer: discover(backend) };
  const mine = asking;
  const pages = await mine.answer;
  if (asking === mine) {
    asking = null;
    known = { backend, pages: pages ?? last?.pages ?? null, until: Date.now() + (pages ? KEEP_MS : RETRY_MS) };
  }
  return pages ?? last?.pages ?? null;
}

/** For the unit tests. */
export function forgetAccountsPages(): void {
  known = null;
  asking = null;
}
