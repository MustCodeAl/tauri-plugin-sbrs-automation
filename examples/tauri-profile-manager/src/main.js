const { invoke } = window.__TAURI__.core;

const $ = (sel) => document.querySelector(sel);
const statusEl = $("#status");

function setStatus(msg) {
  statusEl.textContent = msg;
}

function el(tag, { className, text, attrs } = {}) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text != null) node.textContent = text;
  if (attrs) {
    for (const [key, value] of Object.entries(attrs)) node.setAttribute(key, value);
  }
  return node;
}

let profiles = [];
let tags = [];
let folders = [];
let selectedProfileIds = new Set();
// The fingerprint of the profile open in the dialog. The form shows only some of
// its fields; the rest are kept when the profile is saved.
let editingFingerprint;
// Set when the profile store could not be opened: an empty list then means
// "locked", not "no profiles".
let storageLocked = false;

async function apiBase() {
  return invoke("api_base");
}

// The local API is reachable by anything running on this machine, including
// any web page the user has open, so it requires a token that only this
// window can obtain over Tauri IPC. Fetched once and reused.
let apiTokenPromise = null;

async function apiToken() {
  if (!apiTokenPromise) {
    apiTokenPromise = invoke("api_token").catch((err) => {
      // Let a later call retry rather than caching the failure forever.
      apiTokenPromise = null;
      throw err;
    });
  }
  return apiTokenPromise;
}

async function api(path, options = {}) {
  const [base, token] = await Promise.all([apiBase(), apiToken()]);
  // Build the headers explicitly: spreading `options` last would let a
  // caller-supplied `headers` object replace the defaults wholesale, and the
  // Authorization header is set after the merge so nothing can override it.
  const headers = new Headers({ "content-type": "application/json" });
  for (const [key, value] of new Headers(options.headers || {})) {
    headers.set(key, value);
  }
  headers.set("Authorization", `Bearer ${token}`);
  const res = await fetch(`${base}${path}`, { ...options, headers });
  const body = await res.json().catch(() => ({}));
  if (!res.ok || (body.status && body.status.error_code)) {
    const msg = body.status?.message || `HTTP ${res.status}`;
    throw new Error(msg);
  }
  return body.data;
}

function folderName(id) {
  const folder = folders.find((f) => f.id === id);
  return folder ? folder.name : "Default";
}

function tagById(id) {
  return tags.find((t) => t.id === id || t.name === id);
}

function passesFilters(p) {
  const query = $("#profile-search").value.trim().toLowerCase();
  const folderId = $("#folder-filter").value;
  const tagId = $("#tag-filter").value;
  if (query && !p.name.toLowerCase().includes(query) && !p.container_url.toLowerCase().includes(query)) {
    return false;
  }
  if (folderId && p.folder_id !== folderId) return false;
  if (tagId && !(p.tags || []).includes(tagId)) return false;
  return true;
}

function renderProfiles() {
  const list = $("#profile-list");
  list.textContent = "";
  const visible = profiles.filter(passesFilters);
  $("#profiles-empty").hidden = visible.length > 0 || storageLocked;

  for (const p of visible) {
    const card = el("li", { className: "profile-card" });

    const head = el("header");
    const checkbox = el("input", { className: "select-profile", attrs: { type: "checkbox" } });
    checkbox.checked = selectedProfileIds.has(p.id);
    checkbox.setAttribute("aria-label", `Select profile ${p.name}`);
    checkbox.addEventListener("change", () => {
      if (checkbox.checked) selectedProfileIds.add(p.id);
      else selectedProfileIds.delete(p.id);
    });

    const titleWrap = el("div");
    titleWrap.appendChild(el("strong", { text: p.name }));
    const where = p.engine === "PureCdp" ? "Chrome on this computer" : p.container_url;
    const meta = el("div", { className: "muted", text: `${where} · ${folderName(p.folder_id)}` });
    titleWrap.appendChild(meta);
    head.append(checkbox, titleWrap);
    card.appendChild(head);

    const badges = el("div", { className: "badges" });
    badges.appendChild(el("span", { className: "tag", text: p.browser || "Chrome" }));
    badges.appendChild(el("span", { className: "tag", text: p.engine === "PureCdp" ? "Pure CDP" : p.mode || "WebDriver" }));
    if (p.headless) badges.appendChild(el("span", { className: "tag", text: "headless" }));
    if (p.external_profile) badges.appendChild(el("span", { className: "tag external", text: "external" }));
    if (p.fingerprint) badges.appendChild(el("span", { className: "tag external", text: "masked" }));
    if (p.latitude != null && p.longitude != null) {
      badges.appendChild(el("span", { className: "tag", text: `${p.latitude.toFixed(2)}, ${p.longitude.toFixed(2)}` }));
    }
    for (const tagId of p.tags || []) {
      const tag = tagById(tagId);
      if (tag) badges.appendChild(el("span", { className: "tag", text: tag.name }));
    }
    card.appendChild(badges);

    const launchRow = el("div", { className: "actions" });
    const urlInput = el("input", { attrs: { type: "url", placeholder: "Start URL (optional)", "aria-label": `Start URL for ${p.name}` } });
    const launchBtn = el("button", { text: "Launch" });
    launchBtn.addEventListener("click", async () => {
      setStatus(`Launching ${p.name}…`);
      try {
        const info = await invoke("launch_profile", { id: p.id, startUrl: urlInput.value || undefined });
        setStatus(`Launched ${info.profile_name} → ${info.session_id}`);
        refreshSessions();
      } catch (e) {
        setStatus(`Launch failed: ${e}`);
      }
    });
    // A window of the app itself, with the profile's fingerprint script in
    // every page (the plugin's stealth): no Chrome and no container.
    const windowBtn = el("button", { className: "secondary", text: "Open in app" });
    windowBtn.setAttribute("aria-label", `Open ${p.name} in a window of this app`);
    windowBtn.addEventListener("click", async () => {
      try {
        await invoke("open_profile_window", { id: p.id, url: urlInput.value || undefined });
        setStatus(`Opened ${p.name} in an app window`);
      } catch (e) {
        setStatus(`Open in app failed: ${e}`);
      }
    });
    launchRow.append(urlInput, launchBtn, windowBtn);
    card.appendChild(launchRow);

    const manageRow = el("div", { className: "actions" });
    const editBtn = el("button", { className: "secondary", text: "Edit" });
    editBtn.addEventListener("click", () => openProfileDialog(p));
    const cloneBtn = el("button", { className: "secondary", text: "Clone" });
    cloneBtn.addEventListener("click", () => cloneProfile(p));
    const randomizeBtn = el("button", { className: "secondary", text: "Randomize" });
    randomizeBtn.setAttribute("aria-label", `Give ${p.name} a random identity`);
    randomizeBtn.addEventListener("click", () => randomizeProfile(p));
    const exportBtn = el("button", { className: "secondary", text: "Export" });
    exportBtn.addEventListener("click", () => exportProfile(p));
    const deleteBtn = el("button", { className: "danger", text: "Delete" });
    deleteBtn.addEventListener("click", () => confirmDeleteProfile(p));
    manageRow.append(editBtn, cloneBtn, randomizeBtn, exportBtn, deleteBtn);
    card.appendChild(manageRow);

    list.appendChild(card);
  }
}

