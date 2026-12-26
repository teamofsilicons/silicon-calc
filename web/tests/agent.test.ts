/** The public files built from lib/app.config.ts: robots.txt, the sitemap and the llms.txt stub. */
import assert from "node:assert/strict";
import { test } from "node:test";
import { llmsTxt, robotsTxt, sitemapXml } from "../lib/agent/files";
import { markSvg } from "../lib/brand-svg";

const ORIGIN = "https://calc.example";

test("robots.txt opens the public pages and keeps the workspace, sign-in and the proxy out", () => {
  const text = robotsTxt(ORIGIN);
  assert.match(text, /^# https:\/\/calc\.example: Calc\./);
  for (const line of ["User-agent: ClaudeBot", "User-agent: *", "Allow: /", "Allow: /llms.txt", "Disallow: /api/", "Disallow: /auth/", "Disallow: /sign-in", "Disallow: /sheets", "Disallow: /shared", "Disallow: /trash", "Disallow: /folders", "Disallow: /s/", `Sitemap: ${ORIGIN}/sitemap.xml`]) {
    assert.ok(text.split("\n").includes(line), line);
  }
});

test("the sitemap lists the public pages with their date", () => {
  const xml = sitemapXml(ORIGIN, "2026-10-10");
  assert.match(xml, /^<\?xml version="1\.0" encoding="UTF-8"\?>/);
  assert.ok(xml.includes(`<url><loc>${ORIGIN}/</loc><lastmod>2026-10-10</lastmod></url>`));
  assert.ok(xml.includes(`<loc>${ORIGIN}/llms.txt</loc>`));
});

test("llms.txt says what the app is, how a Silicon installs it and signs in, and where the docs are", () => {
  const text = llmsTxt(ORIGIN, { docs: "https://developers.example/docs", store: "https://apps.example/apps/calc" });
  assert.match(text, /^# Calc\n\n> Spreadsheets for Carbons and Silicons\.\n/);
  assert.ok(text.includes("`silicon-apps install calc`"));
  assert.ok(text.includes("`silicon-accounts login --app calc -q | calc login --slt-stdin`"));
  assert.ok(text.includes("- [Docs](https://developers.example/docs)"));
  for (const word of ["AI agent", "human", "user account", "organization", " org ", "Honeycomb", "IAM"]) assert.ok(!text.includes(word), `never "${word}"`);
});

test("the mark retains the supplied spreadsheet artwork on its dark square", () => {
  const svg = markSvg();
  assert.match(svg, /^<svg xmlns="http:\/\/www\.w3\.org\/2000\/svg" viewBox="0 0 200 200"><rect width="200" height="200" fill="#181818"\/>/);
  assert.ok(svg.includes('stroke="#EDE8E0"'));
  assert.ok(svg.includes('<rect x="50" y="55" width="48" height="28" rx="2" fill="#EDE8E0"/>'));
  assert.ok(svg.includes('<rect x="101" y="55" width="48" height="28" rx="2" fill="#EDE8E0"/>'));
});
