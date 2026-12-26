/** lib/endpoints.ts is the only file of this site that spells out a Silicon address (docs, tests and comments aside). */
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import * as endpoints from "../lib/endpoints";

test("pages are at <app>, backends at backend.<app>, each with its own setting", () => {
  for (const { env, default: address } of Object.values(endpoints)) {
    const [, app, backend] = /^SILICON_([A-Z]+?)(_BACKEND)?_URL$/.exec(env) ?? assert.fail(env);
    assert.equal(address, `https://${backend ? "backend." : ""}${app!.toLowerCase()}.teamofsilicons.com`);
  }
});

test("no other file spells out a Silicon address", () => {
  const files = execFileSync("git", ["ls-files", "--cached", "--others", "--exclude-standard", "--", "app", "components", "lib", "public", "scripts", "styles", "*.ts", "*.mjs", "*.json", "Dockerfile"], { encoding: "utf8" })
    .split("\n")
    // components.json names the registry the design components are copied from: a tool reads it, the site never does.
    .filter(file => file && !/^(tests|e2e|mock)\//.test(file) && file !== "lib/endpoints.ts" && file !== "components.json");
  assert.ok(files.length > 100);
  const found = files.filter(file => {
    const text = readFileSync(file, "utf8").replace(/\/\*[\s\S]*?\*\//g, "").replace(/^\s*\/\/.*$/gm, "");
    return text.includes("teamofsilicons.com");
  });
  assert.deepEqual(found, []);
});
