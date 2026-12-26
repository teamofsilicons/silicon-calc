import { forgetAccountsPages } from "../lib/server/accounts";
import { setRefreshStoreForTests, type Entry, type RefreshStore } from "../lib/server/refresh-store";

export function memoryRefreshStore(): RefreshStore {
  const rows = new Map<string, Entry<unknown>>();
  return {
    async read<T>(key: string) { return structuredClone(rows.get(key) ?? null) as Entry<T> | null; },
    async write<T>(key: string, previous: number | null, value: T) {
      const row = rows.get(key);
      if (previous === null ? !!row : row?.version !== previous) return false;
      rows.set(key, structuredClone({ version: (previous ?? -1) + 1, value }));
      return true;
    },
  };
}

/** A complete, valid environment for the unit tests (nothing here reaches a real service: fetch is replaced per test). */
export const SECRET = "test-session-secret-test-session-secret-0001";

export const TEST_ENV: Record<string, string> = {
  NODE_ENV: "test",
  APP_ID: "calc",
  APP_SECRET: "sa_app_calc_testtesttesttesttesttest",
  SILICON_ACCOUNTS_BACKEND_URL: "http://127.0.0.1:9589",
  SILICON_CALC_BACKEND_URL: "http://127.0.0.1:8730",
  SESSION_SECRET: SECRET,
  SILICON_CALC_URL: "http://127.0.0.1:8731",
};

/** Puts the test environment in place (call before the code under test reads it). */
export function applyTestEnv(overrides: Record<string, string | undefined> = {}): void {
  const env = process.env as Record<string, string | undefined>;
  for (const key of Object.keys(env)) if (key.startsWith("SILICON_") || ["APP_ID", "APP_SECRET", "SESSION_SECRET", "EXTRA_IMG_ORIGINS", "EXTRA_ORIGINS"].includes(key)) delete env[key];
  forgetAccountsPages();
  Object.assign(env, TEST_ENV);
  setRefreshStoreForTests(memoryRefreshStore());
  for (const [key, value] of Object.entries(overrides)) {
    if (value === undefined) delete env[key];
    else env[key] = value;
  }
}

/** Where the stand-in Accounts' pages are: another address than its backend, as with the real one. */
export const ACCOUNTS_PAGES = "http://localhost:9590";

/** The discovery document of the stand-in Accounts, or null when `url` asks for something else. */
export function discovery(url: string): Response | null {
  if (!url.endsWith("/.well-known/openid-configuration")) return null;
  return json(200, { issuer: ACCOUNTS_PAGES, authorization_endpoint: `${ACCOUNTS_PAGES}/authorize` });
}

/** Replaces global fetch for one test; returns the calls it saw and a restore function. */
export function mockFetch(handler: (url: string, init: RequestInit) => Promise<Response> | Response) {
  const original = globalThis.fetch;
  const calls: Array<{ url: string; init: RequestInit }> = [];
  globalThis.fetch = (async (input: RequestInfo | URL, init: RequestInit = {}) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    calls.push({ url, init });
    return handler(url, init);
  }) as typeof fetch;
  return { calls, restore: () => { globalThis.fetch = original; } };
}

export const json = (status: number, body: unknown, headers: Record<string, string> = {}) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json", ...headers } });

/** A token response from Silicon Accounts. */
export function tokenBody(n: number, account: Record<string, unknown> = {}) {
  return {
    access_token: `eyJ.access-${n}.sig`,
    token_type: "Bearer",
    expires_in: 1800,
    refresh_token: `sar_refresh_${n}`,
    refresh_token_expires_at: "2029-03-27T21:53:58.705Z",
    scope: "profile email",
    account: { uuid: "nln", membership_id: "calc:nln", kind: "carbon", id: "c:ada", display_name: "Ada Lovelace", pfp_url: "http://127.0.0.1:9594/pfp/carbon?id=nln", ...account },
  };
}
