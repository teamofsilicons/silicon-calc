/** One ephemeral Ting session, relayed through Calc's authenticated API. Every
 * ready/reconnect and hint reconciles saved imports; events carry no results. */
export function openImportNotifications(reconcile: () => void, create = (url: string) => new EventSource(url)): () => void {
  let stopped = false;
  let source: EventSource | null = null;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let failures = 0;
  let readyAt = 0;
  const connect = () => {
    if (stopped) return;
    readyAt = 0;
    const retry = () => {
      if (stopped) return;
      source?.close(); source = null;
      if (readyAt && Date.now() - readyAt >= 60_000) failures = 0;
      const delay = Math.min(30_000, 1000 * 2 ** Math.min(failures++, 5) * (0.8 + Math.random() * 0.4));
      timer = setTimeout(connect, delay);
    };
    try {
      const current = create("/api/v1/imports/events");
      source = current;
      current.addEventListener("ready", () => {
        if (stopped || source !== current) return;
        readyAt = Date.now(); reconcile();
      });
      current.addEventListener("import", () => {
        if (!stopped && source === current) reconcile();
      });
      current.onerror = () => { if (source === current) retry(); };
    } catch { retry(); }
  };
  connect();
  return () => {
    stopped = true;
    if (timer) clearTimeout(timer);
    source?.close(); source = null;
  };
}