async function refreshProfiles() {
  try {
    profiles = await invoke("list_profiles");
    renderProfiles();
  } catch (e) {
    setStatus(`Profile refresh failed: ${e}`);
  }
}

async function refreshSessions() {
  const list = $("#session-list");
  list.textContent = "";
  let sessions = [];
  try {
    sessions = await invoke("list_sessions");
  } catch (e) {
    setStatus(`Session refresh failed: ${e}`);
  }
  $("#sessions-empty").hidden = sessions.length > 0;

  for (const s of sessions) {
    const li = el("li");
    const head = el("div", { className: "actions" });
    head.append(el("strong", { text: s.profile_name }));
    head.append(el("span", { className: "muted", text: s.engine === "PureCdp" ? "Pure CDP" : s.container_url }));
    li.appendChild(head);

    const navRow = el("div", { className: "actions" });
    const navInput = el("input", { attrs: { type: "url", placeholder: "Navigate to URL", "aria-label": `Navigate session for ${s.profile_name}` } });
    const navBtn = el("button", { text: "Go" });
    navBtn.addEventListener("click", async () => {
      if (!navInput.value) return;
      setStatus("Navigating…");
      try {
        await invoke("navigate_session", { sessionId: s.session_id, url: navInput.value });
        setStatus("Navigation complete");
      } catch (e) {
        setStatus(`Navigation failed: ${e}`);
      }
    });
    const shotBtn = el("button", { className: "secondary", text: "Screenshot" });
    shotBtn.addEventListener("click", async () => {
      setStatus("Taking screenshot…");
      try {
        const path = await invoke("take_screenshot", { sessionId: s.session_id });
        setStatus(`Screenshot saved: ${path}`);
      } catch (e) {
        setStatus(`Screenshot failed: ${e}`);
      }
    });
    navRow.append(navInput, navBtn, shotBtn);
    li.appendChild(navRow);

    const geoRow = el("div", { className: "actions" });
    const lat = el("input", { attrs: { type: "number", step: "any", placeholder: "Lat", "aria-label": "Latitude" } });
    const lon = el("input", { attrs: { type: "number", step: "any", placeholder: "Lon", "aria-label": "Longitude" } });
    const acc = el("input", { attrs: { type: "number", step: "any", placeholder: "Accuracy m", "aria-label": "Accuracy in meters" } });
    const geoBtn = el("button", { className: "secondary", text: "Set geolocation" });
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
      } catch (e) {
        setStatus(`Geolocation failed: ${e}`);
      }
    });
    const closeBtn = el("button", { className: "danger", text: "Close session" });
    closeBtn.addEventListener("click", async () => {
      await invoke("close_session", { sessionId: s.session_id });
      refreshSessions();
    });
    geoRow.append(lat, lon, acc, geoBtn, closeBtn);
    li.appendChild(geoRow);

    list.appendChild(li);
  }
}

function renderOrgLists() {
  const folderList = $("#folder-list");
  folderList.textContent = "";
  for (const f of folders) {
    const li = el("li");
    li.appendChild(el("span", { text: f.name }));
    const rename = el("button", { className: "chip-btn", text: "Rename", attrs: { "aria-label": `Rename folder ${f.name}` } });
    rename.addEventListener("click", async () => {
      const name = prompt(`Rename folder "${f.name}"`, f.name);
      if (!name || name === f.name) return;
      try {
        await api(`/api/v1/folders/${f.id}`, { method: "POST", body: JSON.stringify({ name }) });
        refreshOrg();
      } catch (e) {
        setStatus(`Rename failed: ${e}`);
      }
    });
    const del = el("button", { className: "chip-btn", text: "Delete", attrs: { "aria-label": `Delete folder ${f.name}` } });
    del.addEventListener("click", async () => {
      try {
        await api(`/api/v1/folders/${f.id}`, { method: "DELETE" });
        refreshOrg();
      } catch (e) {
        setStatus(`Delete failed: ${e}`);
      }
    });
    li.append(rename, del);
    folderList.appendChild(li);
  }

  const tagList = $("#tag-list");
  tagList.textContent = "";
  for (const t of tags) {
    const li = el("li");
    li.appendChild(el("span", { text: `${t.name}` }));
    const swatch = el("span", { attrs: { "aria-hidden": "true" } });
    swatch.style.cssText = `display:inline-block;width:0.8em;height:0.8em;border-radius:50%;background:${t.color}`;
    li.appendChild(swatch);
    const rename = el("button", { className: "chip-btn", text: "Rename", attrs: { "aria-label": `Rename tag ${t.name}` } });
    rename.addEventListener("click", async () => {
      const name = prompt(`Rename tag "${t.name}"`, t.name);
      if (!name || name === t.name) return;
      try {
        await api(`/api/v1/tags/${t.id}`, { method: "POST", body: JSON.stringify({ name }) });
        refreshOrg();
      } catch (e) {
        setStatus(`Rename failed: ${e}`);
      }
    });
    const del = el("button", { className: "chip-btn", text: "Delete", attrs: { "aria-label": `Delete tag ${t.name}` } });
    del.addEventListener("click", async () => {
      try {
        await api(`/api/v1/tags/${t.id}`, { method: "DELETE" });
        refreshOrg();
      } catch (e) {
        setStatus(`Delete failed: ${e}`);
      }
    });
    li.append(rename, del);
    tagList.appendChild(li);
  }

  const folderFilter = $("#folder-filter");
  folderFilter.textContent = "";
  folderFilter.appendChild(el("option", { text: "All folders", attrs: { value: "" } }));
  for (const f of folders) {
    folderFilter.appendChild(el("option", { text: f.name, attrs: { value: f.id } }));
  }

  const tagFilter = $("#tag-filter");
  tagFilter.textContent = "";
  tagFilter.appendChild(el("option", { text: "All tags", attrs: { value: "" } }));
  for (const t of tags) {
    tagFilter.appendChild(el("option", { text: t.name, attrs: { value: t.id } }));
  }
}

async function refreshOrg() {
  try {
    const [tagData, folderData] = await Promise.all([
      api("/api/v1/tags"),
      api("/api/v1/folders"),
    ]);
    tags = tagData || [];
    folders = folderData || [];
    renderOrgLists();
    renderProfiles();
  } catch (e) {
    setStatus(`Refresh failed: ${e}`);
  }
}

const profileDialog = $("#profile-dialog");

function fillDialogTags(selected) {
  const wrap = $("#profile-tags");
  wrap.textContent = "";
  for (const t of tags) {
    const label = el("label");
    const box = el("input", { attrs: { type: "checkbox", value: t.id } });
    box.checked = selected.includes(t.id);
    label.append(box, document.createTextNode(t.name));
    wrap.appendChild(label);
  }
}

function fillDialogFolders(current) {
  const sel = $("#profile-folder");
  sel.textContent = "";
  sel.appendChild(el("option", { text: "Default", attrs: { value: "default" } }));
  for (const f of folders) {
    sel.appendChild(el("option", { text: f.name, attrs: { value: f.id } }));
  }
  sel.value = current || "default";
}

