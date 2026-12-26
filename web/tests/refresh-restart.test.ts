/**
 * A browser stays signed in when the web server restarts (or a second one answers) after a refresh whose new cookie it
 * never received. The stand-in Accounts behaves as the real one: a used refresh token ends the whole sign-in, unless the
 * request repeats the Idempotency-Key it was first used with. Only functions that predate durable sessions are used, so
 * this fails on behaviour, not on a missing import, if the durable state is ever lost again.
 */
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import type { Freshness } from "../lib/server/fresh";
import type { StoredSession } from "../lib/server/session";
import { TEST_ENV, tokenBody } from "./env";

/** Rotates refresh tokens the way Silicon Accounts does; `ended` says the sign-in was revoked as stolen. */
function rotatingAccounts() {
  const used = new Map<string, { key: string | undefined; answer: string }>();
  const state = { ended: false, rotations: 0 };
  const server = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += String(chunk);
    const token = new URLSearchParams(body).get("refresh_token") ?? "";
    const key = request.headers["idempotency-key"] as string | undefined;
    const before = used.get(token);
    response.setHeader("Content-Type", "application/json");
    if (before && (key === undefined || before.key !== key)) state.ended = true;
    if (state.ended) {
      response.statusCode = 400;
      response.end(JSON.stringify({ error: "invalid_grant", error_description: "This refresh token was already used." }));
      return;
    }
    if (!before) used.set(token, { key, answer: JSON.stringify(tokenBody(++state.rotations)) });
    response.end(used.get(token)!.answer);
  });
  return { server, state };
}

test("a web server restart after a refresh the browser never heard about keeps the sign-in", async () => {
  const dir = await mkdtemp(join(tmpdir(), "refresh-restart-"));
  const { server, state } = rotatingAccounts();
  await new Promise<void>(resolve => server.listen(0, "127.0.0.1", resolve));
  const accounts = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  const cookie: StoredSession = {
    v: 1, at: "eyJ.old.sig", rt: "sar_old", ae: Date.now() - 1, re: Date.now() + 86_400_000, scope: "profile",
    acct: { uuid: "nln", kind: "carbon", id: "c:ada", display_name: "Ada", pfp_url: null, custodian: null },
  };
  // Each call is a web server process of its own, as after a restart or a deployment, given the same browser cookie.
  const freshServer = () => new Promise<Freshness>((resolve, reject) => {
    const script = `import { freshSession } from "./lib/server/fresh.ts"; console.log(JSON.stringify(await freshSession(${JSON.stringify(cookie)}, "api", {})));`;
    const child = spawn(process.execPath, ["--import", "tsx", "--input-type=module", "-e", script], {
      env: { ...process.env, ...TEST_ENV, SILICON_ACCOUNTS_BACKEND_URL: accounts, REFRESH_STATE_TABLE: "", REFRESH_STATE_PATH: join(dir, "state.sqlite") },
      stdio: ["ignore", "pipe", "pipe"],
    });
    let output = "";
    let errors = "";
    child.stdout.on("data", chunk => { output += chunk; });
    child.stderr.on("data", chunk => { errors += chunk; });
    child.on("error", reject);
    child.on("close", code => (code === 0 ? resolve(JSON.parse(output) as Freshness) : reject(new Error(errors))));
  });
  try {
    const first = await freshServer();
    assert.ok(first.kind === "fresh" && first.session.rt === "sar_refresh_1");
    const restarted = await freshServer();
    assert.equal(restarted.kind, "fresh", "the browser must not be signed out by the restart");
    assert.ok(restarted.kind === "fresh" && restarted.session.rt === "sar_refresh_1", "the restarted server knows the current tokens");
    assert.equal(state.ended, false, "Accounts never saw the used refresh token again");
    assert.equal(state.rotations, 1);
  } finally {
    await new Promise<void>(resolve => server.close(() => resolve()));
    await rm(dir, { recursive: true, force: true });
  }
});
