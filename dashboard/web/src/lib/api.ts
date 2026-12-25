// The only place the web app talks to the dashboard server.
// The session is an HttpOnly cookie; the CSRF token lives in memory only.

export class ApiError extends Error {
  readonly status: number;
  readonly code: string;
  constructor(status: number, code: string, message: string) {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.code = code;
  }
}

let csrfToken: string | null = null;
export function setCsrfToken(token: string | null): void {
  csrfToken = token;
}

type Listener = (error: ApiError) => void;
let onAuthError: Listener | null = null;
/** Called on 401 and on 403 password-change-required, wherever they happen. */
export function setAuthErrorListener(listener: Listener | null): void {
  onAuthError = listener;
}

export interface RequestOptions {
  method?: "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
  body?: unknown;
  signal?: AbortSignal;
  /** Do not notify the auth listener on 401 (the session probe and login). */
  quiet?: boolean;
}

export async function api<T>(path: string, options: RequestOptions = {}): Promise<T> {
  const method = options.method ?? "GET";
  const headers: Record<string, string> = { Accept: "application/json" };
  if (options.body !== undefined) headers["Content-Type"] = "application/json";
  if (method !== "GET" && csrfToken) headers["X-CSRF-Token"] = csrfToken;
  let response: Response;
  try {
    response = await fetch(`/api${path}`, {
      method,
      headers,
      body: options.body === undefined ? undefined : JSON.stringify(options.body),
      credentials: "same-origin",
      signal: options.signal,
    });
  } catch (cause) {
    if (cause instanceof DOMException && cause.name === "AbortError") throw cause;
    throw new ApiError(0, "network", "The dashboard server could not be reached.");
  }
  if (response.status === 204) return undefined as T;
  let data: unknown = null;
  const text = await response.text();
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      data = null;
    }
  }
  if (!response.ok) {
    const err = (data as { error?: { code?: string; message?: string } } | null)?.error;
    const error = new ApiError(
      response.status,
      err?.code ?? `http-${response.status}`,
      err?.message ?? (response.statusText || `Request failed (${response.status})`),
    );
    if (!options.quiet && (error.status === 401 || error.code === "password-change-required")) {
      onAuthError?.(error);
    }
    throw error;
  }
  return data as T;
}

export const enc = encodeURIComponent;