function openProfileDialog(profile) {
  const isEdit = Boolean(profile);
  $("#profile-dialog-title").textContent = isEdit ? `Edit ${profile.name}` : "New profile";
  $("#profile-id").value = isEdit ? profile.id : "";
  $("#profile-name").value = isEdit ? profile.name : "";
  $("#profile-engine").value = isEdit ? profile.engine || "WebDriver" : "WebDriver";
  $("#container-url").value = isEdit ? profile.container_url : "";
  syncEngineFields();
  $("#profile-browser").value = isEdit ? (profile.browser || "Chrome") : "Chrome";
  $("#browser-core-id").value = isEdit ? (profile.browser_core_id || "") : "";
  $("#executable-path").value = isEdit ? (profile.executable_path || "") : "";
  $("#profile-mode").value = isEdit ? (profile.mode || "WebDriver") : "WebDriver";
  $("#user-agent").value = isEdit ? (profile.user_agent || "") : "";
  $("#proxy").value = isEdit ? (profile.proxy || "") : "";
  $("#locale").value = isEdit ? (profile.locale || "") : "";
  $("#latitude").value = isEdit && profile.latitude != null ? profile.latitude : "";
  $("#longitude").value = isEdit && profile.longitude != null ? profile.longitude : "";
  $("#accuracy").value = isEdit && profile.accuracy != null ? profile.accuracy : "";
  $("#user-data-dir").value = isEdit ? (profile.user_data_dir || "") : "";
  $("#referrer-rules").value = isEdit && Array.isArray(profile.referrer_rules) && profile.referrer_rules.length > 0
    ? JSON.stringify(profile.referrer_rules, null, 2)
    : "";
  $("#headless").checked = isEdit ? Boolean(profile.headless) : false;
  fillDialogFolders(isEdit ? profile.folder_id : "default");
  fillDialogTags(isEdit ? profile.tags || [] : []);
  editingFingerprint = isEdit ? profile.fingerprint : undefined;
  fillFingerprint(editingFingerprint);
  profileDialog.showModal();
}

// A Pure CDP profile launches a Chromium browser directly, so only the fields
// that describe a WebDriver server are disabled for it.
function syncEngineFields() {
  const webdriver = $("#profile-engine").value === "WebDriver";
  $("#container-url").required = webdriver;
  $("#container-url").disabled = !webdriver;
  $("#profile-mode").disabled = !webdriver;
}

async function submitProfileDialog(e) {
  e.preventDefault();
  const parseNum = (id) => {
    const v = $(id).value.trim();
    return v ? Number(v) : undefined;
  };
  const selectedTags = [...document.querySelectorAll("#profile-tags input:checked")].map((i) => i.value);
  const id = $("#profile-id").value;
  const browserCoreId = $("#browser-core-id").value.trim();
  const executablePath = $("#executable-path").value.trim();
  const userDataDir = $("#user-data-dir").value.trim();
  const rulesRaw = $("#referrer-rules").value.trim();
  let referrerRules;
  if (rulesRaw) {
    try {
      referrerRules = JSON.parse(rulesRaw);
      if (!Array.isArray(referrerRules)) {
        throw new Error("Expected a JSON array of referrer rule objects");
      }
    } catch (err) {
      setStatus(`Invalid referrer rules JSON: ${err}`);
      return;
    }
  }
  const body = {
    name: $("#profile-name").value.trim(),
    engine: $("#profile-engine").value,
    container_url: $("#profile-engine").value === "WebDriver" ? $("#container-url").value.trim() : "",
    browser: $("#profile-browser").value,
    mode: $("#profile-mode").value,
    user_agent: $("#user-agent").value || undefined,
    proxy: $("#proxy").value || undefined,
    locale: $("#locale").value || undefined,
    latitude: parseNum("#latitude"),
    longitude: parseNum("#longitude"),
    accuracy: parseNum("#accuracy"),
    headless: $("#headless").checked,
    folder_id: $("#profile-folder").value,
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
  else if (id) body.fingerprint = null; // explicit clear on edit

  try {
    if (id) {
      await api(`/api/v1/profiles/${id}`, { method: "POST", body: JSON.stringify(body) });
      setStatus(`Updated ${body.name}`);
    } else {
      // `new` takes the fields as the REST API does, in snake_case: Tauri
      // renames a command's own arguments from camelCase, not the fields of
      // a struct passed in one, so `containerUrl` would be dropped and every
      // WebDriver profile refused for having no WebDriver URL.
      await invoke("create_profile", { new: body });
      setStatus(`Created ${body.name}`);
    }
    profileDialog.close();
    refreshProfiles();
  } catch (e) {
    setStatus(`Save failed: ${e}`);
  }
}

const confirmDialog = $("#confirm-dialog");
let confirmAction = null;

function askConfirm(message, action, okLabel = "Delete") {
  $("#confirm-message").textContent = message;
  $("#confirm-ok").textContent = okLabel;
  confirmAction = action;
  confirmDialog.showModal();
}

function confirmDeleteProfile(p) {
  askConfirm(`Delete profile "${p.name}"? This cannot be undone.`, async () => {
    try {
      await invoke("delete_profile", { id: p.id });
      setStatus(`Deleted ${p.name}`);
      refreshProfiles();
    } catch (e) {
      setStatus(`Delete failed: ${e}`);
    }
  });
}

async function cloneProfile(p) {
  setStatus(`Cloning ${p.name}…`);
  try {
    const newName = `${p.name} (copy)`;
    await api(`/api/v1/profiles/${p.id}/clone`, {
      method: "POST",
      body: JSON.stringify({ name: newName }),
    });
    setStatus(`Cloned as ${newName}`);
    refreshProfiles();
  } catch (e) {
    setStatus(`Clone failed: ${e}`);
  }
}

async function randomizeProfile(p) {
  const run = async () => {
    setStatus(`Randomizing ${p.name}…`);
    try {
      const result = await invoke("randomize_fingerprint", { id: p.id });
      setStatus(`Randomized ${p.name}: ${result.os} identity, seed ${result.seed}`);
      refreshProfiles();
    } catch (e) {
      setStatus(`Randomize failed: ${e}`);
    }
  };
  if (p.fingerprint) {
    askConfirm(`Replace the masking settings of "${p.name}" with a random identity?`, run, "Randomize");
  } else {
    await run();
  }
}

async function exportProfile(p) {
  try {
    const data = await api(`/api/v1/profiles/${p.id}/export`);
    const blob = new Blob([JSON.stringify(data, null, 2)], { type: "application/json" });
    const a = el("a", { attrs: { download: `${p.name}-profile.json` } });
    a.href = URL.createObjectURL(blob);
    a.click();
    URL.revokeObjectURL(a.href);
    setStatus(`Exported ${p.name}`);
  } catch (e) {
    setStatus(`Export failed: ${e}`);
  }
}

window.addEventListener("DOMContentLoaded", async () => {
  fillFlagSelects();
  $("#open-create").addEventListener("click", () => openProfileDialog(null));
  $("#profile-form").addEventListener("submit", submitProfileDialog);
  $("#cancel-profile").addEventListener("click", () => profileDialog.close());
  $("#profile-engine").addEventListener("change", syncEngineFields);

  $("#confirm-ok").addEventListener("click", async () => {
    confirmDialog.close();
    if (confirmAction) await confirmAction();
    confirmAction = null;
  });
  $("#confirm-cancel").addEventListener("click", () => {
    confirmDialog.close();
    confirmAction = null;
  });

  $("#profile-search").addEventListener("input", renderProfiles);
  $("#folder-filter").addEventListener("change", renderProfiles);
  $("#tag-filter").addEventListener("change", renderProfiles);
  $("#refresh-profiles").addEventListener("click", refreshProfiles);
  $("#refresh-sessions").addEventListener("click", refreshSessions);
  $("#stop-all-sessions").addEventListener("click", async () => {
    setStatus("Stopping all active sessions…");
    try {
      await api("/api/v1/stop_all");
      setStatus("All active sessions stopped");
      await Promise.all([refreshSessions(), refreshProfiles()]);
    } catch (e) {
      setStatus(`Stop all failed: ${e}`);
    }
  });
  initWorkspaceControls();
  initBrowserCores();
  initBookmarksAndSecurity();
  initMultiLogin();

  $("#folder-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const name = $("#new-folder").value.trim();
    if (!name) return;
    try {
      await api("/api/v1/folders", { method: "POST", body: JSON.stringify({ name }) });
      $("#new-folder").value = "";
      refreshOrg();
    } catch (e) {
      setStatus(`Add folder failed: ${e}`);
    }
  });

  $("#tag-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const name = $("#new-tag").value.trim();
    if (!name) return;
    try {
      await api("/api/v1/tags", {
        method: "POST",
        body: JSON.stringify({ name, color: $("#new-tag-color").value }),
      });
      $("#new-tag").value = "";
      refreshOrg();
    } catch (e) {
      setStatus(`Add tag failed: ${e}`);
    }
  });

  $("#run-script").addEventListener("click", async () => {
    const script = $("#run-script-body").value.trim();
    if (!script || selectedProfileIds.size === 0) {
      setStatus("Enter a script and select at least one profile");
      return;
    }
    setStatus("Running script…");
    try {
      const data = await api("/api/v1/script_runner/start", {
        method: "POST",
        body: JSON.stringify({ profile_ids: [...selectedProfileIds], script }),
      });
      $("#run-script-result").textContent = JSON.stringify(data, null, 2);
      setStatus("Script run complete");
    } catch (e) {
      setStatus(`Script run failed: ${e}`);
    }
  });

  $("#stop-script").addEventListener("click", async () => {
    setStatus("Stopping running scripts…");
    try {
      const data = await api("/api/v1/script_runner/stop", {
        method: "POST",
        body: JSON.stringify({}),
      });
      $("#run-script-result").textContent = JSON.stringify(data, null, 2);
      setStatus(data?.stopped ? `Stopped ${data.cancelled_count} script task(s)` : "No active script runner tasks");
    } catch (e) {
      setStatus(`Stop script failed: ${e}`);
    }
  });

  $("#import-profile").addEventListener("click", async () => {
    const raw = $("#import-profile-json").value.trim();
    if (!raw) {
      setStatus("Paste profile JSON to import");
      return;
    }
    try {
      const data = await api("/api/v1/profiles/import", { method: "POST", body: raw });
      setStatus(`Imported ${data?.name || "profile"}`);
      $("#import-profile-json").value = "";
      refreshProfiles();
    } catch (e) {
      setStatus(`Import failed: ${e}`);
    }
  });

  $("#proxy-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const payload = {
      type: $("#proxy-type").value,
      host: $("#proxy-host").value.trim(),
      port: Number($("#proxy-port").value),
      username: $("#proxy-username").value || undefined,
      password: $("#proxy-password").value || undefined,
    };
    setStatus("Validating proxy…");
    try {
      const data = await api("/api/v1/proxy/validate", { method: "POST", body: JSON.stringify(payload) });
      $("#proxy-result").textContent = JSON.stringify(data, null, 2);
      setStatus("Proxy validation complete");
    } catch (e) {
      setStatus(`Proxy validation failed: ${e}`);
    }
  });

  $("#export-cookies").addEventListener("click", async () => {
    const id = $("#cookie-profile-id").value.trim();
    if (!id) {
      setStatus("Enter a profile ID to export cookies");
      return;
    }
    try {
      const data = await api("/api/v1/cookie_export", { method: "POST", body: JSON.stringify({ profile_id: id }) });
      $("#cookie-result").textContent = JSON.stringify(data, null, 2);
      setStatus(`Exported cookies for ${id}`);
    } catch (e) {
      setStatus(`Cookie export failed: ${e}`);
    }
  });

  $("#import-cookies").addEventListener("click", async () => {
    const id = $("#cookie-profile-id").value.trim();
    const raw = $("#import-cookies-json").value.trim();
    if (!id || !raw) {
      setStatus("Enter profile ID and cookies JSON");
      return;
    }
    let cookies;
    try {
      cookies = JSON.parse(raw);
    } catch (e) {
      setStatus(`Invalid cookies JSON: ${e}`);
      return;
    }
    try {
      await api("/api/v1/cookie_import", { method: "POST", body: JSON.stringify({ profile_id: id, cookies }) });
      setStatus("Cookies imported");
      $("#import-cookies-json").value = "";
    } catch (e) {
      setStatus(`Cookie import failed: ${e}`);
    }
  });

  try {
    $("#api-base").textContent = `REST API: ${await apiBase()}/api/v1`;
  } catch {
    $("#api-base").textContent = "REST API: unavailable";
  }

  showStorageStatus();
  refreshOrg().then(refreshProfiles);
  refreshSessions();
  refreshWorkspaces();
  refreshBrowserCores();
});

