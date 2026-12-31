import type { BrowserCore, WorkspaceItem } from "./tauri_types.js";
import { api } from "./api.js";
import { $, el, getFieldVal, setFieldVal, setStatus } from "./dom.js";

let userSessionToken: string | null = null;

export async function refreshWorkspaces(): Promise<void> {
  const select = $<HTMLSelectElement>("#workspace-select");
  if (!select) return;
  try {
    const data = await api<{ workspaces?: WorkspaceItem[] }>("/api/v1/workspaces");
    const list = data?.workspaces || [];
    const current = select.value;
    select.textContent = "";
    for (const ws of list) {
      select.appendChild(el("option", { text: ws.name, attrs: { value: ws.id } }));
    }
    if (current && list.some((w) => w.id === current)) {
      select.value = current;
    }
  } catch (e: unknown) {
    setStatus(`Workspace refresh failed: ${String(e)}`);
  }
}

export function initWorkspaceControls(): void {
  $("#workspace-form")?.addEventListener("submit", async (e: Event) => {
    e.preventDefault();
    const input = $<HTMLInputElement>("#new-workspace");
    const name = input?.value.trim() ?? "";
    if (!name) return;
    try {
      const created = await api<{ id?: string }>("/api/v1/workspaces", {
        method: "POST",
        body: JSON.stringify({ name }),
      });
      if (input) input.value = "";
      await refreshWorkspaces();
      const select = $<HTMLSelectElement>("#workspace-select");
      if (created?.id && select) {
        select.value = created.id;
      }
      setStatus(`Created workspace ${name}`);
    } catch (err: unknown) {
      setStatus(`Create workspace failed: ${String(err)}`);
    }
  });
}

export async function refreshBrowserCores(): Promise<void> {
  const list = $("#browser-cores-list");
  if (!list) return;
  list.textContent = "";
  try {
    const data = await api<{ cores?: BrowserCore[] }>("/api/v1/browser_cores");
    const cores = data?.cores || [];
    const datalist = $("#browser-core-options");
    if (datalist) {
      datalist.textContent = "";
      for (const core of cores) {
        datalist.appendChild(el("option", { attrs: { value: core.id }, text: `${core.kind} (${core.source})` }));
      }
    }
    if (cores.length === 0) {
      list.appendChild(el("li", { className: "muted", text: "No browser cores found." }));
      return;
    }
    for (const core of cores) {
      const li = el("li");
      const row = el("div", { className: "actions" });
      row.append(
        el("strong", { text: core.id }),
        el("span", { className: "tag", text: `${core.kind} · ${core.source}` }),
        el("span", { className: "muted font-mono", text: core.path }),
      );
      if (core.source === "managed") {
        const delBtn = el("button", {
          className: "danger",
          text: "Delete",
          attrs: { type: "button", "aria-label": `Delete managed core ${core.id}` },
        });
        delBtn.addEventListener("click", async () => {
          try {
            await api(`/api/v1/delete_browser_core?id=${encodeURIComponent(core.id)}`, {
              method: "DELETE",
            });
            setStatus(`Deleted browser core ${core.id}`);
            void refreshBrowserCores();
          } catch (err: unknown) {
            setStatus(`Delete core failed: ${String(err)}`);
          }
        });
        row.appendChild(delBtn);
      }
      li.appendChild(row);
      list.appendChild(li);
    }
  } catch (err: unknown) {
    setStatus(`Browser cores refresh failed: ${String(err)}`);
  }
}

export function initBrowserCores(): void {
  $("#refresh-cores")?.addEventListener("click", () => void refreshBrowserCores());
  $("#load-core-form")?.addEventListener("submit", async (e: Event) => {
    e.preventDefault();
    const id = getFieldVal("#core-id").trim();
    const kind = getFieldVal("#core-kind");
    const path = getFieldVal("#core-path").trim();
    const url = getFieldVal("#core-url").trim();
    if (!id || (!path && !url)) {
      setStatus("Provide a core ID and either a local binary path or download URL");
      return;
    }
    try {
      await api("/api/v1/load_browser_core", {
        method: "POST",
        body: JSON.stringify({
          id,
          kind,
          path: path || undefined,
          url: url || undefined,
        }),
      });
      $<HTMLFormElement>("#load-core-form")?.reset();
      setStatus(`Loaded browser core ${id}`);
      void refreshBrowserCores();
    } catch (err: unknown) {
      setStatus(`Load browser core failed: ${String(err)}`);
    }
  });
}

