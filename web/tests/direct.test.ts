/** Streams and uploads go straight to the backend with a pass; the browser asks this site for the pass. */
import assert from "node:assert/strict";
import { afterEach, beforeEach, test } from "node:test";
import { openStream, uploadPart } from "../lib/client/direct";
import { publicReadPath } from "../lib/server/forward";
import { json, mockFetch } from "./env";

const BACKEND = "https://backend.calc.example";
const PARTS = "/v1/imports/job/chunks";
const globals = globalThis as unknown as Record<string, unknown>;
let sent: Array<{ url: string; pass: string | undefined }> = [];
let answers: number[] = [];
let restore: () => void = () => undefined;

class FakeUpload {
  upload = {};
  status = 0;
  responseText = "{}";
  onload = () => undefined;
  private url = "";
  private headers: Record<string, string> = {};
  open(_method: string, url: string) { this.url = url; }
  setRequestHeader(name: string, value: string) { this.headers[name] = value; }
  getAllResponseHeaders() { return "content-type: application/json"; }
  send() {
    assert.equal(this.headers.Authorization, undefined);
    sent.push({ url: this.url, pass: this.headers["X-Calc-Pass"] });
    this.status = answers.shift() ?? 200;
    queueMicrotask(() => this.onload());
  }
}

let asked: string[] = [];
beforeEach(() => {
  sent = []; answers = []; asked = [];
  globals.document = { documentElement: { dataset: { backend: BACKEND } } };
  globals.XMLHttpRequest = FakeUpload;
  globals.EventSource = class { constructor(readonly url: string) {} };
  restore = mockFetch(url => { asked.push(url); return json(200, { pass: `p${asked.length}` }); }).restore;
});
afterEach(() => { restore(); for (const name of ["document", "XMLHttpRequest", "EventSource"]) delete globals[name]; });

test("a stream asks for its pass, then opens on the backend from the newest version", async () => {
  let version = 4;
  const opening = openStream("/v1/sheets/a/events", () => ({ since: version }));
  version = 5;
  assert.equal((await opening).url, `${BACKEND}/v1/sheets/a/events?since=5&pass=p1`);
  assert.deepEqual(asked, ["/api/v1/sheets/a/events/pass"]);
});

test("the parts of an upload share a pass, and one that ended is replaced once", async () => {
  const send = (part: number) => uploadPart(PARTS, part, new Blob(["x"]), { onProgress: () => undefined });
  await send(0);
  answers = [401, 200];
  await send(1);
  assert.deepEqual(sent, [{ url: `${BACKEND}${PARTS}/0`, pass: "p1" }, { url: `${BACKEND}${PARTS}/1`, pass: "p1" }, { url: `${BACKEND}${PARTS}/1`, pass: "p2" }]);
  answers = [401, 401];
  await assert.rejects(send(2), { status: 401 });
  assert.equal(sent.length, 5, "no loop");
});

test("a visitor of a public sheet may ask for its stream's pass, and for no other", () => {
  assert.ok(publicReadPath("POST", "v1/sheets/a/events/pass"));
  assert.ok(publicReadPath("POST", "v1/sheets/a/copies/b/events/pass"));
  assert.ok(!publicReadPath("POST", "v1/imports/events/pass"));
  assert.ok(!publicReadPath("POST", "v1/imports/a/chunks/pass"));
  assert.ok(!publicReadPath("GET", "v1/sheets/a/events"), "streams never go through this site");
});