// Tells the user when the encrypted profile store could not be opened, so an
// empty list is never mistaken for "no profiles".
async function showStorageStatus() {
  const banner = $("#storage-banner");
  try {
    const status = await invoke("storage_status");
    const message = status.error || status.warning;
    storageLocked = !status.ok;
    $("#open-create").disabled = storageLocked;
    renderProfiles();
    banner.hidden = !message;
    banner.textContent = message || "";
    banner.classList.toggle("warning", status.ok);
  } catch (e) {
    banner.hidden = false;
    banner.classList.remove("warning");
    banner.textContent = `Could not check the profile store: ${e}`;
  }
}

// Each setting of a fingerprint is in one state: the browser's own value
// ("natural", the default, left out of the JSON), a drawn one ("random"), a
// value, or "off" for the few APIs that can be turned off. The fields above give
// values; each select below says what to do with the settings of its dimension
// that the form leaves empty.
const STATE_MODES = [
  ["", "Keep what is typed (the browser's own where nothing is)"],
  ["natural", "Natural (ignore what is typed)"],
  ["random", "Random (draw what is not typed)"],
];
const STATE_MODES_WITH_OFF = [...STATE_MODES, ["off", "Off (turn the API off)"]];
const CANVAS_MODES = [
  ["", "Keep the profile's policy"],
  ["Natural", "Natural (no noise)"],
  ["Persistent", "Persistent (per seed)"],
  ["Random", "Random (per session)"],
  ["Low", "Low"],
];
const POPUP_MODES = [
  ["", "Answer with the position, if one is typed"],
  ["Prompt", "Prompt (the browser asks)"],
  ["Block", "Block (deny the request)"],
];

// The settings of the fingerprint that each state select governs.
const DIMENSION_SETTINGS = {
  navigator_masking: [
    "user_agent", "platform", "hardware_concurrency", "device_memory", "max_touch_points", "vendor",
  ],
  localization_masking: ["locale", "languages", "accept_languages"],
  timezone_masking: ["timezone"],
  screen_masking: ["screen", "pixel_ratio", "color_depth"],
  graphics_masking: ["webgl"],
  fonts_masking: ["fonts"],
  media_devices_masking: ["media_devices"],
  webrtc_masking: ["webrtc"],
  geolocation_masking: ["geolocation"],
};
// Only these APIs have an off state.
const CAN_BE_OFF = new Set(["media_devices_masking", "webrtc_masking", "geolocation_masking"]);

