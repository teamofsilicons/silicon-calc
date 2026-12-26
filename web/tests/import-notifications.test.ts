import assert from "node:assert/strict";
import { test } from "node:test";
import { openImportNotifications } from "../lib/client/import-notifications";

class Source extends EventTarget {
  closed = false;
  onerror: (() => void) | null = null;
  close() { this.closed = true; }
}
test("ready and hints reconcile, while stopped or replaced sessions cannot refresh another account", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const sockets: Source[] = [];
  let refreshes = 0;
  const opened = () => new Promise<void>(resolve => setImmediate(resolve));
  const stop = openImportNotifications(() => refreshes++, async () => {
    const socket = new Source(); sockets.push(socket);
    return socket as unknown as EventSource;
  });
  await opened();
  sockets[0].dispatchEvent(new Event("ready"));
  sockets[0].dispatchEvent(new Event("import"));
  assert.equal(refreshes, 2);
  sockets[0].onerror!();
  assert.ok(sockets[0].closed);
  t.mock.timers.tick(1201);
  await opened();
  assert.equal(sockets.length, 2);
  sockets[0].dispatchEvent(new Event("import"));
  assert.equal(refreshes, 2);
  sockets[1].dispatchEvent(new Event("ready"));
  assert.equal(refreshes, 3);
  stop();
  sockets[1].dispatchEvent(new Event("import"));
  sockets[1].onerror!();
  t.mock.timers.tick(60_000);
  await opened();
  assert.equal(refreshes, 3);
  assert.equal(sockets.length, 2);
  assert.ok(sockets[1].closed);
});
