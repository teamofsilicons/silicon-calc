/**
 * Live streams and file uploads go from the browser straight to Calc's backend: this site's server would cut a long
 * stream and refuse a large body. The browser still never holds a token. It asks this site for a pass, which opens that
 * one stream or upload for a short time (docs/API.md, "Passes"). Everything else goes through /api (lib/client/api.ts).
 */
import { errorFromResponse, networkError } from "../errors";
import { api, queryString, type QueryValue } from "./api";
import { uploadRequest, type UploadProgress } from "./upload";

export const askPass = async (path: string): Promise<string> => (await api.post<{ pass: string }>(`${path}/pass`)).pass;

/** An address on the backend; the server names it on <html> (app/layout.tsx), so one build works for any company. */
export function backendUrl(path: string, query?: Record<string, QueryValue>): string {
  const backend = document.documentElement.dataset.backend;
  if (!backend) throw new Error("This page does not name Calc's backend (data-backend on <html>).");
  return `${backend}${path}${queryString(query)}`;
}

/** Opens a live stream; `query` is read once the pass is here, so it can name the newest version seen. */
export async function openStream(path: string, query?: () => Record<string, QueryValue>): Promise<EventSource> {
  const pass = await askPass(path);
  return new EventSource(backendUrl(path, { ...query?.(), pass }));
}

/** The passes of uploads under way, by the route whose parts they open. */
const passes = new Map<string, Promise<string>>();

/** Sends one part of a file to `${parts}/${part}`; a pass that ended is replaced once. */
export async function uploadPart<T>(parts: string, part: number, body: Blob, options: { signal?: AbortSignal; onProgress: (progress: UploadProgress) => void }): Promise<T> {
  const path = `${parts}/${part}`;
  for (let attempt = 0; ; attempt++) {
    let pass = passes.get(parts);
    if (!pass) passes.set(parts, pass = askPass(parts));
    let response: Response;
    try {
      const secret = await pass;
      response = await uploadRequest(backendUrl(path), body, { method: "POST", headers: { Accept: "application/json", "Content-Type": "application/octet-stream", "X-Calc-Pass": secret }, ...options })
        .catch(error => { throw networkError(error, "POST", path, "Calc's backend"); });
    } catch (error) {
      passes.delete(parts);
      throw error;
    }
    if (response.status === 401 && attempt === 0) { passes.delete(parts); continue; }
    const parsed: unknown = await response.json().catch(() => null);
    if (!response.ok) { passes.delete(parts); throw errorFromResponse(response, parsed, "POST", path); }
    return parsed as T;
  }
}

/** The upload is over: its pass is of no more use. */
export const forgetPass = (parts: string) => { passes.delete(parts); };