function fillSelect(sel, modes) {
  sel.textContent = "";
  for (const [value, label] of modes) {
    sel.appendChild(el("option", { text: label, attrs: { value } }));
  }
}

function fillFlagSelects() {
  for (const sel of document.querySelectorAll("select.masking-flag")) {
    fillSelect(sel, CAN_BE_OFF.has(sel.dataset.flag) ? STATE_MODES_WITH_OFF : STATE_MODES);
  }
  for (const sel of document.querySelectorAll("select.canvas-flag")) fillSelect(sel, CANVAS_MODES);
  for (const sel of document.querySelectorAll("select.popup-flag")) fillSelect(sel, POPUP_MODES);
}

function fpText(id) {
  const v = $(id).value.trim();
  return v || undefined;
}

function fpNum(id) {
  const v = $(id).value.trim();
  return v ? Number(v) : undefined;
}

// Every fingerprint field the form shows. Anything else in a stored
// fingerprint, such as a randomized identity's user agent and client hints, is
// kept as it is when the form is saved, unless a state select overrides it.
const FORM_FINGERPRINT_KEYS = [
  "os_type", "platform", "hardware_concurrency", "device_memory", "max_touch_points", "vendor",
  "languages", "accept_languages", "timezone", "screen", "pixel_ratio", "color_depth", "webgl",
  "media_devices", "fonts", "webrtc", "seed",
];
// The fields of the policy that the form shows.
const FORM_POLICY_KEYS = ["webrtc_policy", "canvas_noise"];

function withoutFormFields(existing) {
  const kept = { ...(existing || {}) };
  for (const key of FORM_FINGERPRINT_KEYS) delete kept[key];
  // A select that was changed owns every setting of its dimension.
  for (const sel of document.querySelectorAll("select.masking-flag")) {
    if (!sel.value) continue;
    for (const key of DIMENSION_SETTINGS[sel.dataset.flag] || []) delete kept[key];
  }
  if (kept.policy) {
    kept.policy = Object.fromEntries(
      Object.entries(kept.policy).filter(([key]) => !FORM_POLICY_KEYS.includes(key)),
    );
  }
  return kept;
}

// What a state select does to the settings of its dimension.
function applyState(fp, flag, state) {
  for (const key of DIMENSION_SETTINGS[flag] || []) {
    if (state === "natural") delete fp[key];
    else if (state === "random") fp[key] ??= "random";
    else if (state === "off") fp[key] = "off";
  }
}

function buildFingerprint(existing) {
  if (!$("#masking-enabled").checked) return undefined;

  const fp = {};
  const os = fpText("#fp-os");
  if (os) fp.os_type = os;
  const platform = fpText("#fp-platform");
  if (platform) fp.platform = platform;
  const cores = fpNum("#fp-cores");
  if (cores != null) fp.hardware_concurrency = cores;
  const memory = fpNum("#fp-memory");
  if (memory != null) fp.device_memory = memory;
  const touch = fpNum("#fp-touch");
  if (touch != null) fp.max_touch_points = touch;
  const vendor = fpText("#fp-vendor");
  if (vendor) fp.vendor = vendor;

  const languages = fpText("#fp-languages");
  if (languages) fp.languages = languages;
  const accept = fpText("#fp-accept");
  if (accept) fp.accept_languages = accept;
  const timezone = fpText("#fp-timezone");
  if (timezone) fp.timezone = timezone;

  // A screen is one setting: a width and a height.
  const screenW = fpNum("#fp-screen-w");
  const screenH = fpNum("#fp-screen-h");
  if (screenW != null || screenH != null) {
    fp.screen = { width: screenW ?? 1920, height: screenH ?? 1080 };
  }
  const pixelRatio = fpNum("#fp-pixel-ratio");
  if (pixelRatio != null) fp.pixel_ratio = pixelRatio;
  const colorDepth = fpNum("#fp-color-depth");
  if (colorDepth != null) fp.color_depth = colorDepth;
  const webgl = {};
  const webglVendor = fpText("#fp-webgl-vendor");
  if (webglVendor) webgl.vendor = webglVendor;
  const webglRenderer = fpText("#fp-webgl-renderer");
  if (webglRenderer) webgl.renderer = webglRenderer;
  if (Object.keys(webgl).length > 0) fp.webgl = webgl;

  const audioIn = fpNum("#fp-audio-in");
  const audioOut = fpNum("#fp-audio-out");
  const videoIn = fpNum("#fp-video-in");
  if (audioIn != null || audioOut != null || videoIn != null) {
    fp.media_devices = {
      audio_inputs: audioIn ?? 0,
      audio_outputs: audioOut ?? 0,
      video_inputs: videoIn ?? 0,
    };
  }

  const fontsRaw = $("#fp-fonts").value.trim();
  if (fontsRaw) {
    fp.fonts = fontsRaw.split("\n").map((f) => f.trim()).filter(Boolean);
  }

  const webrtc = {};
  const webrtcPublic = fpText("#fp-webrtc-public");
  if (webrtcPublic) webrtc.public_ip = webrtcPublic;
  const webrtcLocal = fpText("#fp-webrtc-local");
  if (webrtcLocal) webrtc.local_ip = webrtcLocal;
  if (Object.keys(webrtc).length > 0) fp.webrtc = webrtc;
  const seed = fpNum("#fp-seed");
  if (seed != null) fp.seed = seed;

  // How the claims are delivered is the policy, not a setting.
  const policy = {};
  const webrtcPolicy = fpText("#fp-webrtc-policy");
  if (webrtcPolicy) policy.webrtc_policy = webrtcPolicy;
  const canvas = fpText("#flag-canvas");
  if (canvas) policy.canvas_noise = canvas;
  if (Object.keys(policy).length > 0) fp.policy = policy;

  for (const sel of document.querySelectorAll("select.masking-flag")) {
    applyState(fp, sel.dataset.flag, sel.value);
  }
  // A request for the position is denied, or asked, whatever position is typed.
  const popup = fpText("#flag-geo-popup");
  if (popup === "Block") fp.geolocation = "off";
  else if (popup === "Prompt") delete fp.geolocation;

  const kept = withoutFormFields(existing);
  const merged = { ...kept, ...fp };
  if (kept.policy || fp.policy) merged.policy = { ...kept.policy, ...fp.policy };
  return Object.keys(merged).length > 0 ? merged : undefined;
}

function setVal(id, value) {
  $(id).value = value == null ? "" : value;
}

// The state a select shows for a stored fingerprint. A stored fingerprint holds
// values (a drawn one is stored as the value it drew), so it is only ever the
// default or "off".
function stateOf(fp, flag) {
  const keys = DIMENSION_SETTINGS[flag] || [];
  if (CAN_BE_OFF.has(flag) && keys.length > 0 && keys.every((key) => fp?.[key] === "off")) {
    return "off";
  }
  return "";
}

