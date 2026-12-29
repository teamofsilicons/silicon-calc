/**
 * /api/* → {SILICON_CALC_BACKEND_URL}/*: the API proxy. The browser calls this origin with its sealed session cookie; this handler
 * unseals it, refreshes the access token only when it has under 30 seconds left (the browser's session keeper and page
 * loads refresh well before that), and forwards the request to the app's service with `Authorization: Bearer`:
 *
 *   method, path and query exactly as sent (`/api/v1/items?q=x` → `{SILICON_CALC_BACKEND_URL}/v1/items?q=x`), the body streamed,
 *   and only the headers in lib/server/forward.ts (cookies and the browser's own Authorization never leave this site).
 *
 * The answer comes back streamed with its status and an allowlist of headers, marked private and no-store. A 401 from
 * the service means the sign-in is no longer accepted: the session cookie is cleared and the browser hears 401, so the
 * page sends the Carbon to sign in again. State-changing requests must come from this site's pages (Origin check).
 *
 * A browser with no session may still read a public sheet: those reads (lib/server/forward.ts `publicReadPath`) are
 * forwarded without a token, and the service decides.
 */
import { NextResponse, type NextRequest } from "next/server";
import { EnvError, serverEnv } from "@/lib/server/env";
import { forwardRequestHeaders, publicReadPath, relayResponseHeaders, upstreamPath } from "@/lib/server/forward";
import { freshSession } from "@/lib/server/fresh";
import { json, misconfigured } from "@/lib/server/responses";
import { clearSession, clientHeaders, errorBody, readSession, sameOriginProblem, writeSession } from "@/lib/server/session";

import { viewGrantCookie, viewGrantHeaders } from "@/lib/server/view-grants";

export const dynamic = "force-dynamic";

const PREFIX = "/api/";
/** On Vercel one request runs at most this many seconds (a literal: Next reads it when building). */
export const maxDuration = 300;
/** A slow report may take a while; nothing waits forever. Ending first lets this site answer in its own words. */
const UPSTREAM_TIMEOUT_MS = 290_000;

async function handle(request: NextRequest): Promise<NextResponse> {
  let env;
  try {
    env = serverEnv();
  } catch (error) {
    if (error instanceof EnvError) return misconfigured(error);
    throw error;
  }
  const method = request.method.toUpperCase();
  const rest = request.nextUrl.pathname.startsWith(PREFIX) ? request.nextUrl.pathname.slice(PREFIX.length) : "";
  const path = upstreamPath(rest);
  if (!path) return json(400, errorBody("invalid_path", `${method} /api/${rest} has an empty, dot or encoded-slash segment, so it is not forwarded.`, "Call /api/<the service's own path>, for example /api/v1/items."));
  const problem = sameOriginProblem(request);
  if (problem) return json(403, errorBody("cross_site_request", problem, "Use this site's own pages."));

  const state = await freshSession(readSession(request), "api", clientHeaders(request));
  const anonymous = state.kind === "signed_out" && publicReadPath(method, path);
  if (state.kind === "signed_out" && !anonymous) return json(401, errorBody("signed_out", state.message, "Sign in again."), state.clear ? clearSession : undefined);
  if (state.kind === "unavailable") return json(state.status, errorBody(state.code, state.message, "Wait a moment and try again."));
  const session = state.kind === "fresh" ? state.session : null;
  const rotated = state.kind === "fresh" && state.rotated;

  const hasBody = method !== "GET" && method !== "HEAD" && request.body !== null;
  const signal = AbortSignal.any([request.signal, AbortSignal.timeout(UPSTREAM_TIMEOUT_MS)]);
  const upstreamHeaders = forwardRequestHeaders(request.headers, session?.at ?? null, clientHeaders(request));
  for (const [name, value] of Object.entries(viewGrantHeaders(request.cookies))) upstreamHeaders.set(name, value);
  let upstream: Response;
  try {
    upstream = await fetch(`${env.backendUrl}/${path}${request.nextUrl.search}`, {
      method,
      headers: upstreamHeaders,
      body: hasBody ? request.body : undefined,
      // Streams the body through instead of buffering it (Node's fetch needs this for a stream body).
      ...(hasBody ? { duplex: "half" } : {}),
      redirect: "manual",
      cache: "no-store",
      signal,
    } as RequestInit);
  } catch (error) {
    const reason = error instanceof Error ? (error.cause instanceof Error ? error.cause.message : error.message) : String(error);
    return json(502, errorBody("service_unreachable", `This site could not reach its service for ${method} /${path}: ${reason}.`, "Wait a moment and try again."), response => {
      if (rotated && session) writeSession(response, session);
    });
  }

  if (upstream.status === 401) {
    // The service no longer accepts this sign-in (revoked, the account removed the app, or deleted): end it here too.
    const text = await upstream.text().catch(() => "");
    let body: unknown = null;
    try {
      body = JSON.parse(text);
    } catch {
      body = null;
    }
    const valid = !!body && typeof body === "object" && typeof (body as { error?: { code?: unknown } }).error?.code === "string";
    // Signed out and reading something that is not public: nothing to clear, the page offers to sign in.
    if (!session) return json(401, valid ? body : errorBody("signed_out", "Sign in to read this.", "Sign in, then open it again."));
    return json(401, valid ? body : errorBody("signed_out", "The service did not accept this sign-in.", "Sign in again."), clearSession);
  }

  const visit = /^v1\/sheets\/([a-z0-9]+)\/visits$/.exec(path);
  if (method === "POST" && visit && upstream.ok) {
    const body = await upstream.json() as { view_grant?: string };
    return json(200, { ok: true }, response => {
      if (body.view_grant && /^[a-f0-9]{64}$/.test(body.view_grant)) {
        const name = viewGrantCookie(visit[1]);
        const previous = request.cookies.getAll().filter(cookie => /^calc-view-[a-z0-9]+$/.test(cookie.name) && cookie.name !== name);
        for (const cookie of previous.slice(0, Math.max(0, previous.length - 19))) response.cookies.delete(cookie.name);
        response.cookies.set(name, body.view_grant, { httpOnly: true, secure: request.nextUrl.protocol === "https:", sameSite: "lax", path: "/", maxAge: 30 * 24 * 60 * 60 });
      }
      if (rotated && session) writeSession(response, session);
      if (state.kind === "signed_out" && state.clear) clearSession(response);
    });
  }

  const bodyless = method === "HEAD" || upstream.status === 204 || upstream.status === 205 || upstream.status === 304;
  const response = new NextResponse(bodyless ? null : upstream.body, { status: upstream.status, headers: relayResponseHeaders(upstream.headers) });
  if (rotated && session) writeSession(response, session);
  // A dead sign-in in the cookie is forgotten even when the read was public.
  if (state.kind === "signed_out" && state.clear) clearSession(response);
  return response;
}

export const GET = handle;
export const HEAD = handle;
export const POST = handle;
export const PUT = handle;
export const PATCH = handle;
export const DELETE = handle;
