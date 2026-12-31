import type { ApiEnvelope } from "./tauri_types.js";

export const { invoke } = window.__TAURI__.core;

export async function apiBase(): Promise<string> {
  return invoke<string>("api_base");
}

// The local API is reachable by anything running on this machine, so it requires
// a token that only this window can obtain over Tauri IPC. Fetched once and reused.
let apiTokenPromise: Promise<string> | null = null;

export async function apiToken(): Promise<string> {
  if (!apiTokenPromise) {
    apiTokenPromise = invoke<string>("api_token").catch((err: unknown) => {
      // Allow a later call to retry rather than caching the failure.
      apiTokenPromise = null;
      throw err;
    });
  }
  return apiTokenPromise;
}

export async function api<T = unknown>(path: string, options: RequestInit = {}): Promise<T> {
  const [base, token] = await Promise.all([apiBase(), apiToken()]);
  const headers = new Headers({ "content-type": "application/json" });
  if (options.headers) {
    for (const [key, value] of new Headers(options.headers)) {
      headers.set(key, value);
    }
  }
  headers.set("Authorization", `Bearer ${token}`);
  const res = await fetch(`${base}${path}`, { ...options, headers });
  const body = (await res.json().catch(() => ({}))) as Partial<ApiEnvelope<T>>;
  if (!res.ok || (body.status && body.status.error_code)) {
    const msg = body.status?.message || `HTTP ${res.status}`;
    throw new Error(msg);
  }
  return body.data as T;
}