function fillFingerprint(fp) {
  const enabled = Boolean(fp);
  $("#masking-enabled").checked = enabled;
  $("#masking-details").open = enabled;

  setVal("#fp-os", fp?.os_type);
  setVal("#fp-platform", fp?.platform);
  setVal("#fp-cores", fp?.hardware_concurrency);
  setVal("#fp-memory", fp?.device_memory);
  setVal("#fp-touch", fp?.max_touch_points);
  setVal("#fp-vendor", fp?.vendor);
  setVal("#fp-languages", fp?.languages);
  setVal("#fp-accept", fp?.accept_languages);
  setVal("#fp-timezone", fp?.timezone);
  setVal("#fp-screen-w", fp?.screen?.width);
  setVal("#fp-screen-h", fp?.screen?.height);
  setVal("#fp-pixel-ratio", fp?.pixel_ratio);
  setVal("#fp-color-depth", fp?.color_depth);
  setVal("#fp-webgl-vendor", fp?.webgl?.vendor);
  setVal("#fp-webgl-renderer", fp?.webgl?.renderer);
  setVal("#fp-audio-in", fp?.media_devices?.audio_inputs);
  setVal("#fp-audio-out", fp?.media_devices?.audio_outputs);
  setVal("#fp-video-in", fp?.media_devices?.video_inputs);
  setVal("#fp-fonts", Array.isArray(fp?.fonts) ? fp.fonts.join("\n") : "");
  setVal("#fp-webrtc-policy", fp?.policy?.webrtc_policy);
  setVal("#fp-webrtc-public", fp?.webrtc?.public_ip);
  setVal("#fp-webrtc-local", fp?.webrtc?.local_ip);
  setVal("#fp-seed", fp?.seed);

  for (const sel of document.querySelectorAll("select.masking-flag")) {
    sel.value = stateOf(fp, sel.dataset.flag);
  }
  setVal("#flag-canvas", fp?.policy?.canvas_noise);
  setVal("#flag-geo-popup", fp?.geolocation === "off" ? "Block" : "");
}

let personas = [
  {
    id: "persona-1",
    name: "Alice Admin",
    role: "admin",
    username: "alice_admin",
    password: "PasswordAdmin123!",
    os: "Windows 11",
    engine: "Pure CDP",
    profileId: null,
    status: "idle",
    sessionId: null,
    cookiesCount: 0,
    contextId: null,
    currentStep: 0,
    stepDetail: "Ready to lease context",
    cookies: [],
  },
  {
    id: "persona-2",
    name: "Bob Auditor",
    role: "auditor",
    username: "bob_auditor",
    password: "PasswordAuditor123!",
    os: "macOS Sonoma",
    engine: "Pure CDP",
    profileId: null,
    status: "idle",
    sessionId: null,
    cookiesCount: 0,
    contextId: null,
    currentStep: 0,
    stepDetail: "Ready to lease context",
    cookies: [],
  },
  {
    id: "persona-3",
    name: "Carol Operator",
    role: "operator",
    username: "carol_operator",
    password: "PasswordOperator123!",
    os: "Linux Ubuntu",
    engine: "Pure CDP",
    profileId: null,
    status: "idle",
    sessionId: null,
    cookiesCount: 0,
    contextId: null,
    currentStep: 0,
    stepDetail: "Ready to lease context",
    cookies: [],
  },
];

function renderPersonasTable() {
  const tbody = $("#ml-persona-tbody");
  if (!tbody) return;
  tbody.textContent = "";

  for (const p of personas) {
    const tr = el("tr");

    const tdName = el("td", { text: p.name });
    tdName.style.fontWeight = "500";

    const tdRole = el("td");
    const roleSpan = el("span", {
      className: `role-badge role-${p.role}`,
      text: p.role.toUpperCase(),
    });
    tdRole.appendChild(roleSpan);

    const tdUser = el("td", { className: "font-mono", text: p.username });

    const tdEngine = el("td", {
      className: "muted",
      text: `${p.engine} (${p.os})`,
    });

    const tdAction = el("td");
    const delBtn = el("button", {
      className: "secondary",
      text: "Remove",
      attrs: { style: "padding: 0.2em 0.5em; font-size: 0.75rem;" },
    });
    delBtn.addEventListener("click", () => {
      personas = personas.filter((x) => x.id !== p.id);
      renderPersonasTable();
      renderTelemetryDeck();
    });
    tdAction.appendChild(delBtn);

    tr.append(tdName, tdRole, tdUser, tdEngine, tdAction);
    tbody.appendChild(tr);
  }
}

let lastMultiLoginReport = null;
let userSessionToken = null;

async function refreshWorkspaces() {
  const select = $("#workspace-select");
  if (!select) return;
  try {
    const data = await api("/api/v1/workspaces");
    const list = data?.workspaces || [];
    const current = select.value;
    select.textContent = "";
    for (const ws of list) {
      select.appendChild(el("option", { text: ws.name, attrs: { value: ws.id } }));
    }
    if (current && list.some((w) => w.id === current)) {
      select.value = current;
    }
  } catch (e) {
    setStatus(`Workspace refresh failed: ${e}`);
  }
}

function initWorkspaceControls() {
  $("#workspace-form")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const input = $("#new-workspace");
    const name = input?.value.trim();
    if (!name) return;
    try {
      const created = await api("/api/v1/workspaces", {
        method: "POST",
        body: JSON.stringify({ name }),
      });
      if (input) input.value = "";
      await refreshWorkspaces();
      if (created?.id && $("#workspace-select")) {
        $("#workspace-select").value = created.id;
      }
      setStatus(`Created workspace ${name}`);
    } catch (err) {
      setStatus(`Create workspace failed: ${err}`);
    }
  });
}

async function refreshBrowserCores() {
  const list = $("#browser-cores-list");
  if (!list) return;
  list.textContent = "";
  try {
    const data = await api("/api/v1/browser_cores");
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
            refreshBrowserCores();
          } catch (err) {
            setStatus(`Delete core failed: ${err}`);
          }
        });
        row.appendChild(delBtn);
      }
      li.appendChild(row);
      list.appendChild(li);
    }
  } catch (err) {
    setStatus(`Browser cores refresh failed: ${err}`);
  }
}

function initBrowserCores() {
  $("#refresh-cores")?.addEventListener("click", refreshBrowserCores);
  $("#load-core-form")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const id = $("#core-id").value.trim();
    const kind = $("#core-kind").value;
    const path = $("#core-path").value.trim();
    const url = $("#core-url").value.trim();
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
      $("#load-core-form").reset();
      setStatus(`Loaded browser core ${id}`);
      refreshBrowserCores();
    } catch (err) {
      setStatus(`Load browser core failed: ${err}`);
    }
  });
}

