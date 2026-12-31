import type {
  FingerprintConfig,
  FolderItem,
  Profile,
  RandomizeResult,
  SessionInfo,
  StorageStatus,
  TagItem,
} from "./tauri_types.js";
import { api, apiBase, invoke } from "./api.js";
import { $, el, getFieldVal, setFieldVal, setStatus } from "./dom.js";
import { buildFingerprint, fillFingerprint, fillFlagSelects } from "./fingerprint.js";
import { initLoginOrchestrator, personaCount } from "./orchestrator.js";
import {
  activateDialogTab,
  closeMobileMenu,
  initProfileDialogTabs,
  initShellChrome,
  setActiveView,
} from "./shell.js";
import {
  initBrowserCores,
  initToolsAndSecurity,
  initWorkspaceControls,
  refreshBrowserCores,
  refreshWorkspaces,
} from "./tools.js";

let profiles: Profile[] = [];
let activeSessions: SessionInfo[] = [];
let tags: TagItem[] = [];
let folders: FolderItem[] = [];
const selectedProfileIds = new Set<string>();
let lastDialogTrigger: HTMLElement | null = null;
let lastConfirmTrigger: HTMLElement | null = null;
// The fingerprint of the profile open in the dialog. The form shows only some of
// its fields; the rest are kept when the profile is saved.
let editingFingerprint: FingerprintConfig | undefined;
// Set when the profile store could not be opened: an empty list then means
// "locked", not "no profiles".
let storageLocked = false;

function folderName(id?: string): string {
  const folder = folders.find((f) => f.id === id);
  return folder ? folder.name : "Default";
}

function tagById(id: string): TagItem | undefined {
  return tags.find((t) => t.id === id || t.name === id);
}

function hasActiveFilters(): boolean {
  return Boolean(
    $<HTMLInputElement>("#profile-search")?.value.trim() ||
    $<HTMLSelectElement>("#folder-filter")?.value ||
    $<HTMLSelectElement>("#tag-filter")?.value,
  );
}

function resetFilters(): void {
  const search = $<HTMLInputElement>("#profile-search");
  const folderFilter = $<HTMLSelectElement>("#folder-filter");
  const tagFilter = $<HTMLSelectElement>("#tag-filter");
  if (search) search.value = "";
  if (folderFilter) folderFilter.value = "";
  if (tagFilter) tagFilter.value = "";
  renderSidebarFolders();
  renderProfiles();
}

function updateNavCounts(): void {
  const profileCount = $("#nav-count-profiles");
  if (profileCount) profileCount.textContent = String(profiles.length);
  const sessionCount = $("#nav-count-sessions");
  if (sessionCount) sessionCount.textContent = String(activeSessions.length);
  const personasBadge = $("#nav-count-personas");
  if (personasBadge) personasBadge.textContent = String(personaCount());
}

function isProfileRunning(p: Profile): boolean {
  return activeSessions.some(
    (s) => (s.profile_id && s.profile_id === p.id) || s.profile_name === p.name,
  );
}

function redactProxyHost(proxy?: string): string {
  if (!proxy) return "";
  try {
    const parsed = new URL(proxy);
    return parsed.host || proxy;
  } catch {
    return proxy.replace(/^[^@]+@/, "");
  }
}

function updateBulkActions(visible: Profile[] = profiles.filter(passesFilters)): void {
  const bulkBar = $("#bulk-actions");
  const bulkCount = $("#bulk-count");
  const selectAll = $<HTMLInputElement>("#select-all-profiles");
  const count = selectedProfileIds.size;

  if (bulkBar) bulkBar.hidden = count === 0;
  if (bulkCount) bulkCount.textContent = `${count} selected`;

  if (selectAll) {
    const visibleIds = visible.map((p) => p.id);
    const selectedVisible = visibleIds.filter((id) => selectedProfileIds.has(id)).length;
    selectAll.disabled = visibleIds.length === 0;
    selectAll.checked = visibleIds.length > 0 && selectedVisible === visibleIds.length;
    selectAll.indeterminate = selectedVisible > 0 && selectedVisible < visibleIds.length;
  }
}

function passesFilters(p: Profile): boolean {
  const query = ($<HTMLInputElement>("#profile-search")?.value ?? "").trim().toLowerCase();
  const folderId = $<HTMLSelectElement>("#folder-filter")?.value ?? "";
  const tagId = $<HTMLSelectElement>("#tag-filter")?.value ?? "";
  if (query) {
    const tagNames = (p.tags || [])
      .map((id) => tagById(id)?.name || "")
      .join(" ")
      .toLowerCase();
    const proxyText = (p.proxy || "").toLowerCase();
    const urlText = (p.container_url || "").toLowerCase();
    if (
      !p.name.toLowerCase().includes(query) &&
      !urlText.includes(query) &&
      !proxyText.includes(query) &&
      !tagNames.includes(query)
    ) {
      return false;
    }
  }
  if (folderId && p.folder_id !== folderId) return false;
  if (tagId && !(p.tags || []).includes(tagId)) return false;
  return true;
}

