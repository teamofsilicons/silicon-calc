import assert from "node:assert/strict";
import { test } from "node:test";
import { openImportNotifications } from "../lib/client/import-notifications";

class Source extends EventTarget {
  closed = false;
  onerror: (() => void) | null = null;
  close() { this.closed = true; }
}
test("ready and hints reconcile, while stopped or replaced sessions cannot refresh another account", t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const sockets: Source[] = [];
  let refreshes = 0;
  const stop = openImportNotifications(() => refreshes++, url => {
    assert.equal(url, "/api/v1/imports/events");
    const socket = new Source(); sockets.push(socket);
    return socket as unknown as EventSource;
  });
  sockets[0].dispatchEvent(new Event("ready"));
  sockets[0].dispatchEvent(new Event("import"));
  assert.equal(refreshes, 2);
  sockets[0].onerror!();
  assert.ok(sockets[0].closed);
  t.mock.timers.tick(1201);
  assert.equal(sockets.length, 2);
  sockets[0].dispatchEvent(new Event("import"));
  assert.equal(refreshes, 2);
  sockets[1].dispatchEvent(new Event("ready"));
  assert.equal(refreshes, 3);
  stop();
  sockets[1].dispatchEvent(new Event("import"));
  sockets[1].onerror!();
  t.mock.timers.tick(60_000);
  assert.equal(refreshes, 3);
  assert.equal(sockets.length, 2);
  assert.ok(sockets[1].closed);
});