function initBookmarksAndSecurity() {
  $("#export-bookmarks")?.addEventListener("click", async () => {
    const profileId = $("#bookmark-profile-id").value.trim();
    try {
      const data = await api("/api/v1/bookmarks/export", {
        method: "POST",
        body: JSON.stringify({ profile_id: profileId || undefined }),
      });
      $("#bookmarks-result").textContent = JSON.stringify(data, null, 2);
      setStatus(`Exported ${data?.bookmarks?.length ?? 0} bookmark(s)`);
    } catch (err) {
      setStatus(`Bookmark export failed: ${err}`);
    }
  });

  $("#import-bookmarks")?.addEventListener("click", async () => {
    const profileId = $("#bookmark-profile-id").value.trim();
    const raw = $("#import-bookmarks-json").value.trim();
    if (!raw) {
      setStatus("Paste bookmarks JSON to import");
      return;
    }
    let bookmarks;
    try {
      bookmarks = JSON.parse(raw);
    } catch (err) {
      setStatus(`Invalid bookmarks JSON: ${err}`);
      return;
    }
    try {
      const data = await api("/api/v1/bookmarks/import", {
        method: "POST",
        body: JSON.stringify({ profile_id: profileId || undefined, bookmarks }),
      });
      $("#bookmarks-result").textContent = JSON.stringify(data, null, 2);
      $("#import-bookmarks-json").value = "";
      setStatus(`Imported ${data?.imported ?? 0} bookmark(s)`);
    } catch (err) {
      setStatus(`Bookmark import failed: ${err}`);
    }
  });

  $("#auth-signin-form")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const username = $("#auth-username").value.trim();
    const password = $("#auth-password").value;
    const totpCode = $("#auth-totp").value.trim();
    try {
      const data = await api("/api/v1/user/signin", {
        method: "POST",
        body: JSON.stringify({
          username,
          password,
          totp_code: totpCode || undefined,
        }),
      });
      userSessionToken = data?.token || null;
      $("#auth-password").value = "";
      $("#auth-totp").value = "";
      $("#auth-status").textContent = `Signed in as ${data.username} (expires in ${data.expires_in}s, 2FA ${data.totp_enabled ? "enabled" : "off"})`;
      setStatus(`Signed in locally as ${data.username}`);
    } catch (err) {
      setStatus(`Sign-in failed: ${err}`);
    }
  });

  $("#auth-refresh-token")?.addEventListener("click", async () => {
    if (!userSessionToken) {
      setStatus("Sign in first before refreshing the local session token");
      return;
    }
    try {
      const data = await api("/api/v1/user/refresh_token", {
        method: "POST",
        body: JSON.stringify({ token: userSessionToken }),
      });
      userSessionToken = data?.token || null;
      $("#auth-status").textContent = `Refreshed session for ${data.username} (expires in ${data.expires_in}s)`;
      setStatus("Session token refreshed");
    } catch (err) {
      setStatus(`Token refresh failed: ${err}`);
    }
  });

  $("#twofa-setup-btn")?.addEventListener("click", async () => {
    try {
      const data = await api("/api/v1/2fa/setup", {
        method: "POST",
        body: JSON.stringify({}),
      });
      $("#twofa-setup-result").textContent = `Secret: ${data.secret}\nURI: ${data.otpauth_uri}`;
      setStatus("Two-factor secret generated; verify a code to enable 2FA");
    } catch (err) {
      setStatus(`2FA setup failed: ${err}`);
    }
  });

  $("#twofa-enable-form")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const code = $("#twofa-enable-code").value.trim();
    if (!code) return;
    try {
      const data = await api("/api/v1/2fa/enable", {
        method: "POST",
        body: JSON.stringify({ code }),
      });
      $("#twofa-enable-code").value = "";
      if (data?.enabled) {
        setStatus("Two-factor authentication enabled");
      }
    } catch (err) {
      setStatus(`Enable 2FA failed: ${err}`);
    }
  });
}

function renderTelemetryDeck() {
  const deck = $("#ml-telemetry-deck");
  const count = $("#ml-active-count");
  if (!deck || !count) return;

  const activeCount = personas.filter((p) => p.status === "running" || p.status === "success").length;
  count.textContent = `${activeCount} / ${personas.length} active`;

  deck.textContent = "";
  if (personas.length === 0) {
    deck.appendChild(el("p", { className: "muted", text: "No personas configured." }));
    return;
  }

  for (const p of personas) {
    const card = el("div", { className: "session-telemetry-card" });

    const head = el("div", { className: "telemetry-header" });
    const title = el("div", { className: "telemetry-title" });
    title.appendChild(el("span", { text: p.name }));
    title.appendChild(el("span", {
      className: `role-badge role-${p.role}`,
      text: p.role.toUpperCase(),
    }));
    head.appendChild(title);

    let badgeClass = "status-idle";
    let badgeText = "IDLE";
    if (p.status === "running") {
      badgeClass = "status-running";
      badgeText = "AUTHENTICATING";
    } else if (p.status === "success") {
      badgeClass = "status-success";
      badgeText = "ISOLATED";
    } else if (p.status === "error") {
      badgeClass = "status-error";
      badgeText = "FAILED";
    }

    head.appendChild(el("span", {
      className: `status-badge ${badgeClass}`,
      text: badgeText,
    }));
    card.appendChild(head);

    const stepper = el("div", { className: "stepper-bar" });
    const steps = [
      { id: "lease", label: "Lease" },
      { id: "fp", label: "Context" },
      { id: "portal", label: "Navigate" },
      { id: "auth", label: "Cookies" },
      { id: "isolated", label: "Disposed" },
    ];

    for (let i = 0; i < steps.length; i++) {
      const stepNum = i + 1;
      let stepClass = "stepper-step";
      if (p.currentStep > stepNum) {
        stepClass += " completed";
      } else if (p.currentStep === stepNum) {
        stepClass += " active";
      }
      stepper.appendChild(el("div", {
        className: stepClass,
        text: steps[i].label,
      }));
    }
    card.appendChild(stepper);

    card.appendChild(el("div", {
      className: "muted font-mono",
      text: p.stepDetail || "Idle",
      attrs: { style: "font-size: 0.73rem; margin-top: 0.35rem; margin-bottom: 0.2rem;" },
    }));

    const details = el("div", { className: "telemetry-details font-mono" });
    const colCtx = el("div");
    colCtx.append(el("strong", { text: "Context ID" }), document.createTextNode(p.contextId || "pending..."));

    const colCookies = el("div");
    colCookies.append(
      el("strong", { text: "Isolated Jar" }),
      document.createTextNode(p.cookies ? `${p.cookies.length} read` : "--"),
    );

    const colStatus = el("div");
    let sepLabel = "--";
    if (p.status === "success") sepLabel = "Isolated";
    else if (p.status === "error") sepLabel = "Error";
    colStatus.append(el("strong", { text: "Separation" }), document.createTextNode(sepLabel));

    details.append(colCtx, colCookies, colStatus);
    card.appendChild(details);

    deck.appendChild(card);
  }
}

