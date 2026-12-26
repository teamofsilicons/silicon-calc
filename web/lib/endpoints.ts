/**
 * Every Silicon address this site uses, and the one place that spells them out. Pages are at `<app>.teamofsilicons.com`;
 * backends, which programs call, are at `backend.<app>.teamofsilicons.com`.
 *
 * These are defaults: the server reads the variable named beside each one per request (lib/server/env.ts), so one build
 * serves any company. Browser code never imports this file; pages hand it the links it needs (lib/page-links.ts).
 */
export interface Endpoint {
  readonly env: string;
  readonly default: string;
}

/** This site. Silicon Accounts sends sign-ins back to {SILICON_CALC_URL}/auth/callback. */
export const CALC_PAGES: Endpoint = { env: "SILICON_CALC_URL", default: "https://calc.teamofsilicons.com" };
/** Calc's backend: /api/* and apiFetch() call it from this site's server. */
export const CALC_BACKEND: Endpoint = { env: "SILICON_CALC_BACKEND_URL", default: "https://backend.calc.teamofsilicons.com" };
/** Silicon Accounts' backend. Its sign-in page is read from its discovery document (lib/server/accounts.ts). */
export const ACCOUNTS_BACKEND: Endpoint = { env: "SILICON_ACCOUNTS_BACKEND_URL", default: "https://backend.accounts.teamofsilicons.com" };

/** Pages a person opens from here. */
export const TING_PAGES: Endpoint = { env: "SILICON_TING_URL", default: "https://ting.teamofsilicons.com" };
export const CONTACTS_PAGES: Endpoint = { env: "SILICON_CONTACTS_URL", default: "https://contacts.teamofsilicons.com" };
export const ORGANIZATIONS_PAGES: Endpoint = { env: "SILICON_ORGANIZATIONS_URL", default: "https://organizations.teamofsilicons.com" };
export const APPS_PAGES: Endpoint = { env: "SILICON_APPS_URL", default: "https://apps.teamofsilicons.com" };
export const DEVELOPERS_PAGES: Endpoint = { env: "SILICON_DEVELOPERS_URL", default: "https://developers.teamofsilicons.com" };
/** Where profile photos are served from. */
export const IRIS_PHOTOS: Endpoint = { env: "SILICON_IRIS_URL", default: "https://iris.teamofsilicons.com" };
