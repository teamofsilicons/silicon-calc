/**
 * The server's settings, read from the environment at request time (never baked into the build, so one build serves any
 * stack) and checked together: instrumentation.ts stops the server at boot when anything is missing or malformed, with
 * one exact line per problem, and a route that needs a setting answers the same words instead of guessing.
 *
 *   APP_ID             this app's Silicon Accounts app_id                   [default: appConfig.appId]
 *   APP_SECRET         the app secret (sa_app_…). Server only: the code exchange, refresh and revoke send it (HTTP Basic)
 *   SESSION_SECRET     at least 32 bytes of randomness; seals the session cookies (openssl rand -base64 48)
 *   EXTRA_IMG_ORIGINS  optional, comma separated: more origins the CSP lets images load from (a local mock Iris)
 *   EXTRA_ORIGINS      optional, comma separated: more origins allowed to send state-changing requests (CSRF guard)
 *
 * The addresses each have a default and a SILICON_* variable, all in lib/endpoints.ts: this site (SILICON_CALC_URL),
 * Calc's backend (SILICON_CALC_BACKEND_URL), Silicon Accounts' backend (SILICON_ACCOUNTS_BACKEND_URL), and the pages of
 * the other apps this site links to.
 *
 * Framework-free (no Next imports), so the unit tests and the boot check use it directly.
 */
import { appConfig } from "../app.config";
import { ACCOUNTS_BACKEND, APPS_PAGES, CALC_BACKEND, CALC_PAGES, CONTACTS_PAGES, DEVELOPERS_PAGES, IRIS_PHOTOS, ORGANIZATIONS_PAGES, TING_PAGES, type Endpoint } from "../endpoints";

/** Origins of the other apps' pages this site links to. */
export interface OtherPages {
  ting: string;
  contacts: string;
  organizations: string;
  apps: string;
  developers: string;
}

export interface ServerEnv {
  appId: string;
  appSecret: string;
  /** Silicon Accounts' backend (no trailing slash). */
  accountsBackendUrl: string;
  /** Base URL of the app's own backend (no trailing slash; may carry a path prefix). */
  backendUrl: string;
  sessionSecret: string;
  /** This site's origin (no trailing slash). */
  publicUrl: string;
  pages: OtherPages;
  /** Where profile photos are served from. */
  photosUrl: string;
  extraImgOrigins: string[];
  extraOrigins: string[];
  production: boolean;
}

/** Thrown when the environment cannot run the kit; `problems` has one exact sentence per setting. */
export class EnvError extends Error {
  readonly problems: string[];
  constructor(problems: string[]) {
    super(
      `${appConfig.name} cannot start: ${problems.length === 1 ? "one setting is" : `${problems.length} settings are`} missing or wrong.\n` +
        problems.map(problem => `  - ${problem}`).join("\n") +
        "\nSee .env.example and README.md (Environment) for what each one is.",
    );
    this.name = "EnvError";
    this.problems = problems;
  }
}

export const APP_ID_PATTERN = /^[a-z0-9][a-z0-9_-]{1,39}$/;
const LOOPBACK = new Set(["localhost", "127.0.0.1", "[::1]"]);

type Source = Record<string, string | undefined>;

function value(source: Source, name: string): string | undefined {
  const raw = source[name];
  if (raw === undefined) return undefined;
  const trimmed = raw.trim();
  return trimmed === "" ? undefined : trimmed;
}

/**
 * What is wrong with an address, or null: https (plain http only on this machine), no credentials, query or fragment, and
 * for an `origin` no path either.
 */
export function addressProblem(name: string, raw: string, kind: "origin" | "base", example = ACCOUNTS_BACKEND.default): string | null {
  let parsed: URL;
  try {
    parsed = new URL(raw);
  } catch {
    return `${name} is "${raw}", which is not a URL. Set it to something like ${example}.`;
  }
  // The value is left out: it may hold a password.
  if (parsed.username || parsed.password || parsed.search || parsed.hash) return `${name} must not carry credentials, a query or a #fragment. Set it to something like ${example}.`;
  if (parsed.protocol !== "https:" && !(parsed.protocol === "http:" && LOOPBACK.has(parsed.hostname))) {
    return `${name} is "${raw}"; it must start with https:// (plain http is only for localhost and 127.0.0.1), like ${example}.`;
  }
  if (kind === "origin" && parsed.pathname !== "/") return `${name} is "${raw}"; it must be an origin alone (scheme://host[:port]) without the path "${parsed.pathname}", like ${example}.`;
  return null;
}

/** An address from its variable, else its default; normalised (no trailing slash). */
function address(source: Source, endpoint: Endpoint, kind: "origin" | "base", problems: string[]): string {
  const raw = value(source, endpoint.env);
  if (!raw) return endpoint.default;
  const problem = addressProblem(endpoint.env, raw, kind, endpoint.default);
  if (problem) {
    problems.push(problem);
    return endpoint.default;
  }
  const parsed = new URL(raw);
  return kind === "origin" ? parsed.origin : `${parsed.origin}${parsed.pathname}`.replace(/\/+$/, "");
}

function origins(name: string, raw: string | undefined, problems: string[]): string[] {
  if (!raw) return [];
  const out: string[] = [];
  for (const entry of raw.split(",").map(part => part.trim()).filter(Boolean)) {
    try {
      const parsed = new URL(entry);
      if ((parsed.protocol === "http:" || parsed.protocol === "https:") && parsed.pathname === "/" && !parsed.search && !parsed.hash) out.push(parsed.origin);
      else problems.push(`${name} has "${entry}"; each entry must be an origin (scheme://host[:port]), separated by commas.`);
    } catch {
      problems.push(`${name} has "${entry}", which is not an origin; each entry must look like https://example.com.`);
    }
  }
  return out;
}