function renderPairwiseVerification(report = lastMultiLoginReport) {
  const tbody = $("#ml-pairwise-tbody");
  const section = $("#ml-pairwise-section");
  const jarsGrid = $("#ml-cookie-jars-grid");
  if (!tbody || !section) return;

  const contexts = report?.contexts || [];
  const pairwise = report?.pairwise || [];
  if (contexts.length === 0) return;

  tbody.textContent = "";

  const countByName = new Map(contexts.map((c) => [c.account_name, c.cookies_count ?? (c.cookies?.length || 0)]));
  for (const pair of pairwise) {
    const tr = el("tr");

    const tdPair = el("td");
    tdPair.append(
      el("strong", { text: pair.account_a }),
      document.createTextNode(" ↔ "),
      el("strong", { text: pair.account_b }),
    );

    const tdCtx = el("td", {
      text: `${pair.context_a || "none"} ↔ ${pair.context_b || "none"}`,
      className: "muted",
    });

    const tdCounts = el("td", {
      text: `${countByName.get(pair.account_a) ?? 0} / ${countByName.get(pair.account_b) ?? 0}`,
    });

    const sharedCount = pair.shared_tokens?.length || 0;
    const tdIntersect = el("td");
    tdIntersect.appendChild(el("span", {
      className: `status-badge ${sharedCount === 0 ? "status-success" : "status-error"}`,
      text: sharedCount === 0 ? "0 shared (∅)" : `${sharedCount} shared`,
    }));

    const tdStatus = el("td");
    tdStatus.appendChild(el("span", {
      className: pair.isolated ? "pairwise-verdict-pass" : "status-badge status-error",
      text: pair.isolated ? "PASS — Isolated Contexts" : "FAIL — Isolation Violation",
    }));

    tr.append(tdPair, tdCtx, tdCounts, tdIntersect, tdStatus);
    tbody.appendChild(tr);
  }

  if (jarsGrid) {
    jarsGrid.textContent = "";
    for (const ctx of contexts) {
      const card = el("div", { className: "cookie-jar-card" });

      const header = el("div", { className: "cookie-jar-header" });
      header.append(
        el("strong", { text: ctx.account_name }),
        el("span", { className: "muted", text: ctx.context_id || "no-context" }),
      );
      card.appendChild(header);

      const list = el("div", { className: "cookie-list" });
      if ((ctx.cookies || []).length === 0) {
        list.appendChild(el("div", { className: "muted", text: ctx.error ? `Error: ${ctx.error}` : "No cookies returned for target origin." }));
      } else {
        for (const c of ctx.cookies) {
          const item = el("div", { className: "cookie-item" });
          item.append(
            el("span", { className: "cookie-name", text: c.name }),
            el("span", { className: "cookie-val", text: c.value }),
          );
          list.appendChild(item);
        }
      }
      card.appendChild(list);

      card.appendChild(el("div", {
        className: "muted",
        text: ctx.partition_digest ? `Partition Digest: ${ctx.partition_digest}` : "Partition Digest: --",
        attrs: { style: "font-size: 0.68rem; margin-top: 0.2rem;" },
      }));

      jarsGrid.appendChild(card);
    }
  }

  section.style.display = "block";
}

function initMultiLogin() {
  renderPersonasTable();

  $("#btn-add-persona")?.addEventListener("click", () => {
    const name = prompt("Persona Name:", "Security Reviewer");
    if (!name) return;
    const user = prompt("Account Username:", name.toLowerCase().replace(/\s+/g, "_"));
    if (!user) return;

    personas.push({
      id: `persona-${Date.now()}`,
      name,
      role: "operator",
      username: user,
      password: "SecretPassword123!",
      os: "macOS Sonoma",
      engine: "Pure CDP",
      profileId: null,
      status: "idle",
      sessionId: null,
      cookiesCount: 0,
      contextId: null,
      partitionDigest: null,
      currentStep: 0,
      stepDetail: "Ready to launch isolated context",
      cookies: [],
    });

    renderPersonasTable();
    renderTelemetryDeck();
  });

  $("#btn-multi-login-launch")?.addEventListener("click", async () => {
    if (personas.length === 0) {
      setStatus("Add at least one persona before launching");
      return;
    }
    const targetUrl = $("#ml-target-url")?.value.trim() || "https://seleniumbase.io/simple/login";
    const launchBtn = $("#btn-multi-login-launch");
    if (!launchBtn) return;

    launchBtn.disabled = true;
    launchBtn.textContent = "Running Isolated Contexts…";
    setStatus(`Launching ${personas.length} isolated Pure CDP contexts for ${targetUrl}…`);

    for (const p of personas) {
      p.status = "running";
      p.contextId = null;
      p.partitionDigest = null;
      p.currentStep = 2;
      p.stepDetail = `Creating isolated BrowserContext for ${p.username}`;
      p.cookies = [];
      p.cookiesCount = 0;
    }
    renderTelemetryDeck();

    try {
      const report = await api("/api/v1/multi_login/run", {
        method: "POST",
        body: JSON.stringify({
          target_url: targetUrl,
          selectors: {
            username: $("#ml-user-sel")?.value.trim() || undefined,
            password: $("#ml-pass-sel")?.value.trim() || undefined,
            submit: $("#ml-btn-sel")?.value.trim() || undefined,
          },
          accounts: personas.map((p) => ({
            name: p.name,
            profile_id: p.profileId || undefined,
            username: p.username || undefined,
            password: p.password || undefined,
          })),
        }),
      });

      lastMultiLoginReport = report;
      const contexts = report?.contexts || [];
      for (let i = 0; i < personas.length; i++) {
        const p = personas[i];
        const ctx = contexts[i] || contexts.find((c) => c.account_name === p.name);
        if (!ctx) continue;
        p.contextId = ctx.context_id || null;
        p.cookies = ctx.cookies || [];
        p.cookiesCount = ctx.cookies_count ?? p.cookies.length;
        p.partitionDigest = ctx.partition_digest || null;
        if (ctx.error) {
          p.status = "error";
          p.currentStep = 4;
          p.stepDetail = ctx.error;
        } else {
          p.status = "success";
          p.currentStep = 5;
          p.stepDetail = ctx.authenticated
            ? `Submitted credentials & sealed ${p.cookiesCount} cookie(s)`
            : `Navigated & read ${p.cookiesCount} cookie(s)`;
        }
      }

      renderTelemetryDeck();
      renderPairwiseVerification(report);

      const banner = $("#ml-isolation-banner");
      if (banner) {
        banner.style.display = "flex";
        const span = banner.querySelector("span");
        if (span) {
          span.textContent = report.isolated
            ? `Context Isolation Verified (${report.cookies_count} cookies across ${contexts.length} contexts in ${report.elapsed_ms}ms)`
            : `Isolation Check Reported Issues (${report.errors?.length || 0} error(s))`;
        }
      }
      setStatus(
        report.isolated
          ? `Multi-login complete: ${contexts.length} isolated contexts, ${report.cookies_count} cookies (${report.elapsed_ms}ms).`
          : `Multi-login finished with ${report.errors?.length || 0} error(s) in ${report.elapsed_ms}ms.`,
      );
      refreshSessions();
    } catch (e) {
      for (const p of personas) {
        p.status = "error";
        p.currentStep = 1;
        p.stepDetail = String(e);
      }
      renderTelemetryDeck();
      setStatus(`Multi-login error: ${e}`);
    } finally {
      launchBtn.disabled = false;
      launchBtn.textContent = "Launch Concurrent Sessions";
    }
  });

  $("#ml-btn-verify")?.addEventListener("click", () => {
    if (!lastMultiLoginReport) {
      setStatus("Run Concurrent Sessions first to inspect real context cookies.");
      return;
    }
    renderPairwiseVerification(lastMultiLoginReport);
    setStatus(
      lastMultiLoginReport.isolated
        ? "Cross-context cookie assertion: Verified 0 shared tokens across all isolated contexts."
        : "Cross-context cookie assertion: Isolation issues detected; inspect matrix below.",
    );
  });

  $("#ml-btn-pairwise-reverify")?.addEventListener("click", () => {
    if (!lastMultiLoginReport) {
      setStatus("Run Concurrent Sessions first to inspect real context cookies.");
      return;
    }
    renderPairwiseVerification(lastMultiLoginReport);
    setStatus("Pairwise verification matrix updated from latest Pure CDP run.");
  });
}
