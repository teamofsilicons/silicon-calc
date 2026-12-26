/** The boot check: every setting read at once, one exact sentence per problem, never a secret's value. */
import assert from "node:assert/strict";
import { test } from "node:test";
import { allowedOrigins, callbackUrl, EnvError, readEnv, secureCookies } from "../lib/server/env";
import { TEST_ENV } from "./env";

const read = (overrides: Record<string, string | undefined>) => {
  const source: Record<string, string | undefined> = { ...TEST_ENV, ...overrides };
  for (const [key, value] of Object.entries(overrides)) if (value === undefined) delete source[key];
  return readEnv(source);
};

const problemsOf = (overrides: Record<string, string | undefined>): string[] => {
  try {
    read(overrides);
  } catch (error) {
    assert.ok(error instanceof EnvError, `expected an EnvError, got ${error}`);
    return error.problems;
  }
  assert.fail("expected the environment to be refused");
};

test("a complete environment is read and normalised", () => {
  const env = read({ SILICON_ACCOUNTS_BACKEND_URL: "http://127.0.0.1:9589/", SILICON_CALC_BACKEND_URL: "http://127.0.0.1:8730/base/", SILICON_TING_URL: "https://ting.example/" });
  assert.equal(env.appId, "calc");
  assert.equal(env.accountsBackendUrl, "http://127.0.0.1:9589");
  assert.equal(env.backendUrl, "http://127.0.0.1:8730/base");
  assert.equal(env.publicUrl, "http://127.0.0.1:8731");
  assert.equal(env.pages.ting, "https://ting.example");
  assert.equal(callbackUrl(env), "http://127.0.0.1:8731/auth/callback");
  assert.equal(secureCookies(env), false);
});

test("without settings every address is the Team of Silicons one: pages at <app>, backends at backend.<app>", () => {
  const env = readEnv({ APP_SECRET: TEST_ENV.APP_SECRET, SESSION_SECRET: TEST_ENV.SESSION_SECRET });
  assert.equal(env.appId, "calc");
  assert.equal(env.accountsBackendUrl, "https://backend.accounts.teamofsilicons.com");
  assert.equal(env.backendUrl, "https://backend.calc.teamofsilicons.com");
  assert.equal(callbackUrl(env), "https://calc.teamofsilicons.com/auth/callback");
  assert.equal(env.pages.ting, "https://ting.teamofsilicons.com");
  assert.equal(secureCookies(env), true);
});

test("every missing secret is named at once, with what to set", () => {
  const problems = problemsOf({ APP_SECRET: undefined, SESSION_SECRET: undefined });
  assert.equal(problems.length, 2);
  assert.match(problems[0]!, /^APP_SECRET is not set\. It is the app secret of "calc" \(sa_app_…\)/);
  assert.match(problems[1]!, /^SESSION_SECRET is not set\. .*openssl rand -base64 48$/);
  const error = (() => { try { read({ SESSION_SECRET: undefined }); } catch (failure) { return failure as EnvError; } })()!;
  assert.match(error.message, /^Calc cannot start: one setting is missing or wrong\.\n {2}- SESSION_SECRET is not set\./);
});

test("malformed values are refused with the reason, and secrets are never echoed", () => {
  const secret = "not-a-secret-value-123";
  const problems = problemsOf({ APP_SECRET: secret, SESSION_SECRET: "too short", APP_ID: "Calc!" });
  assert.ok(problems.some(problem => problem.startsWith('APP_ID is "Calc!"; an app_id is 2 to 40 characters')));
  assert.ok(problems.includes('APP_SECRET does not look like a Silicon Accounts app secret: those start with "sa_app_". Copy the secret of "Calc!" exactly.'));
  assert.ok(problems.includes("SESSION_SECRET is 9 bytes; it must be at least 32. Generate one with: openssl rand -base64 48"));
  assert.ok(!problems.join(" ").includes(secret), "the secret's value never appears");
  assert.ok(!problems.join(" ").includes("too short"), "the session secret's value never appears");
});

test("addresses must be https ones (http only on this machine), and origins where an origin is meant", () => {
  assert.deepEqual(problemsOf({ SILICON_ACCOUNTS_BACKEND_URL: "backend.accounts.example" }), ['SILICON_ACCOUNTS_BACKEND_URL is "backend.accounts.example", which is not a URL. Set it to something like https://backend.accounts.teamofsilicons.com.']);
  assert.deepEqual(problemsOf({ SILICON_CALC_URL: "https://example.test/app" }), ['SILICON_CALC_URL is "https://example.test/app"; it must be an origin alone (scheme://host[:port]) without the path "/app", like https://calc.teamofsilicons.com.']);
  for (const [name, wrong] of [["SILICON_ACCOUNTS_BACKEND_URL", "ftp://accounts.example"], ["SILICON_ACCOUNTS_BACKEND_URL", "http://accounts.example"], ["SILICON_CALC_BACKEND_URL", "http://10.0.0.4:8730"], ["SILICON_CALC_URL", "http://calc.example"]] as const) {
    const problems = problemsOf({ [name]: wrong });
    assert.equal(problems.length, 1);
    assert.ok(problems[0]!.startsWith(`${name} is "${wrong}"; it must start with https:// (plain http is only for localhost and 127.0.0.1)`), problems[0]);
  }
  const password = problemsOf({ SILICON_CALC_BACKEND_URL: "https://user:pw@api.example" });
  assert.deepEqual(password, ["SILICON_CALC_BACKEND_URL must not carry credentials, a query or a #fragment. Set it to something like https://backend.calc.teamofsilicons.com."]);
  assert.deepEqual(problemsOf({ EXTRA_IMG_ORIGINS: "http://127.0.0.1:9594, nope" }), ['EXTRA_IMG_ORIGINS has "nope", which is not an origin; each entry must look like https://example.com.']);
  // A local production run (next start on a loopback address) is fine.
  assert.equal(read({ NODE_ENV: "production" }).publicUrl, "http://127.0.0.1:8731");
});

test("no old setting name is read", () => {
  const old = { PUBLIC_URL: "https://old.example", ACCOUNTS_URL: "https://old.example", ACCOUNTS_API_URL: "https://old.example", APP_API_URL: "https://old.example" };
  assert.deepEqual(read(old), read({}));
  // Without the new one, an old Accounts address stops the server: the app secret must not go to the default Accounts.
  assert.deepEqual(problemsOf({ ...old, SILICON_ACCOUNTS_BACKEND_URL: undefined }), ["ACCOUNTS_URL is now SILICON_ACCOUNTS_BACKEND_URL, which takes the address of the Accounts backend. Rename it."]);
});

test("the same-origin guard accepts this site, EXTRA_ORIGINS and, in development, its loopback twin", () => {
  const dev = allowedOrigins(read({ EXTRA_ORIGINS: "https://calc.example" }));
  assert.ok(dev.has("http://127.0.0.1:8731"));
  assert.ok(dev.has("http://localhost:8731"));
  assert.ok(dev.has("https://calc.example"));
  assert.ok(!dev.has("http://localhost:8730"));
  const production = allowedOrigins(read({ NODE_ENV: "production", SILICON_CALC_URL: "https://calc.example" }));
  assert.deepEqual([...production], ["https://calc.example"]);
});