function renderProfiles(): void {
  const validIds = new Set(profiles.map((p) => p.id));
  for (const id of [...selectedProfileIds]) {
    if (!validIds.has(id)) selectedProfileIds.delete(id);
  }

  const list = $("#profile-list");
  if (!list) return;
  list.textContent = "";
  const visible = profiles.filter(passesFilters);
  const filtered = hasActiveFilters();

  const summary = $("#profiles-summary");
  if (summary) {
    if (profiles.length === 0) {
      summary.textContent = "";
    } else if (filtered) {
      summary.textContent = `${visible.length} of ${profiles.length} shown`;
    } else {
      summary.textContent = `${profiles.length} ${profiles.length === 1 ? "profile" : "profiles"}`;
    }
  }

  const resetBtn = $<HTMLButtonElement>("#reset-filters");
  if (resetBtn) resetBtn.hidden = !filtered;

  const tableShell = $("#profile-table-shell");
  if (tableShell) tableShell.hidden = visible.length === 0;

  const emptyBox = $("#profiles-empty");
  if (emptyBox) {
    const showEmpty = visible.length === 0 && !storageLocked;
    emptyBox.hidden = !showEmpty;
    if (showEmpty) {
      const emptyTitle = $("#profiles-empty-title");
      const emptyDesc = $("#profiles-empty-desc");
      const emptyCreate = $<HTMLButtonElement>("#empty-create-btn");
      const emptyReset = $<HTMLButtonElement>("#empty-reset-btn");
      if (filtered && profiles.length > 0) {
        if (emptyTitle) emptyTitle.textContent = "No matching profiles.";
        if (emptyDesc) emptyDesc.textContent = "Adjust or reset your search and filters to see profiles.";
        if (emptyCreate) emptyCreate.hidden = true;
        if (emptyReset) emptyReset.hidden = false;
      } else {
        if (emptyTitle) emptyTitle.textContent = "No profiles in this workspace.";
        if (emptyDesc) emptyDesc.textContent = "Create a profile to launch an isolated browser session.";
        if (emptyCreate) emptyCreate.hidden = false;
        if (emptyReset) emptyReset.hidden = true;
      }
    }
  }

  for (const p of visible) {
    const card = el("li", { className: "profile-card" });

    const checkCol = el("div", { className: "profile-col-check" });
    const checkbox = el("input", { className: "select-profile", attrs: { type: "checkbox" } });
    checkbox.checked = selectedProfileIds.has(p.id);
    checkbox.setAttribute("aria-label", `Select profile ${p.name}`);
    checkbox.addEventListener("change", () => {
      if (checkbox.checked) selectedProfileIds.add(p.id);
      else selectedProfileIds.delete(p.id);
      updateBulkActions(visible);
    });
    checkCol.appendChild(checkbox);

    const nameCol = el("div", { className: "profile-col-name" });
    const nameRow = el("div", { className: "profile-name-row" });
    nameRow.appendChild(el("strong", { className: "profile-name-text", text: p.name }));
    const running = isProfileRunning(p);
    nameRow.appendChild(
      el("span", {
        className: `status-pill ${running ? "status-pill-running" : "status-pill-stopped"}`,
        text: running ? "Running" : "Stopped",
      }),
    );
    const metaParts = [folderName(p.folder_id)];
    if (p.proxy) metaParts.push(`Proxy: ${redactProxyHost(p.proxy)}`);
    nameCol.append(nameRow, el("div", { className: "profile-folder-meta", text: metaParts.join(" · ") }));

    const engineCol = el("div", { className: "profile-col-engine" });
    const engineBadges = el("div", { className: "profile-engine-badges" });
    engineBadges.appendChild(el("span", { className: "tag tag-engine", text: p.browser || "Chrome" }));
    engineBadges.appendChild(
      el("span", {
        className: "tag",
        text: p.engine === "PureCdp" ? "Pure CDP" : p.mode || "WebDriver",
      }),
    );
    const where = p.engine === "PureCdp" ? "Chrome on this computer" : (p.container_url || "");
    engineCol.append(
      engineBadges,
      el("div", { className: "profile-target-text font-mono", text: where, attrs: { title: where } }),
    );

    const tagsCol = el("div", { className: "profile-col-tags" });
    if (p.headless) tagsCol.appendChild(el("span", { className: "tag", text: "headless" }));
    if (p.external_profile) tagsCol.appendChild(el("span", { className: "tag external", text: "external" }));
    if (p.fingerprint) tagsCol.appendChild(el("span", { className: "tag external", text: "masked" }));
    if (p.latitude != null && p.longitude != null) {
      tagsCol.appendChild(el("span", { className: "tag", text: `${p.latitude.toFixed(2)}, ${p.longitude.toFixed(2)}` }));
    }
    for (const tagId of p.tags || []) {
      const tag = tagById(tagId);
      if (tag) tagsCol.appendChild(el("span", { className: "tag", text: tag.name }));
    }

    const actionsCol = el("div", { className: "profile-col-actions" });
    const launchRow = el("div", { className: "profile-launch-row" });
    const urlInput = el("input", {
      className: "profile-url-input",
      attrs: { type: "url", placeholder: "Start URL (optional)", "aria-label": `Start URL for ${p.name}` },
    });
    const launchBtn = el("button", { className: "primary", text: "Launch", attrs: { type: "button" } });
    launchBtn.addEventListener("click", async () => {
      launchBtn.disabled = true;
      launchBtn.textContent = "Starting...";
      setStatus(`Launching ${p.name}...`);
      try {
        const info = await invoke<SessionInfo>("launch_profile", { id: p.id, startUrl: urlInput.value || undefined });
        setStatus(`Launched ${info.profile_name} -> ${info.session_id}`);
        await refreshSessions();
      } catch (e: unknown) {
        setStatus(`Launch failed: ${String(e)}`);
      } finally {
        launchBtn.disabled = false;
        launchBtn.textContent = "Launch";
      }
    });
    const windowBtn = el("button", {
      className: "secondary",
      text: "Open in app",
      attrs: { type: "button", "aria-label": `Open ${p.name} in a window of this app` },
    });
    windowBtn.addEventListener("click", async () => {
      windowBtn.disabled = true;
      windowBtn.textContent = "Opening...";
      try {
        await invoke("open_profile_window", { id: p.id, url: urlInput.value || undefined });
        setStatus(`Opened ${p.name} in an app window`);
      } catch (e: unknown) {
        setStatus(`Open in app failed: ${String(e)}`);
      } finally {
        windowBtn.disabled = false;
        windowBtn.textContent = "Open in app";
      }
    });
    launchRow.append(urlInput, launchBtn, windowBtn);

    const manageRow = el("div", { className: "profile-manage-row" });
    const editBtn = el("button", { className: "secondary", text: "Edit", attrs: { type: "button" } });
    editBtn.addEventListener("click", () => openProfileDialog(p));
    const cloneBtn = el("button", { className: "secondary", text: "Clone", attrs: { type: "button" } });
    cloneBtn.addEventListener("click", () => void cloneProfile(p));
    const randomizeBtn = el("button", {
      className: "secondary",
      text: "Randomize",
      attrs: { type: "button", "aria-label": `Give ${p.name} a random identity` },
    });
    randomizeBtn.addEventListener("click", () => void randomizeProfile(p));
    const exportBtn = el("button", { className: "secondary", text: "Export", attrs: { type: "button" } });
    exportBtn.addEventListener("click", () => void exportProfile(p));
    const deleteBtn = el("button", { className: "danger", text: "Delete", attrs: { type: "button" } });
    deleteBtn.addEventListener("click", () => confirmDeleteProfile(p));
    manageRow.append(editBtn, cloneBtn, randomizeBtn, exportBtn, deleteBtn);

    actionsCol.append(launchRow, manageRow);
    card.append(checkCol, nameCol, engineCol, tagsCol, actionsCol);
    list.appendChild(card);
  }

  updateBulkActions(visible);
  updateNavCounts();
}