export function initToolsAndSecurity(
  getSelectedIds: () => string[],
  onProfilesChange: () => Promise<void>,
): void {
  $("#run-script")?.addEventListener("click", async () => {
    const script = getFieldVal("#run-script-body").trim();
    const selectedIds = getSelectedIds();
    if (!script || selectedIds.length === 0) {
      setStatus("Enter a script and select at least one profile");
      return;
    }
    setStatus("Running script...");
    try {
      const data = await api("/api/v1/script_runner/start", {
        method: "POST",
        body: JSON.stringify({ profile_ids: selectedIds, script }),
      });
      const resEl = $("#run-script-result");
      if (resEl) resEl.textContent = JSON.stringify(data, null, 2);
      setStatus("Script run complete");
    } catch (err: unknown) {
      setStatus(`Script run failed: ${String(err)}`);
    }
  });

  $("#stop-script")?.addEventListener("click", async () => {
    setStatus("Stopping running scripts...");
    try {
      const data = await api<{ stopped?: boolean; cancelled_count?: number }>("/api/v1/script_runner/stop", {
        method: "POST",
        body: JSON.stringify({}),
      });
      const resEl = $("#run-script-result");
      if (resEl) resEl.textContent = JSON.stringify(data, null, 2);
      setStatus(data?.stopped ? `Stopped ${data.cancelled_count ?? 0} script task(s)` : "No active script runner tasks");
    } catch (err: unknown) {
      setStatus(`Stop script failed: ${String(err)}`);
    }
  });

  $("#import-profile")?.addEventListener("click", async () => {
    const raw = getFieldVal("#import-profile-json").trim();
    if (!raw) {
      setStatus("Paste profile JSON to import");
      return;
    }
    try {
      const data = await api<{ name?: string }>("/api/v1/profiles/import", { method: "POST", body: raw });
      setStatus(`Imported ${data?.name || "profile"}`);
      setFieldVal("#import-profile-json", "");
      void onProfilesChange();
    } catch (err: unknown) {
      setStatus(`Import failed: ${String(err)}`);
    }
  });

  $("#proxy-form")?.addEventListener("submit", async (e: Event) => {
    e.preventDefault();
    const payload = {
      type: getFieldVal("#proxy-type"),
      host: getFieldVal("#proxy-host").trim(),
      port: Number(getFieldVal("#proxy-port")),
      username: getFieldVal("#proxy-username") || undefined,
      password: getFieldVal("#proxy-password") || undefined,
    };
    setStatus("Validating proxy...");
    try {
      const data = await api("/api/v1/proxy/validate", { method: "POST", body: JSON.stringify(payload) });
      const resEl = $("#proxy-result");
      if (resEl) resEl.textContent = JSON.stringify(data, null, 2);
      setStatus("Proxy validation complete");
    } catch (err: unknown) {
      setStatus(`Proxy validation failed: ${String(err)}`);
    }
  });

  $("#export-cookies")?.addEventListener("click", async () => {
    const id = getFieldVal("#cookie-profile-id").trim();
    if (!id) {
      setStatus("Enter a profile ID to export cookies");
      return;
    }
    try {
      const data = await api("/api/v1/cookie_export", { method: "POST", body: JSON.stringify({ profile_id: id }) });
      const resEl = $("#cookie-result");
      if (resEl) resEl.textContent = JSON.stringify(data, null, 2);
      setStatus(`Exported cookies for ${id}`);
    } catch (err: unknown) {
      setStatus(`Cookie export failed: ${String(err)}`);
    }
  });

  $("#import-cookies")?.addEventListener("click", async () => {
    const id = getFieldVal("#cookie-profile-id").trim();
    const raw = getFieldVal("#import-cookies-json").trim();
    if (!id || !raw) {
      setStatus("Enter profile ID and cookies JSON");
      return;
    }
    let cookies: unknown;
    try {
      cookies = JSON.parse(raw);
    } catch (err: unknown) {
      setStatus(`Invalid cookies JSON: ${String(err)}`);
      return;
    }
    try {
      await api("/api/v1/cookie_import", { method: "POST", body: JSON.stringify({ profile_id: id, cookies }) });
      setStatus("Cookies imported");
      setFieldVal("#import-cookies-json", "");
    } catch (err: unknown) {
      setStatus(`Cookie import failed: ${String(err)}`);
    }
  });

  $("#export-bookmarks")?.addEventListener("click", async () => {
    const profileId = getFieldVal("#bookmark-profile-id").trim();
    try {
      const data = await api<{ bookmarks?: unknown[] }>("/api/v1/bookmarks/export", {
        method: "POST",
        body: JSON.stringify({ profile_id: profileId || undefined }),
      });
      const resEl = $("#bookmarks-result");
      if (resEl) resEl.textContent = JSON.stringify(data, null, 2);
      setStatus(`Exported ${data?.bookmarks?.length ?? 0} bookmark(s)`);
    } catch (err: unknown) {
      setStatus(`Bookmark export failed: ${String(err)}`);
    }
  });

  $("#import-bookmarks")?.addEventListener("click", async () => {
    const profileId = getFieldVal("#bookmark-profile-id").trim();
    const raw = getFieldVal("#import-bookmarks-json").trim();
    if (!raw) {
      setStatus("Paste bookmarks JSON to import");
      return;
    }
    let bookmarks: unknown;
    try {
      bookmarks = JSON.parse(raw);
    } catch (err: unknown) {
      setStatus(`Invalid bookmarks JSON: ${String(err)}`);
      return;
    }
    try {
      const data = await api<{ imported?: number }>("/api/v1/bookmarks/import", {
        method: "POST",
        body: JSON.stringify({ profile_id: profileId || undefined, bookmarks }),
      });
      const resEl = $("#bookmarks-result");
      if (resEl) resEl.textContent = JSON.stringify(data, null, 2);
      setFieldVal("#import-bookmarks-json", "");
      setStatus(`Imported ${data?.imported ?? 0} bookmark(s)`);
    } catch (err: unknown) {
      setStatus(`Bookmark import failed: ${String(err)}`);
    }
  });

  $("#auth-signin-form")?.addEventListener("submit", async (e: Event) => {
    e.preventDefault();
    const username = getFieldVal("#auth-username").trim();
    const password = getFieldVal("#auth-password");
    const totpCode = getFieldVal("#auth-totp").trim();
    try {
      const data = await api<{ token?: string; username: string; expires_in: number; totp_enabled?: boolean }>(
        "/api/v1/user/signin",
        {
          method: "POST",
          body: JSON.stringify({
            username,
            password,
            totp_code: totpCode || undefined,
          }),
        },
      );
      userSessionToken = data?.token || null;
      setFieldVal("#auth-password", "");
      setFieldVal("#auth-totp", "");
      const status = $("#auth-status");
      if (status) {
        status.textContent = `Signed in as ${data.username} (expires in ${data.expires_in}s, 2FA ${data.totp_enabled ? "enabled" : "off"})`;
      }
      setStatus(`Signed in locally as ${data.username}`);
    } catch (err: unknown) {
      setStatus(`Sign-in failed: ${String(err)}`);
    }
  });

  $("#auth-refresh-token")?.addEventListener("click", async () => {
    if (!userSessionToken) {
      setStatus("Sign in first before refreshing the local session token");
      return;
    }
    try {
      const data = await api<{ token?: string; username: string; expires_in: number }>(
        "/api/v1/user/refresh_token",
        {
          method: "POST",
          body: JSON.stringify({ token: userSessionToken }),
        },
      );
      userSessionToken = data?.token || null;
      const status = $("#auth-status");
      if (status) {
        status.textContent = `Refreshed session for ${data.username} (expires in ${data.expires_in}s)`;
      }
      setStatus("Session token refreshed");
    } catch (err: unknown) {
      setStatus(`Token refresh failed: ${String(err)}`);
    }
  });

  $("#twofa-setup-btn")?.addEventListener("click", async () => {
    try {
      const data = await api<{ secret: string; otpauth_uri: string }>("/api/v1/2fa/setup", {
        method: "POST",
        body: JSON.stringify({}),
      });
      const resEl = $("#twofa-setup-result");
      if (resEl) resEl.textContent = `Secret: ${data.secret}\nURI: ${data.otpauth_uri}`;
      setStatus("Two-factor secret generated; verify a code to enable 2FA");
    } catch (err: unknown) {
      setStatus(`2FA setup failed: ${String(err)}`);
    }
  });

  $("#twofa-enable-form")?.addEventListener("submit", async (e: Event) => {
    e.preventDefault();
    const code = getFieldVal("#twofa-enable-code").trim();
    if (!code) return;
    try {
      const data = await api<{ enabled?: boolean }>("/api/v1/2fa/enable", {
        method: "POST",
        body: JSON.stringify({ code }),
      });
      setFieldVal("#twofa-enable-code", "");
      if (data?.enabled) {
        setStatus("Two-factor authentication enabled");
      }
    } catch (err: unknown) {
      setStatus(`Enable 2FA failed: ${String(err)}`);
    }
  });
}