/** Reads and checks every setting at once. Throws EnvError listing every problem (never a secret's value). */
export function readEnv(source: Source = process.env): ServerEnv {
  const problems: string[] = [];
  const production = source.NODE_ENV === "production";

  const appId = value(source, "APP_ID") ?? appConfig.appId;
  if (!APP_ID_PATTERN.test(appId)) {
    problems.push(`APP_ID is "${appId}"; an app_id is 2 to 40 characters of a-z, 0-9, "-" and "_" (the one Silicon Apps gave this app).`);
  }

  const appSecret = value(source, "APP_SECRET");
  if (!appSecret) {
    problems.push(`APP_SECRET is not set. It is the app secret of "${appId}" (sa_app_…), shown once when the app was created in Silicon Apps; set it on the server only.`);
  } else if (!appSecret.startsWith("sa_app_")) {
    problems.push(`APP_SECRET does not look like a Silicon Accounts app secret: those start with "sa_app_". Copy the secret of "${appId}" exactly.`);
  }

  const accountsBackendUrl = address(source, ACCOUNTS_BACKEND, "base", problems);
  // Not read, but not ignored either: carrying on would send a company's app secret to the default Accounts.
  const old = value(source, ACCOUNTS_BACKEND.env) ? undefined : ["ACCOUNTS_URL", "ACCOUNTS_API_URL"].find(name => value(source, name));
  if (old) problems.push(`${old} is now ${ACCOUNTS_BACKEND.env}, which takes the address of the Accounts backend. Rename it.`);
  const backendUrl = address(source, CALC_BACKEND, "base", problems);
  const publicUrl = address(source, CALC_PAGES, "origin", problems);
  const pages: OtherPages = {
    ting: address(source, TING_PAGES, "origin", problems),
    contacts: address(source, CONTACTS_PAGES, "origin", problems),
    organizations: address(source, ORGANIZATIONS_PAGES, "origin", problems),
    apps: address(source, APPS_PAGES, "origin", problems),
    developers: address(source, DEVELOPERS_PAGES, "origin", problems),
  };
  const photosUrl = address(source, IRIS_PHOTOS, "origin", problems);

  const sessionSecret = value(source, "SESSION_SECRET");
  if (!sessionSecret) {
    problems.push("SESSION_SECRET is not set. It seals the session cookies: at least 32 random bytes, for example the output of: openssl rand -base64 48");
  } else {
    const bytes = Buffer.byteLength(sessionSecret, "utf8");
    if (bytes < 32) problems.push(`SESSION_SECRET is ${bytes} bytes; it must be at least 32. Generate one with: openssl rand -base64 48`);
  }

  const extraImgOrigins = origins("EXTRA_IMG_ORIGINS", value(source, "EXTRA_IMG_ORIGINS"), problems);
  const extraOrigins = origins("EXTRA_ORIGINS", value(source, "EXTRA_ORIGINS"), problems);

  if (problems.length || !appSecret || !sessionSecret) {
    throw new EnvError(problems.length ? problems : ["The environment could not be read."]);
  }
  return { appId, appSecret, accountsBackendUrl, backendUrl, sessionSecret, publicUrl, pages, photosUrl, extraImgOrigins, extraOrigins, production };
}

const ADDRESSES = [ACCOUNTS_BACKEND, CALC_BACKEND, CALC_PAGES, TING_PAGES, CONTACTS_PAGES, ORGANIZATIONS_PAGES, APPS_PAGES, DEVELOPERS_PAGES, IRIS_PHOTOS];
const KEYS = ["NODE_ENV", "APP_ID", "APP_SECRET", "SESSION_SECRET", "EXTRA_IMG_ORIGINS", "EXTRA_ORIGINS", ...ADDRESSES.map(endpoint => endpoint.env)];
let cached: { fingerprint: string; env: ServerEnv } | null = null;

/** The checked settings (cached until the environment changes). Throws EnvError like readEnv. */
export function serverEnv(): ServerEnv {
  const fingerprint = KEYS.map(key => process.env[key] ?? "").join("\u0000");
  if (cached?.fingerprint === fingerprint) return cached.env;
  const env = readEnv(process.env);
  cached = { fingerprint, env };
  return env;
}

/** The redirect URI registered for this app at Silicon Accounts: exactly {SILICON_CALC_URL}/auth/callback. */
export const callbackUrl = (env: ServerEnv = serverEnv()) => `${env.publicUrl}/auth/callback`;

/** Cookies are Secure and `__Host-` prefixed when this site is served over https. */
export const secureCookies = (env: ServerEnv = serverEnv()) => env.publicUrl.startsWith("https://");

/** HTTP Basic credentials of this app (the code exchange, refresh, revoke). */
export function basicAuth(env: ServerEnv = serverEnv()): string {
  return `Basic ${Buffer.from(`${env.appId}:${env.appSecret}`, "utf8").toString("base64")}`;
}

/** Origins allowed to send state-changing requests: this site, EXTRA_ORIGINS, and its loopback twin in development. */
export function allowedOrigins(env: ServerEnv = serverEnv()): Set<string> {
  const out = new Set<string>([env.publicUrl, ...env.extraOrigins]);
  if (!env.production) {
    const own = new URL(env.publicUrl);
    if (LOOPBACK.has(own.hostname)) for (const host of ["localhost", "127.0.0.1"]) out.add(`${own.protocol}//${host}${own.port ? `:${own.port}` : ""}`);
  }
  return out;
}