async function refreshProfiles(): Promise<void> {
  const loadingEl = $("#profiles-loading");
  const errorEl = $("#profiles-error");
  const errorText = $("#profiles-error-text");
  const refreshBtn = $<HTMLButtonElement>("#refresh-profiles");

  if (errorEl) errorEl.hidden = true;
  if (loadingEl && profiles.length === 0) loadingEl.hidden = false;
  if (refreshBtn) {
    refreshBtn.disabled = true;
    refreshBtn.textContent = "Refreshing...";
  }

  try {
    profiles = await invoke<Profile[]>("list_profiles");
    renderSidebarFolders();
    renderProfiles();
  } catch (e: unknown) {
    const msg = `Profile refresh failed: ${String(e)}`;
    setStatus(msg);
    if (errorEl && errorText) {
      errorText.textContent = msg;
      errorEl.hidden = false;
    }
  } finally {
    if (loadingEl) loadingEl.hidden = true;
    if (refreshBtn) {
      refreshBtn.disabled = false;
      refreshBtn.textContent = "Refresh";
    }
  }
}

async function refreshSessions(): Promise<void> {
  const list = $("#session-list");
  if (!list) return;
  list.textContent = "";
  let sessions: SessionInfo[] = [];
  try {
    sessions = await invoke<SessionInfo[]>("list_sessions");
  } catch (e: unknown) {
    setStatus(`Session refresh failed: ${String(e)}`);
  }
  activeSessions = sessions;
  const emptyEl = $("#sessions-empty");
  if (emptyEl) emptyEl.hidden = sessions.length > 0;
  updateNavCounts();
  renderProfiles();

  for (const s of sessions) {
    const li = el("li");
    const head = el("div", { className: "actions" });
    head.append(el("strong", { text: s.profile_name }));
    head.append(el("span", { className: "status-pill status-pill-running", text: "Running" }));
    head.append(el("span", { className: "muted font-mono", text: s.engine === "PureCdp" ? "Pure CDP" : s.container_url }));
    li.appendChild(head);

    const navRow = el("div", { className: "actions" });
    const navInput = el("input", { attrs: { type: "url", placeholder: "Navigate to URL", "aria-label": `Navigate session for ${s.profile_name}` } });
    const navBtn = el("button", { className: "primary", text: "Go", attrs: { type: "button" } });
    navBtn.addEventListener("click", async () => {
      if (!navInput.value) return;
      navBtn.disabled = true;
      setStatus("Navigating...");
      try {
        await invoke("navigate_session", { sessionId: s.session_id, url: navInput.value });
        setStatus("Navigation complete");
      } catch (e: unknown) {
        setStatus(`Navigation failed: ${String(e)}`);
      } finally {
        navBtn.disabled = false;
      }
    });
    const shotBtn = el("button", { className: "secondary", text: "Screenshot", attrs: { type: "button" } });
    shotBtn.addEventListener("click", async () => {
      shotBtn.disabled = true;
      setStatus("Taking screenshot...");
      try {
        const path = await invoke<string>("take_screenshot", { sessionId: s.session_id });
        setStatus(`Screenshot saved: ${path}`);
      } catch (e: unknown) {
        setStatus(`Screenshot failed: ${String(e)}`);
      } finally {
        shotBtn.disabled = false;
      }
    });
    navRow.append(navInput, navBtn, shotBtn);
    li.appendChild(navRow);

    const geoRow = el("div", { className: "actions" });
    const lat = el("input", { attrs: { type: "number", step: "any", placeholder: "Lat", "aria-label": "Latitude" } });
    const lon = el("input", { attrs: { type: "number", step: "any", placeholder: "Lon", "aria-label": "Longitude" } });
    const acc = el("input", { attrs: { type: "number", step: "any", placeholder: "Accuracy m", "aria-label": "Accuracy in meters" } });
    const geoBtn = el("button", { className: "secondary", text: "Set geolocation", attrs: { type: "button" } });
    geoBtn.addEventListener("click", async () => {
      const latNum = Number(lat.value);
      const lonNum = Number(lon.value);
      if (Number.isNaN(latNum) || Number.isNaN(lonNum)) {
        setStatus("Enter a valid latitude and longitude");
        return;
      }
      try {
        await invoke("set_session_geolocation", {
          sessionId: s.session_id,
          latitude: latNum,
          longitude: lonNum,
          accuracy: acc.value ? Number(acc.value) : undefined,
        });
        setStatus("Geolocation updated");
      } catch (e: unknown) {
        setStatus(`Geolocation failed: ${String(e)}`);
      }
    });
    const closeBtn = el("button", { className: "danger", text: "Close session", attrs: { type: "button" } });
    closeBtn.addEventListener("click", async () => {
      closeBtn.disabled = true;
      try {
        await invoke("close_session", { sessionId: s.session_id });
        await refreshSessions();
      } catch (e: unknown) {
        setStatus(`Close session failed: ${String(e)}`);
        closeBtn.disabled = false;
      }
    });
    geoRow.append(lat, lon, acc, geoBtn, closeBtn);
    li.appendChild(geoRow);
    list.appendChild(li);
  }
}

function renderSidebarFolders(): void {
  const list = $("#sidebar-folders");
  if (!list) return;
  list.textContent = "";

  const currentFolder = $<HTMLSelectElement>("#folder-filter")?.value || "";
  const makeFolderItem = (id: string, label: string, count: number): HTMLLIElement => {
    const li = el("li");
    const isActive = currentFolder === id;
    const btn = el("button", {
      className: `nav-item${isActive ? " is-active" : ""}`,
      attrs: {
        type: "button",
        title: label,
        "aria-label": `${label} (${count})`,
      },
    });
    if (isActive) btn.setAttribute("aria-current", "true");
    btn.append(
      el("span", { className: "nav-label", text: label }),
      el("span", { className: "nav-count", text: String(count) }),
    );
    btn.addEventListener("click", () => {
      const folderFilter = $<HTMLSelectElement>("#folder-filter");
      if (folderFilter) folderFilter.value = id;
      setActiveView("all");
      renderSidebarFolders();
      renderProfiles();
      closeMobileMenu(false);
    });
    li.appendChild(btn);
    return li;
  };

  list.appendChild(makeFolderItem("", "All folders", profiles.length));
  for (const f of folders) {
    const count = profiles.filter((p) => p.folder_id === f.id).length;
    list.appendChild(makeFolderItem(f.id, f.name, count));
  }
}

function renderOrgLists(): void {
  const folderList = $("#folder-list");
  if (folderList) {
    folderList.textContent = "";
    for (const f of folders) {
      const li = el("li");
      li.appendChild(el("span", { text: f.name }));
      const rename = el("button", { className: "chip-btn", text: "Rename", attrs: { type: "button", "aria-label": `Rename folder ${f.name}` } });
      rename.addEventListener("click", async () => {
        const name = prompt(`Rename folder "${f.name}"`, f.name);
        if (!name || name === f.name) return;
        try {
          await api(`/api/v1/folders/${f.id}`, { method: "POST", body: JSON.stringify({ name }) });
          void refreshOrg();
        } catch (e: unknown) {
          setStatus(`Rename failed: ${String(e)}`);
        }
      });
      const del = el("button", { className: "chip-btn", text: "Delete", attrs: { type: "button", "aria-label": `Delete folder ${f.name}` } });
      del.addEventListener("click", async () => {
        try {
          await api(`/api/v1/folders/${f.id}`, { method: "DELETE" });
          void refreshOrg();
        } catch (e: unknown) {
          setStatus(`Delete failed: ${String(e)}`);
        }
      });
      li.append(rename, del);
      folderList.appendChild(li);
    }
  }

  const tagList = $("#tag-list");
  if (tagList) {
    tagList.textContent = "";
    for (const t of tags) {
      const li = el("li");
      li.appendChild(el("span", { text: t.name }));
      const swatch = el("span", { attrs: { "aria-hidden": "true" } });
      swatch.style.cssText = `display:inline-block;width:0.8em;height:0.8em;border-radius:50%;background:${t.color}`;
      li.appendChild(swatch);
      const rename = el("button", { className: "chip-btn", text: "Rename", attrs: { type: "button", "aria-label": `Rename tag ${t.name}` } });
      rename.addEventListener("click", async () => {
        const name = prompt(`Rename tag "${t.name}"`, t.name);
        if (!name || name === t.name) return;
        try {
          await api(`/api/v1/tags/${t.id}`, { method: "POST", body: JSON.stringify({ name }) });
          void refreshOrg();
        } catch (e: unknown) {
          setStatus(`Rename failed: ${String(e)}`);
        }
      });
      const del = el("button", { className: "chip-btn", text: "Delete", attrs: { type: "button", "aria-label": `Delete tag ${t.name}` } });
      del.addEventListener("click", async () => {
        try {
          await api(`/api/v1/tags/${t.id}`, { method: "DELETE" });
          void refreshOrg();
        } catch (e: unknown) {
          setStatus(`Delete failed: ${String(e)}`);
        }
      });
      li.append(rename, del);
      tagList.appendChild(li);
    }
  }

  const folderFilter = $<HTMLSelectElement>("#folder-filter");
  if (folderFilter) {
    const prevFolder = folderFilter.value;
    folderFilter.textContent = "";
    folderFilter.appendChild(el("option", { text: "All folders", attrs: { value: "" } }));
    for (const f of folders) {
      folderFilter.appendChild(el("option", { text: f.name, attrs: { value: f.id } }));
    }
    if (prevFolder && folders.some((f) => f.id === prevFolder)) {
      folderFilter.value = prevFolder;
    }
  }

  const tagFilter = $<HTMLSelectElement>("#tag-filter");
  if (tagFilter) {
    const prevTag = tagFilter.value;
    tagFilter.textContent = "";
    tagFilter.appendChild(el("option", { text: "All tags", attrs: { value: "" } }));
    for (const t of tags) {
      tagFilter.appendChild(el("option", { text: t.name, attrs: { value: t.id } }));
    }
    if (prevTag && tags.some((t) => t.id === prevTag)) {
      tagFilter.value = prevTag;
    }
  }

  renderSidebarFolders();
}

async function refreshOrg(): Promise<void> {
  try {
    const [tagData, folderData] = await Promise.all([
      api<TagItem[]>("/api/v1/tags"),
      api<FolderItem[]>("/api/v1/folders"),
    ]);
    tags = tagData || [];
    folders = folderData || [];
    renderOrgLists();
    renderProfiles();
  } catch (e: unknown) {
    setStatus(`Refresh failed: ${String(e)}`);
  }
}

const profileDialog = $<HTMLDialogElement>("#profile-dialog");

function fillDialogTags(selected: string[]): void {
  const wrap = $("#profile-tags");
  if (!wrap) return;
  wrap.textContent = "";
  for (const t of tags) {
    const label = el("label");
    const box = el("input", { attrs: { type: "checkbox", value: t.id } });
    box.checked = selected.includes(t.id);
    label.append(box, document.createTextNode(t.name));
    wrap.appendChild(label);
  }
}

function fillDialogFolders(current?: string): void {
  const sel = $<HTMLSelectElement>("#profile-folder");
  if (!sel) return;
  sel.textContent = "";
  sel.appendChild(el("option", { text: "Default", attrs: { value: "default" } }));
  for (const f of folders) {
    sel.appendChild(el("option", { text: f.name, attrs: { value: f.id } }));
  }
  sel.value = current || "default";
}

function openProfileDialog(profile: Profile | null): void {
  lastDialogTrigger = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  activateDialogTab("#tab-overview");
  const isEdit = Boolean(profile);
  const title = $("#profile-dialog-title");
  if (title) title.textContent = isEdit && profile ? `Edit ${profile.name}` : "New profile";
  setFieldVal("#profile-id", isEdit && profile ? profile.id : "");
  setFieldVal("#profile-name", isEdit && profile ? profile.name : "");
  setFieldVal("#profile-engine", isEdit && profile ? profile.engine || "WebDriver" : "WebDriver");
  setFieldVal("#container-url", isEdit && profile ? profile.container_url : "");
  syncEngineFields();
  setFieldVal("#profile-browser", isEdit && profile ? profile.browser || "Chrome" : "Chrome");
  setFieldVal("#browser-core-id", isEdit && profile ? profile.browser_core_id || "" : "");
  setFieldVal("#executable-path", isEdit && profile ? profile.executable_path || "" : "");
  setFieldVal("#profile-mode", isEdit && profile ? profile.mode || "WebDriver" : "WebDriver");
  setFieldVal("#user-agent", isEdit && profile ? profile.user_agent || "" : "");
  setFieldVal("#proxy", isEdit && profile ? profile.proxy || "" : "");
  setFieldVal("#locale", isEdit && profile ? profile.locale || "" : "");
  setFieldVal("#latitude", isEdit && profile?.latitude != null ? profile.latitude : "");
  setFieldVal("#longitude", isEdit && profile?.longitude != null ? profile.longitude : "");
  setFieldVal("#accuracy", isEdit && profile?.accuracy != null ? profile.accuracy : "");
  setFieldVal("#user-data-dir", isEdit && profile ? profile.user_data_dir || "" : "");
  setFieldVal(
    "#referrer-rules",
    isEdit && profile && Array.isArray(profile.referrer_rules) && profile.referrer_rules.length > 0
      ? JSON.stringify(profile.referrer_rules, null, 2)
      : "",
  );
  const headless = $<HTMLInputElement>("#headless");
  if (headless) headless.checked = isEdit && profile ? Boolean(profile.headless) : false;
  fillDialogFolders(isEdit && profile ? profile.folder_id : "default");
  fillDialogTags(isEdit && profile ? profile.tags || [] : []);
  editingFingerprint =
    isEdit && profile?.fingerprint && typeof profile.fingerprint === "object" && !Array.isArray(profile.fingerprint)
      ? (profile.fingerprint as FingerprintConfig)
      : undefined;
  fillFingerprint(editingFingerprint);
  profileDialog?.showModal();
}

// A Pure CDP profile launches a Chromium browser directly, so only the fields
// that describe a WebDriver server are disabled for it.
function syncEngineFields(): void {
  const webdriver = getFieldVal("#profile-engine") === "WebDriver";
  const urlInput = $<HTMLInputElement>("#container-url");
  const modeSelect = $<HTMLSelectElement>("#profile-mode");
  if (urlInput) {
    urlInput.required = webdriver;
    urlInput.disabled = !webdriver;
  }
  if (modeSelect) modeSelect.disabled = !webdriver;
}

async function submitProfileDialog(e: Event): Promise<void> {
  e.preventDefault();
  const parseNum = (id: string): number | undefined => {
    const v = getFieldVal(id).trim();
    return v ? Number(v) : undefined;
  };
  const selectedTags = [...document.querySelectorAll<HTMLInputElement>("#profile-tags input:checked")].map((i) => i.value);
  const id = getFieldVal("#profile-id");
  const browserCoreId = getFieldVal("#browser-core-id").trim();
  const executablePath = getFieldVal("#executable-path").trim();
  const userDataDir = getFieldVal("#user-data-dir").trim();
  const rulesRaw = getFieldVal("#referrer-rules").trim();
  let referrerRules: unknown[] | undefined;
  if (rulesRaw) {
    try {
      const parsed: unknown = JSON.parse(rulesRaw);
      if (!Array.isArray(parsed)) {
        throw new Error("Expected a JSON array of referrer rule objects");
      }
      referrerRules = parsed;
    } catch (err: unknown) {
      setStatus(`Invalid referrer rules JSON: ${String(err)}`);
      return;
    }
  }
  const body: Record<string, unknown> = {
    name: getFieldVal("#profile-name").trim(),
    engine: getFieldVal("#profile-engine"),
    container_url: getFieldVal("#profile-engine") === "WebDriver" ? getFieldVal("#container-url").trim() : "",
    browser: getFieldVal("#profile-browser"),
    mode: getFieldVal("#profile-mode"),
    user_agent: getFieldVal("#user-agent") || undefined,
    proxy: getFieldVal("#proxy") || undefined,
    locale: getFieldVal("#locale") || undefined,
    latitude: parseNum("#latitude"),
    longitude: parseNum("#longitude"),
    accuracy: parseNum("#accuracy"),
    headless: $<HTMLInputElement>("#headless")?.checked ?? false,
    folder_id: getFieldVal("#profile-folder"),
    tags: selectedTags,
  };
  if (browserCoreId) body.browser_core_id = browserCoreId;
  else if (id) body.browser_core_id = null;
  if (executablePath) body.executable_path = executablePath;
  else if (id) body.executable_path = null;
  if (userDataDir) body.user_data_dir = userDataDir;
  else if (id) body.user_data_dir = null;
  if (referrerRules) body.referrer_rules = referrerRules;
  else if (id) body.referrer_rules = [];
  const fingerprint = buildFingerprint(editingFingerprint);
  if (fingerprint) body.fingerprint = fingerprint;
  else if (id) body.fingerprint = null;

  try {
    if (id) {
      await api(`/api/v1/profiles/${id}`, { method: "POST", body: JSON.stringify(body) });
      setStatus(`Updated ${String(body.name)}`);
    } else {
      await invoke("create_profile", { new: body });
      setStatus(`Created ${String(body.name)}`);
    }
    profileDialog?.close();
    void refreshProfiles();
  } catch (err: unknown) {
    setStatus(`Save failed: ${String(err)}`);
  }
}

const confirmDialog = $<HTMLDialogElement>("#confirm-dialog");
let confirmAction: (() => Promise<void> | void) | null = null;

function askConfirm(message: string, action: () => Promise<void> | void, okLabel = "Delete"): void {
  lastConfirmTrigger = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  const msgEl = $("#confirm-message");
  const okBtn = $<HTMLButtonElement>("#confirm-ok");
  if (msgEl) msgEl.textContent = message;
  if (okBtn) okBtn.textContent = okLabel;
  confirmAction = action;
  confirmDialog?.showModal();
}

function confirmDeleteProfile(p: Profile): void {
  askConfirm(`Delete profile "${p.name}"? This cannot be undone.`, async () => {
    try {
      await invoke("delete_profile", { id: p.id });
      setStatus(`Deleted ${p.name}`);
      await refreshProfiles();
    } catch (e: unknown) {
      setStatus(`Delete failed: ${String(e)}`);
    }
  });
}

async function cloneProfile(p: Profile): Promise<void> {
  setStatus(`Cloning ${p.name}...`);
  try {
    const newName = `${p.name} (copy)`;
    await api(`/api/v1/profiles/${p.id}/clone`, {
      method: "POST",
      body: JSON.stringify({ name: newName }),
    });
    setStatus(`Cloned as ${newName}`);
    await refreshProfiles();
  } catch (e: unknown) {
    setStatus(`Clone failed: ${String(e)}`);
  }
}

async function randomizeProfile(p: Profile): Promise<void> {
  const run = async (): Promise<void> => {
    setStatus(`Randomizing ${p.name}...`);
    try {
      const result = await invoke<RandomizeResult>("randomize_fingerprint", { id: p.id });
      setStatus(`Randomized ${p.name}: ${result.os} identity, seed ${result.seed}`);
      await refreshProfiles();
    } catch (e: unknown) {
      setStatus(`Randomize failed: ${String(e)}`);
    }
  };
  if (p.fingerprint) {
    askConfirm(`Replace the masking settings of "${p.name}" with a random identity?`, run, "Randomize");
  } else {
    await run();
  }
}

async function exportProfile(p: Profile): Promise<void> {
  try {
    const data = await api(`/api/v1/profiles/${p.id}/export`);
    const blob = new Blob([JSON.stringify(data, null, 2)], { type: "application/json" });
    const a = el("a", { attrs: { download: `${p.name}-profile.json` } });
    a.href = URL.createObjectURL(blob);
    a.click();
    URL.revokeObjectURL(a.href);
    setStatus(`Exported ${p.name}`);
  } catch (e: unknown) {
    setStatus(`Export failed: ${String(e)}`);
  }
}

async function showStorageStatus(): Promise<void> {
  const banner = $("#storage-banner");
  if (!banner) return;
  try {
    const status = await invoke<StorageStatus>("storage_status");
    const message = status.error || status.warning;
    storageLocked = !status.ok;
    const createBtn = $<HTMLButtonElement>("#open-create");
    if (createBtn) createBtn.disabled = storageLocked;
    renderProfiles();
    banner.hidden = !message;
    banner.textContent = message || "";
    banner.classList.toggle("warning", status.ok);
  } catch (e: unknown) {
    banner.hidden = false;
    banner.classList.remove("warning");
    banner.textContent = `Could not check the profile store: ${String(e)}`;
  }
}

window.addEventListener("DOMContentLoaded", async () => {
  initShellChrome();
  initProfileDialogTabs();
  fillFlagSelects();

  $("#open-create")?.addEventListener("click", () => openProfileDialog(null));
  $("#empty-create-btn")?.addEventListener("click", () => openProfileDialog(null));
  $("#reset-filters")?.addEventListener("click", resetFilters);
  $("#empty-reset-btn")?.addEventListener("click", resetFilters);
  $("#retry-profiles")?.addEventListener("click", () => void refreshProfiles());
  $("#profile-form")?.addEventListener("submit", (e) => void submitProfileDialog(e));
  $("#cancel-profile")?.addEventListener("click", () => profileDialog?.close());
  $("#close-profile-dialog")?.addEventListener("click", () => profileDialog?.close());
  profileDialog?.addEventListener("close", () => {
    lastDialogTrigger?.focus();
    lastDialogTrigger = null;
  });
  $("#profile-engine")?.addEventListener("change", syncEngineFields);

  $("#confirm-ok")?.addEventListener("click", async () => {
    confirmDialog?.close();
    if (confirmAction) await confirmAction();
    confirmAction = null;
  });
  $("#confirm-cancel")?.addEventListener("click", () => {
    confirmDialog?.close();
    confirmAction = null;
  });
  confirmDialog?.addEventListener("close", () => {
    lastConfirmTrigger?.focus();
    lastConfirmTrigger = null;
  });

  $<HTMLInputElement>("#select-all-profiles")?.addEventListener("change", (event: Event) => {
    const target = event.target as HTMLInputElement;
    const checked = target.checked;
    const visible = profiles.filter(passesFilters);
    for (const p of visible) {
      if (checked) selectedProfileIds.add(p.id);
      else selectedProfileIds.delete(p.id);
    }
    renderProfiles();
  });

  $("#bulk-clear")?.addEventListener("click", () => {
    selectedProfileIds.clear();
    renderProfiles();
  });

  $("#bulk-launch")?.addEventListener("click", async () => {
    const ids = [...selectedProfileIds];
    if (ids.length === 0) return;
    const btn = $<HTMLButtonElement>("#bulk-launch");
    if (btn) {
      btn.disabled = true;
      btn.textContent = "Launching...";
    }
    let launched = 0;
    let failed = 0;
    for (const id of ids) {
      try {
        await invoke("launch_profile", { id });
        launched += 1;
      } catch {
        failed += 1;
      }
    }
    setStatus(
      failed > 0
        ? `Bulk launch finished: ${launched} started, ${failed} failed`
        : `Launched ${launched} profile(s)`,
    );
    if (btn) {
      btn.disabled = false;
      btn.textContent = "Launch";
    }
    await refreshSessions();
  });

  $("#bulk-delete")?.addEventListener("click", () => {
    const ids = [...selectedProfileIds];
    if (ids.length === 0) return;
    askConfirm(`Delete ${ids.length} selected profile(s)? This cannot be undone.`, async () => {
      let deleted = 0;
      for (const id of ids) {
        try {
          await invoke("delete_profile", { id });
          selectedProfileIds.delete(id);
          deleted += 1;
        } catch (e: unknown) {
          setStatus(`Delete failed: ${String(e)}`);
        }
      }
      setStatus(`Deleted ${deleted} profile(s)`);
      await refreshProfiles();
    });
  });

  $("#profile-search")?.addEventListener("input", renderProfiles);
  $("#folder-filter")?.addEventListener("change", () => {
    renderSidebarFolders();
    renderProfiles();
  });
  $("#tag-filter")?.addEventListener("change", renderProfiles);
  $("#refresh-profiles")?.addEventListener("click", () => void refreshProfiles());
  $("#refresh-sessions")?.addEventListener("click", () => void refreshSessions());
  $("#stop-all-sessions")?.addEventListener("click", async () => {
    setStatus("Stopping all active sessions...");
    try {
      await api("/api/v1/stop_all");
      setStatus("All active sessions stopped");
      await Promise.all([refreshSessions(), refreshProfiles()]);
    } catch (e: unknown) {
      setStatus(`Stop all failed: ${String(e)}`);
    }
  });

  initWorkspaceControls();
  initBrowserCores();
  initToolsAndSecurity(() => [...selectedProfileIds], refreshProfiles);
  initLoginOrchestrator({
    onCountChange: updateNavCounts,
    onSessionsChange: refreshSessions,
  });

  $("#folder-form")?.addEventListener("submit", async (e: Event) => {
    e.preventDefault();
    const input = $<HTMLInputElement>("#new-folder");
    const name = input?.value.trim() ?? "";
    if (!name) return;
    try {
      await api("/api/v1/folders", { method: "POST", body: JSON.stringify({ name }) });
      if (input) input.value = "";
      void refreshOrg();
    } catch (err: unknown) {
      setStatus(`Add folder failed: ${String(err)}`);
    }
  });

  $("#tag-form")?.addEventListener("submit", async (e: Event) => {
    e.preventDefault();
    const input = $<HTMLInputElement>("#new-tag");
    const name = input?.value.trim() ?? "";
    if (!name) return;
    try {
      await api("/api/v1/tags", {
        method: "POST",
        body: JSON.stringify({ name, color: getFieldVal("#new-tag-color") }),
      });
      if (input) input.value = "";
      void refreshOrg();
    } catch (err: unknown) {
      setStatus(`Add tag failed: ${String(err)}`);
    }
  });

  const apiBaseEl = $("#api-base");
  const apiDot = $("#api-status-dot");
  const apiPill = $("#api-endpoint-pill");
  try {
    const baseUrl = await apiBase();
    const displayHost = baseUrl.replace(/^https?:\/\//, "");
    if (apiBaseEl) apiBaseEl.textContent = displayHost;
    apiPill?.setAttribute("title", `Local API active at ${baseUrl}/api/v1`);
    apiDot?.classList.remove("is-checking", "is-offline");
    apiDot?.classList.add("is-online");
  } catch {
    if (apiBaseEl) apiBaseEl.textContent = "API offline";
    apiPill?.setAttribute("title", "Local API unavailable");
    apiDot?.classList.remove("is-checking", "is-online");
    apiDot?.classList.add("is-offline");
  }

  void showStorageStatus();
  void refreshOrg().then(refreshProfiles);
  void refreshSessions();
  void refreshWorkspaces();
  void refreshBrowserCores();
});
