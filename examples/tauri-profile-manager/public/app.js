// src/api.ts
var { invoke } = window.__TAURI__.core;
async function apiBase() {
  return invoke("api_base");
}
var apiTokenPromise = null;
async function apiToken() {
  if (!apiTokenPromise) {
    apiTokenPromise = invoke("api_token").catch((err) => {
      apiTokenPromise = null;
      throw err;
    });
  }
  return apiTokenPromise;
}
async function api(path, options = {}) {
  const [base, token] = await Promise.all([apiBase(), apiToken()]);
  const headers = new Headers({ "content-type": "application/json" });
  if (options.headers) {
    for (const [key, value] of new Headers(options.headers)) {
      headers.set(key, value);
    }
  }
  headers.set("Authorization", `Bearer ${token}`);
  const res = await fetch(`${base}${path}`, { ...options, headers });
  const body = await res.json().catch(() => ({}));
  if (!res.ok || body.status && body.status.error_code) {
    const msg = body.status?.message || `HTTP ${res.status}`;
    throw new Error(msg);
  }
  return body.data;
}

// src/dom.ts
function $(sel) {
  return document.querySelector(sel);
}
function el(tag, { className, text, attrs } = {}) {
  const node = document.createElement(tag);
  if (className)
    node.className = className;
  if (text != null)
    node.textContent = text;
  if (attrs) {
    for (const [key, value] of Object.entries(attrs)) {
      node.setAttribute(key, value);
    }
  }
  return node;
}
function setFieldVal(sel, val) {
  const node = $(sel);
  if (node)
    node.value = val == null ? "" : String(val);
}
function getFieldVal(sel) {
  return $(sel)?.value ?? "";
}
function setStatus(msg) {
  const statusEl = $("#status");
  if (statusEl)
    statusEl.textContent = msg;
}

// src/fingerprint.ts
var STATE_MODES = [
  ["", "Keep what is typed (the browser's own where nothing is)"],
  ["natural", "Natural (ignore what is typed)"],
  ["random", "Random (draw what is not typed)"]
];
var STATE_MODES_WITH_OFF = [
  ...STATE_MODES,
  ["off", "Off (turn the API off)"]
];
var CANVAS_MODES = [
  ["", "Keep the profile's policy"],
  ["Natural", "Natural (no noise)"],
  ["Persistent", "Persistent (per seed)"],
  ["Random", "Random (per session)"],
  ["Low", "Low"]
];
var POPUP_MODES = [
  ["", "Answer with the position, if one is typed"],
  ["Prompt", "Prompt (the browser asks)"],
  ["Block", "Block (deny the request)"]
];
var DIMENSION_SETTINGS = {
  navigator_masking: [
    "user_agent",
    "platform",
    "hardware_concurrency",
    "device_memory",
    "max_touch_points",
    "vendor"
  ],
  localization_masking: ["locale", "languages", "accept_languages"],
  timezone_masking: ["timezone"],
  screen_masking: ["screen", "pixel_ratio", "color_depth"],
  graphics_masking: ["webgl"],
  fonts_masking: ["fonts"],
  media_devices_masking: ["media_devices"],
  webrtc_masking: ["webrtc"],
  geolocation_masking: ["geolocation"]
};
var CAN_BE_OFF = new Set(["media_devices_masking", "webrtc_masking", "geolocation_masking"]);
function fillSelect(sel, modes) {
  sel.textContent = "";
  for (const [value, label] of modes) {
    sel.appendChild(el("option", { text: label, attrs: { value } }));
  }
}
function fillFlagSelects() {
  for (const sel of document.querySelectorAll("select.masking-flag")) {
    const flag = sel.dataset.flag ?? "";
    fillSelect(sel, CAN_BE_OFF.has(flag) ? STATE_MODES_WITH_OFF : STATE_MODES);
  }
  for (const sel of document.querySelectorAll("select.canvas-flag")) {
    fillSelect(sel, CANVAS_MODES);
  }
  for (const sel of document.querySelectorAll("select.popup-flag")) {
    fillSelect(sel, POPUP_MODES);
  }
}
function fpText(id) {
  const v = getFieldVal(id).trim();
  return v || undefined;
}
function fpNum(id) {
  const v = getFieldVal(id).trim();
  return v ? Number(v) : undefined;
}
var FORM_FINGERPRINT_KEYS = [
  "os_type",
  "platform",
  "hardware_concurrency",
  "device_memory",
  "max_touch_points",
  "vendor",
  "languages",
  "accept_languages",
  "timezone",
  "screen",
  "pixel_ratio",
  "color_depth",
  "webgl",
  "media_devices",
  "fonts",
  "webrtc",
  "seed"
];
var FORM_POLICY_KEYS = ["webrtc_policy", "canvas_noise"];
function withoutFormFields(existing) {
  const kept = { ...existing || {} };
  for (const key of FORM_FINGERPRINT_KEYS)
    delete kept[key];
  for (const sel of document.querySelectorAll("select.masking-flag")) {
    if (!sel.value)
      continue;
    const flag = sel.dataset.flag ?? "";
    for (const key of DIMENSION_SETTINGS[flag] || [])
      delete kept[key];
  }
  if (kept.policy) {
    kept.policy = Object.fromEntries(Object.entries(kept.policy).filter(([key]) => !FORM_POLICY_KEYS.includes(key)));
  }
  return kept;
}
function applyState(fp, flag, state) {
  for (const key of DIMENSION_SETTINGS[flag] || []) {
    if (state === "natural")
      delete fp[key];
    else if (state === "random")
      fp[key] ??= "random";
    else if (state === "off")
      fp[key] = "off";
  }
}
function buildFingerprint(existing) {
  if (!$("#masking-enabled")?.checked)
    return;
  const fp = {};
  const os = fpText("#fp-os");
  if (os)
    fp.os_type = os;
  const platform = fpText("#fp-platform");
  if (platform)
    fp.platform = platform;
  const cores = fpNum("#fp-cores");
  if (cores != null)
    fp.hardware_concurrency = cores;
  const memory = fpNum("#fp-memory");
  if (memory != null)
    fp.device_memory = memory;
  const touch = fpNum("#fp-touch");
  if (touch != null)
    fp.max_touch_points = touch;
  const vendor = fpText("#fp-vendor");
  if (vendor)
    fp.vendor = vendor;
  const languages = fpText("#fp-languages");
  if (languages)
    fp.languages = languages;
  const accept = fpText("#fp-accept");
  if (accept)
    fp.accept_languages = accept;
  const timezone = fpText("#fp-timezone");
  if (timezone)
    fp.timezone = timezone;
  const screenW = fpNum("#fp-screen-w");
  const screenH = fpNum("#fp-screen-h");
  if (screenW != null || screenH != null) {
    fp.screen = { width: screenW ?? 1920, height: screenH ?? 1080 };
  }
  const pixelRatio = fpNum("#fp-pixel-ratio");
  if (pixelRatio != null)
    fp.pixel_ratio = pixelRatio;
  const colorDepth = fpNum("#fp-color-depth");
  if (colorDepth != null)
    fp.color_depth = colorDepth;
  const webgl = {};
  const webglVendor = fpText("#fp-webgl-vendor");
  if (webglVendor)
    webgl.vendor = webglVendor;
  const webglRenderer = fpText("#fp-webgl-renderer");
  if (webglRenderer)
    webgl.renderer = webglRenderer;
  if (Object.keys(webgl).length > 0)
    fp.webgl = webgl;
  const audioIn = fpNum("#fp-audio-in");
  const audioOut = fpNum("#fp-audio-out");
  const videoIn = fpNum("#fp-video-in");
  if (audioIn != null || audioOut != null || videoIn != null) {
    fp.media_devices = {
      audio_inputs: audioIn ?? 0,
      audio_outputs: audioOut ?? 0,
      video_inputs: videoIn ?? 0
    };
  }
  const fontsRaw = getFieldVal("#fp-fonts").trim();
  if (fontsRaw) {
    fp.fonts = fontsRaw.split(`
`).map((f) => f.trim()).filter(Boolean);
  }
  const webrtc = {};
  const webrtcPublic = fpText("#fp-webrtc-public");
  if (webrtcPublic)
    webrtc.public_ip = webrtcPublic;
  const webrtcLocal = fpText("#fp-webrtc-local");
  if (webrtcLocal)
    webrtc.local_ip = webrtcLocal;
  if (Object.keys(webrtc).length > 0)
    fp.webrtc = webrtc;
  const seed = fpNum("#fp-seed");
  if (seed != null)
    fp.seed = seed;
  const policy = {};
  const webrtcPolicy = fpText("#fp-webrtc-policy");
  if (webrtcPolicy)
    policy.webrtc_policy = webrtcPolicy;
  const canvas = fpText("#flag-canvas");
  if (canvas)
    policy.canvas_noise = canvas;
  if (Object.keys(policy).length > 0)
    fp.policy = policy;
  for (const sel of document.querySelectorAll("select.masking-flag")) {
    applyState(fp, sel.dataset.flag ?? "", sel.value);
  }
  const popup = fpText("#flag-geo-popup");
  if (popup === "Block")
    fp.geolocation = "off";
  else if (popup === "Prompt")
    delete fp.geolocation;
  const kept = withoutFormFields(existing);
  const merged = { ...kept, ...fp };
  if (kept.policy || fp.policy)
    merged.policy = { ...kept.policy, ...fp.policy };
  return Object.keys(merged).length > 0 ? merged : undefined;
}
function stateOf(fp, flag) {
  const keys = DIMENSION_SETTINGS[flag] || [];
  if (CAN_BE_OFF.has(flag) && keys.length > 0 && keys.every((key) => fp?.[key] === "off")) {
    return "off";
  }
  return "";
}
function fillFingerprint(fp) {
  const enabled = Boolean(fp);
  const maskingCheck = $("#masking-enabled");
  const maskingDetails = $("#masking-details");
  if (maskingCheck)
    maskingCheck.checked = enabled;
  if (maskingDetails)
    maskingDetails.open = enabled;
  const mediaDevices = fp?.media_devices && typeof fp.media_devices === "object" ? fp.media_devices : undefined;
  const webrtc = fp?.webrtc && typeof fp.webrtc === "object" ? fp.webrtc : undefined;
  setFieldVal("#fp-os", fp?.os_type);
  setFieldVal("#fp-platform", fp?.platform);
  setFieldVal("#fp-cores", fp?.hardware_concurrency);
  setFieldVal("#fp-memory", fp?.device_memory);
  setFieldVal("#fp-touch", fp?.max_touch_points);
  setFieldVal("#fp-vendor", fp?.vendor);
  setFieldVal("#fp-languages", fp?.languages);
  setFieldVal("#fp-accept", fp?.accept_languages);
  setFieldVal("#fp-timezone", fp?.timezone);
  setFieldVal("#fp-screen-w", fp?.screen?.width);
  setFieldVal("#fp-screen-h", fp?.screen?.height);
  setFieldVal("#fp-pixel-ratio", fp?.pixel_ratio);
  setFieldVal("#fp-color-depth", fp?.color_depth);
  setFieldVal("#fp-webgl-vendor", fp?.webgl?.vendor);
  setFieldVal("#fp-webgl-renderer", fp?.webgl?.renderer);
  setFieldVal("#fp-audio-in", mediaDevices?.audio_inputs);
  setFieldVal("#fp-audio-out", mediaDevices?.audio_outputs);
  setFieldVal("#fp-video-in", mediaDevices?.video_inputs);
  setFieldVal("#fp-fonts", Array.isArray(fp?.fonts) ? fp.fonts.join(`
`) : "");
  setFieldVal("#fp-webrtc-policy", fp?.policy?.webrtc_policy);
  setFieldVal("#fp-webrtc-public", webrtc?.public_ip);
  setFieldVal("#fp-webrtc-local", webrtc?.local_ip);
  setFieldVal("#fp-seed", fp?.seed);
  for (const sel of document.querySelectorAll("select.masking-flag")) {
    sel.value = stateOf(fp, sel.dataset.flag ?? "");
  }
  setFieldVal("#flag-canvas", fp?.policy?.canvas_noise);
  setFieldVal("#flag-geo-popup", fp?.geolocation === "off" ? "Block" : "");
}

// src/orchestrator.ts
var personas = [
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
    cookies: []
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
    cookies: []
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
    cookies: []
  }
];
var lastReport = null;
function personaCount() {
  return personas.length;
}
function renderPersonasTable(onCountChange) {
  const tbody = $("#ml-persona-tbody");
  if (!tbody)
    return;
  tbody.textContent = "";
  for (const p of personas) {
    const tr = el("tr");
    const tdName = el("td", { text: p.name });
    tdName.style.fontWeight = "500";
    const tdRole = el("td");
    tdRole.appendChild(el("span", {
      className: `role-badge role-${p.role}`,
      text: p.role.toUpperCase()
    }));
    const tdUser = el("td", { className: "font-mono", text: p.username });
    const tdEngine = el("td", { className: "muted", text: `${p.engine} (${p.os})` });
    const tdAction = el("td");
    const delBtn = el("button", {
      className: "secondary compact-btn",
      text: "Remove",
      attrs: { type: "button" }
    });
    delBtn.addEventListener("click", () => {
      personas = personas.filter((x) => x.id !== p.id);
      renderPersonasTable(onCountChange);
      renderTelemetryDeck();
    });
    tdAction.appendChild(delBtn);
    tr.append(tdName, tdRole, tdUser, tdEngine, tdAction);
    tbody.appendChild(tr);
  }
  onCountChange();
}
function renderTelemetryDeck() {
  const deck = $("#ml-telemetry-deck");
  const count = $("#ml-active-count");
  if (!deck || !count)
    return;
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
      text: p.role.toUpperCase()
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
    head.appendChild(el("span", { className: `status-badge ${badgeClass}`, text: badgeText }));
    card.appendChild(head);
    const stepper = el("div", { className: "stepper-bar" });
    const steps = [
      { id: "lease", label: "Lease" },
      { id: "fp", label: "Context" },
      { id: "portal", label: "Navigate" },
      { id: "auth", label: "Cookies" },
      { id: "isolated", label: "Disposed" }
    ];
    for (let i = 0;i < steps.length; i++) {
      const step = steps[i];
      if (!step)
        continue;
      const stepNum = i + 1;
      let stepClass = "stepper-step";
      if (p.currentStep > stepNum)
        stepClass += " completed";
      else if (p.currentStep === stepNum)
        stepClass += " active";
      stepper.appendChild(el("div", { className: stepClass, text: step.label }));
    }
    card.appendChild(stepper);
    card.appendChild(el("div", {
      className: "telemetry-step-detail font-mono",
      text: p.stepDetail || "Idle"
    }));
    const details = el("div", { className: "telemetry-details font-mono" });
    const colCtx = el("div");
    colCtx.append(el("strong", { text: "Context ID" }), document.createTextNode(p.contextId || "pending..."));
    const colCookies = el("div");
    colCookies.append(el("strong", { text: "Isolated Jar" }), document.createTextNode(p.cookies ? `${p.cookies.length} read` : "--"));
    const colStatus = el("div");
    let sepLabel = "--";
    if (p.status === "success")
      sepLabel = "Isolated";
    else if (p.status === "error")
      sepLabel = "Error";
    colStatus.append(el("strong", { text: "Separation" }), document.createTextNode(sepLabel));
    details.append(colCtx, colCookies, colStatus);
    card.appendChild(details);
    deck.appendChild(card);
  }
}
function renderPairwiseVerification(report = lastReport) {
  const tbody = $("#ml-pairwise-tbody");
  const section = $("#ml-pairwise-section");
  const jarsGrid = $("#ml-cookie-jars-grid");
  if (!tbody || !section)
    return;
  const contexts = report?.contexts || [];
  const pairwise = report?.pairwise || [];
  if (contexts.length === 0)
    return;
  tbody.textContent = "";
  const countByName = new Map(contexts.map((c) => [c.account_name, c.cookies_count ?? (c.cookies?.length || 0)]));
  for (const pair of pairwise) {
    const tr = el("tr");
    const tdPair = el("td");
    tdPair.append(el("strong", { text: pair.account_a }), document.createTextNode(" ↔ "), el("strong", { text: pair.account_b }));
    const tdCtx = el("td", {
      text: `${pair.context_a || "none"} ↔ ${pair.context_b || "none"}`,
      className: "muted"
    });
    const tdCounts = el("td", {
      text: `${countByName.get(pair.account_a) ?? 0} / ${countByName.get(pair.account_b) ?? 0}`
    });
    const sharedCount = pair.shared_tokens?.length || 0;
    const tdIntersect = el("td");
    tdIntersect.appendChild(el("span", {
      className: `status-badge ${sharedCount === 0 ? "status-success" : "status-error"}`,
      text: sharedCount === 0 ? "0 shared (∅)" : `${sharedCount} shared`
    }));
    const tdStatus = el("td");
    tdStatus.appendChild(el("span", {
      className: pair.isolated ? "pairwise-verdict-pass" : "status-badge status-error",
      text: pair.isolated ? "PASS: Isolated Contexts" : "FAIL: Isolation Violation"
    }));
    tr.append(tdPair, tdCtx, tdCounts, tdIntersect, tdStatus);
    tbody.appendChild(tr);
  }
  if (jarsGrid) {
    jarsGrid.textContent = "";
    for (const ctx of contexts) {
      const card = el("div", { className: "cookie-jar-card" });
      const header = el("div", { className: "cookie-jar-header" });
      header.append(el("strong", { text: ctx.account_name }), el("span", { className: "muted", text: ctx.context_id || "no-context" }));
      card.appendChild(header);
      const list = el("div", { className: "cookie-list" });
      if ((ctx.cookies || []).length === 0) {
        list.appendChild(el("div", {
          className: "muted",
          text: ctx.error ? `Error: ${ctx.error}` : "No cookies returned for target origin."
        }));
      } else {
        for (const c of ctx.cookies || []) {
          const item = el("div", { className: "cookie-item" });
          item.append(el("span", { className: "cookie-name", text: c.name }), el("span", { className: "cookie-val", text: c.value }));
          list.appendChild(item);
        }
      }
      card.appendChild(list);
      card.appendChild(el("div", {
        className: "cookie-digest",
        text: ctx.partition_digest ? `Partition Digest: ${ctx.partition_digest}` : "Partition Digest: --"
      }));
      jarsGrid.appendChild(card);
    }
  }
  section.style.display = "block";
}
function initLoginOrchestrator({ onCountChange, onSessionsChange }) {
  renderPersonasTable(onCountChange);
  $("#btn-add-persona")?.addEventListener("click", () => {
    const name = prompt("Persona Name:", "Security Reviewer");
    if (!name)
      return;
    const user = prompt("Account Username:", name.toLowerCase().replace(/\s+/g, "_"));
    if (!user)
      return;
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
      cookies: []
    });
    renderPersonasTable(onCountChange);
    renderTelemetryDeck();
  });
  $("#btn-multi-login-launch")?.addEventListener("click", async () => {
    if (personas.length === 0) {
      setStatus("Add at least one persona before launching");
      return;
    }
    const targetUrl = getFieldVal("#ml-target-url").trim() || "https://seleniumbase.io/simple/login";
    const launchBtn = $("#btn-multi-login-launch");
    if (!launchBtn)
      return;
    launchBtn.disabled = true;
    launchBtn.textContent = "Running Isolated Contexts...";
    setStatus(`Launching ${personas.length} isolated Pure CDP contexts for ${targetUrl}...`);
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
            username: getFieldVal("#ml-user-sel").trim() || undefined,
            password: getFieldVal("#ml-pass-sel").trim() || undefined,
            submit: getFieldVal("#ml-btn-sel").trim() || undefined
          },
          accounts: personas.map((p) => ({
            name: p.name,
            profile_id: p.profileId || undefined,
            username: p.username || undefined,
            password: p.password || undefined
          }))
        })
      });
      lastReport = report;
      const contexts = report?.contexts || [];
      for (let i = 0;i < personas.length; i++) {
        const p = personas[i];
        if (!p)
          continue;
        const ctx = contexts[i] || contexts.find((c) => c.account_name === p.name);
        if (!ctx)
          continue;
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
          p.stepDetail = ctx.authenticated ? `Submitted credentials & sealed ${p.cookiesCount} cookie(s)` : `Navigated & read ${p.cookiesCount} cookie(s)`;
        }
      }
      renderTelemetryDeck();
      renderPairwiseVerification(report);
      const banner = $("#ml-isolation-banner");
      if (banner) {
        banner.style.display = "flex";
        const span = banner.querySelector("span");
        if (span) {
          span.textContent = report.isolated ? `Context Isolation Verified (${report.cookies_count} cookies across ${contexts.length} contexts in ${report.elapsed_ms}ms)` : `Isolation Check Reported Issues (${report.errors?.length || 0} error(s))`;
        }
      }
      setStatus(report.isolated ? `Concurrent login complete: ${contexts.length} isolated contexts, ${report.cookies_count} cookies (${report.elapsed_ms}ms).` : `Concurrent login finished with ${report.errors?.length || 0} error(s) in ${report.elapsed_ms}ms.`);
      onSessionsChange();
    } catch (e) {
      for (const p of personas) {
        p.status = "error";
        p.currentStep = 1;
        p.stepDetail = String(e);
      }
      renderTelemetryDeck();
      setStatus(`Concurrent login error: ${String(e)}`);
    } finally {
      launchBtn.disabled = false;
      launchBtn.textContent = "Launch Concurrent Sessions";
    }
  });
  $("#ml-btn-verify")?.addEventListener("click", () => {
    if (!lastReport) {
      setStatus("Run Concurrent Sessions first to inspect real context cookies.");
      return;
    }
    renderPairwiseVerification(lastReport);
    setStatus(lastReport.isolated ? "Cross-context cookie assertion: Verified 0 shared tokens across all isolated contexts." : "Cross-context cookie assertion: Isolation issues detected; inspect matrix below.");
  });
  $("#ml-btn-pairwise-reverify")?.addEventListener("click", () => {
    if (!lastReport) {
      setStatus("Run Concurrent Sessions first to inspect real context cookies.");
      return;
    }
    renderPairwiseVerification(lastReport);
    setStatus("Pairwise verification matrix updated from latest Pure CDP run.");
  });
}

// src/shell.ts
var THEME_STORAGE_KEY = "sbrs_pm_theme";
var SIDEBAR_STORAGE_KEY = "sbrs_pm_sidebar_collapsed";
var VIEW_TITLES = {
  all: "Profile Manager",
  sessions: "Running Sessions",
  orchestrator: "Login Orchestrator",
  org: "Folders & Tags",
  tools: "Tools & Security"
};
var VIEW_NAV_IDS = {
  all: "#nav-all",
  sessions: "#nav-sessions",
  orchestrator: "#nav-orchestrator",
  org: "#nav-org",
  tools: "#nav-tools"
};
var DIALOG_TABS = [
  ["#tab-overview", "#panel-overview"],
  ["#tab-network", "#panel-network"],
  ["#tab-storage", "#panel-storage"],
  ["#tab-masking", "#panel-masking"]
];
var activeView = "all";
var isMobileMenuOpen = false;
var desktopCollapsed = false;
var compactViewportQuery = window.matchMedia("(max-width: 1119px)");
var mobileViewportQuery = window.matchMedia("(max-width: 759px)");
function setActiveView(view) {
  activeView = VIEW_TITLES[view] ? view : "all";
  const titleEl = $("#page-title");
  if (titleEl)
    titleEl.textContent = VIEW_TITLES[activeView] ?? "Profile Manager";
  for (const [key, sel] of Object.entries(VIEW_NAV_IDS)) {
    const btn = $(sel);
    if (!btn)
      continue;
    const active = key === activeView;
    btn.classList.toggle("is-active", active);
    if (active)
      btn.setAttribute("aria-current", "page");
    else
      btn.removeAttribute("aria-current");
  }
  for (const section of document.querySelectorAll("[data-view-section]")) {
    const sec = section.dataset.viewSection;
    if (activeView === "all") {
      section.hidden = false;
    } else if (activeView === "profiles") {
      section.hidden = sec !== "profiles";
    } else {
      section.hidden = sec !== activeView;
    }
  }
}
function syncCollapseState() {
  const appShell = $("#app-shell");
  const collapseBtn = $("#sidebar-collapse");
  if (!appShell)
    return;
  const effectiveCollapsed = !mobileViewportQuery.matches && desktopCollapsed;
  appShell.classList.toggle("is-sidebar-collapsed", effectiveCollapsed);
  if (collapseBtn) {
    collapseBtn.setAttribute("aria-expanded", String(!effectiveCollapsed));
    const label = effectiveCollapsed ? "Expand navigation rail" : "Collapse navigation rail";
    collapseBtn.setAttribute("aria-label", label);
    collapseBtn.title = label;
  }
}
function openMobileMenu() {
  const sidebar = $("#app-sidebar");
  const backdrop = $("#sidebar-backdrop");
  const openBtn = $("#mobile-menu-open");
  const closeBtn = $("#mobile-menu-close");
  const mainCol = $("#app-main-column");
  if (!sidebar || !mobileViewportQuery.matches)
    return;
  isMobileMenuOpen = true;
  sidebar.classList.add("is-mobile-open");
  sidebar.setAttribute("role", "dialog");
  sidebar.setAttribute("aria-modal", "true");
  sidebar.inert = false;
  if (mainCol)
    mainCol.inert = true;
  if (backdrop)
    backdrop.hidden = false;
  openBtn?.setAttribute("aria-expanded", "true");
  (closeBtn || sidebar.querySelector(".nav-item"))?.focus();
}
function closeMobileMenu(restoreFocus = true) {
  const sidebar = $("#app-sidebar");
  const backdrop = $("#sidebar-backdrop");
  const openBtn = $("#mobile-menu-open");
  const mainCol = $("#app-main-column");
  if (!sidebar || !isMobileMenuOpen)
    return;
  isMobileMenuOpen = false;
  sidebar.classList.remove("is-mobile-open");
  sidebar.removeAttribute("role");
  sidebar.removeAttribute("aria-modal");
  sidebar.inert = mobileViewportQuery.matches;
  if (mainCol)
    mainCol.inert = false;
  if (backdrop)
    backdrop.hidden = true;
  openBtn?.setAttribute("aria-expanded", "false");
  if (restoreFocus)
    openBtn?.focus();
}
function applyTheme(theme) {
  const isDark = theme === "dark";
  if (isDark) {
    document.documentElement.setAttribute("data-theme", "dark");
  } else {
    document.documentElement.removeAttribute("data-theme");
  }
  const meta = document.querySelector('meta[name="color-scheme"]');
  if (meta)
    meta.content = isDark ? "dark" : "light";
  try {
    window.localStorage.setItem(THEME_STORAGE_KEY, isDark ? "dark" : "light");
  } catch {}
  const toggle = $("#theme-toggle");
  const label = $("#theme-toggle-label");
  if (toggle) {
    toggle.setAttribute("aria-pressed", String(isDark));
    toggle.setAttribute("aria-label", isDark ? "Switch to light theme" : "Switch to dark theme");
    toggle.title = isDark ? "Switch to light theme" : "Switch to dark theme";
  }
  if (label)
    label.textContent = isDark ? "Light" : "Dark";
}
function initShellChrome() {
  let savedTheme = "light";
  try {
    savedTheme = window.localStorage.getItem(THEME_STORAGE_KEY) || "light";
  } catch {}
  applyTheme(savedTheme);
  $("#theme-toggle")?.addEventListener("click", () => {
    const next = document.documentElement.getAttribute("data-theme") === "dark" ? "light" : "dark";
    applyTheme(next);
  });
  window.addEventListener("storage", (event) => {
    if (event.key === THEME_STORAGE_KEY && (event.newValue === "dark" || event.newValue === "light")) {
      applyTheme(event.newValue);
    }
  });
  try {
    const savedCollapse = window.localStorage.getItem(SIDEBAR_STORAGE_KEY);
    if (savedCollapse === "true" || savedCollapse === "false") {
      desktopCollapsed = savedCollapse === "true";
    } else {
      desktopCollapsed = compactViewportQuery.matches && !mobileViewportQuery.matches;
    }
  } catch {
    desktopCollapsed = compactViewportQuery.matches && !mobileViewportQuery.matches;
  }
  syncCollapseState();
  $("#sidebar-collapse")?.addEventListener("click", () => {
    desktopCollapsed = !desktopCollapsed;
    syncCollapseState();
    try {
      window.localStorage.setItem(SIDEBAR_STORAGE_KEY, String(desktopCollapsed));
    } catch {}
  });
  $("#sidebar-workspace-btn")?.addEventListener("click", () => {
    desktopCollapsed = false;
    syncCollapseState();
    $("#workspace-select")?.focus();
  });
  $("#mobile-menu-open")?.addEventListener("click", () => {
    if (isMobileMenuOpen)
      closeMobileMenu(true);
    else
      openMobileMenu();
  });
  $("#mobile-menu-close")?.addEventListener("click", () => closeMobileMenu(true));
  $("#sidebar-backdrop")?.addEventListener("click", () => closeMobileMenu(true));
  const syncViewportLayout = () => {
    const sidebar = $("#app-sidebar");
    const mainCol = $("#app-main-column");
    const backdrop = $("#sidebar-backdrop");
    if (!sidebar)
      return;
    if (!mobileViewportQuery.matches) {
      isMobileMenuOpen = false;
      sidebar.classList.remove("is-mobile-open");
      sidebar.removeAttribute("role");
      sidebar.removeAttribute("aria-modal");
      sidebar.inert = false;
      if (mainCol)
        mainCol.inert = false;
      if (backdrop)
        backdrop.hidden = true;
      $("#mobile-menu-open")?.setAttribute("aria-expanded", "false");
    } else {
      sidebar.inert = !isMobileMenuOpen;
      if (mainCol)
        mainCol.inert = isMobileMenuOpen;
    }
    syncCollapseState();
  };
  mobileViewportQuery.addEventListener("change", syncViewportLayout);
  compactViewportQuery.addEventListener("change", syncViewportLayout);
  syncViewportLayout();
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && isMobileMenuOpen) {
      event.preventDefault();
      closeMobileMenu(true);
    }
  });
  for (const [view, sel] of Object.entries(VIEW_NAV_IDS)) {
    $(sel)?.addEventListener("click", () => {
      setActiveView(view);
      closeMobileMenu(false);
    });
  }
  setActiveView("all");
}
function activateDialogTab(tabSel) {
  for (const [tSel, pSel] of DIALOG_TABS) {
    const tab = $(tSel);
    const panel = $(pSel);
    const active = tSel === tabSel;
    if (tab) {
      tab.classList.toggle("is-active", active);
      tab.setAttribute("aria-selected", String(active));
      tab.tabIndex = active ? 0 : -1;
    }
    if (panel)
      panel.hidden = !active;
  }
}
function initProfileDialogTabs() {
  DIALOG_TABS.forEach(([tSel], index) => {
    const tab = $(tSel);
    if (!tab)
      return;
    tab.addEventListener("click", () => activateDialogTab(tSel));
    tab.addEventListener("keydown", (event) => {
      let nextIdx = null;
      if (event.key === "ArrowRight")
        nextIdx = (index + 1) % DIALOG_TABS.length;
      else if (event.key === "ArrowLeft")
        nextIdx = (index - 1 + DIALOG_TABS.length) % DIALOG_TABS.length;
      else if (event.key === "Home")
        nextIdx = 0;
      else if (event.key === "End")
        nextIdx = DIALOG_TABS.length - 1;
      if (nextIdx === null)
        return;
      event.preventDefault();
      const targetPair = DIALOG_TABS[nextIdx];
      if (!targetPair)
        return;
      activateDialogTab(targetPair[0]);
      $(targetPair[0])?.focus();
    });
  });
}

// src/tools.ts
var userSessionToken = null;
async function refreshWorkspaces() {
  const select = $("#workspace-select");
  if (!select)
    return;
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
    setStatus(`Workspace refresh failed: ${String(e)}`);
  }
}
function initWorkspaceControls() {
  $("#workspace-form")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const input = $("#new-workspace");
    const name = input?.value.trim() ?? "";
    if (!name)
      return;
    try {
      const created = await api("/api/v1/workspaces", {
        method: "POST",
        body: JSON.stringify({ name })
      });
      if (input)
        input.value = "";
      await refreshWorkspaces();
      const select = $("#workspace-select");
      if (created?.id && select) {
        select.value = created.id;
      }
      setStatus(`Created workspace ${name}`);
    } catch (err) {
      setStatus(`Create workspace failed: ${String(err)}`);
    }
  });
}
async function refreshBrowserCores() {
  const list = $("#browser-cores-list");
  if (!list)
    return;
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
      row.append(el("strong", { text: core.id }), el("span", { className: "tag", text: `${core.kind} · ${core.source}` }), el("span", { className: "muted font-mono", text: core.path }));
      if (core.source === "managed") {
        const delBtn = el("button", {
          className: "danger",
          text: "Delete",
          attrs: { type: "button", "aria-label": `Delete managed core ${core.id}` }
        });
        delBtn.addEventListener("click", async () => {
          try {
            await api(`/api/v1/delete_browser_core?id=${encodeURIComponent(core.id)}`, {
              method: "DELETE"
            });
            setStatus(`Deleted browser core ${core.id}`);
            refreshBrowserCores();
          } catch (err) {
            setStatus(`Delete core failed: ${String(err)}`);
          }
        });
        row.appendChild(delBtn);
      }
      li.appendChild(row);
      list.appendChild(li);
    }
  } catch (err) {
    setStatus(`Browser cores refresh failed: ${String(err)}`);
  }
}
function initBrowserCores() {
  $("#refresh-cores")?.addEventListener("click", () => void refreshBrowserCores());
  $("#load-core-form")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const id = getFieldVal("#core-id").trim();
    const kind = getFieldVal("#core-kind");
    const path = getFieldVal("#core-path").trim();
    const url = getFieldVal("#core-url").trim();
    if (!id || !path && !url) {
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
          url: url || undefined
        })
      });
      $("#load-core-form")?.reset();
      setStatus(`Loaded browser core ${id}`);
      refreshBrowserCores();
    } catch (err) {
      setStatus(`Load browser core failed: ${String(err)}`);
    }
  });
}
function initToolsAndSecurity(getSelectedIds, onProfilesChange) {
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
        body: JSON.stringify({ profile_ids: selectedIds, script })
      });
      const resEl = $("#run-script-result");
      if (resEl)
        resEl.textContent = JSON.stringify(data, null, 2);
      setStatus("Script run complete");
    } catch (err) {
      setStatus(`Script run failed: ${String(err)}`);
    }
  });
  $("#stop-script")?.addEventListener("click", async () => {
    setStatus("Stopping running scripts...");
    try {
      const data = await api("/api/v1/script_runner/stop", {
        method: "POST",
        body: JSON.stringify({})
      });
      const resEl = $("#run-script-result");
      if (resEl)
        resEl.textContent = JSON.stringify(data, null, 2);
      setStatus(data?.stopped ? `Stopped ${data.cancelled_count ?? 0} script task(s)` : "No active script runner tasks");
    } catch (err) {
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
      const data = await api("/api/v1/profiles/import", { method: "POST", body: raw });
      setStatus(`Imported ${data?.name || "profile"}`);
      setFieldVal("#import-profile-json", "");
      onProfilesChange();
    } catch (err) {
      setStatus(`Import failed: ${String(err)}`);
    }
  });
  $("#proxy-form")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const payload = {
      type: getFieldVal("#proxy-type"),
      host: getFieldVal("#proxy-host").trim(),
      port: Number(getFieldVal("#proxy-port")),
      username: getFieldVal("#proxy-username") || undefined,
      password: getFieldVal("#proxy-password") || undefined
    };
    setStatus("Validating proxy...");
    try {
      const data = await api("/api/v1/proxy/validate", { method: "POST", body: JSON.stringify(payload) });
      const resEl = $("#proxy-result");
      if (resEl)
        resEl.textContent = JSON.stringify(data, null, 2);
      setStatus("Proxy validation complete");
    } catch (err) {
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
      if (resEl)
        resEl.textContent = JSON.stringify(data, null, 2);
      setStatus(`Exported cookies for ${id}`);
    } catch (err) {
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
    let cookies;
    try {
      cookies = JSON.parse(raw);
    } catch (err) {
      setStatus(`Invalid cookies JSON: ${String(err)}`);
      return;
    }
    try {
      await api("/api/v1/cookie_import", { method: "POST", body: JSON.stringify({ profile_id: id, cookies }) });
      setStatus("Cookies imported");
      setFieldVal("#import-cookies-json", "");
    } catch (err) {
      setStatus(`Cookie import failed: ${String(err)}`);
    }
  });
  $("#export-bookmarks")?.addEventListener("click", async () => {
    const profileId = getFieldVal("#bookmark-profile-id").trim();
    try {
      const data = await api("/api/v1/bookmarks/export", {
        method: "POST",
        body: JSON.stringify({ profile_id: profileId || undefined })
      });
      const resEl = $("#bookmarks-result");
      if (resEl)
        resEl.textContent = JSON.stringify(data, null, 2);
      setStatus(`Exported ${data?.bookmarks?.length ?? 0} bookmark(s)`);
    } catch (err) {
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
    let bookmarks;
    try {
      bookmarks = JSON.parse(raw);
    } catch (err) {
      setStatus(`Invalid bookmarks JSON: ${String(err)}`);
      return;
    }
    try {
      const data = await api("/api/v1/bookmarks/import", {
        method: "POST",
        body: JSON.stringify({ profile_id: profileId || undefined, bookmarks })
      });
      const resEl = $("#bookmarks-result");
      if (resEl)
        resEl.textContent = JSON.stringify(data, null, 2);
      setFieldVal("#import-bookmarks-json", "");
      setStatus(`Imported ${data?.imported ?? 0} bookmark(s)`);
    } catch (err) {
      setStatus(`Bookmark import failed: ${String(err)}`);
    }
  });
  $("#auth-signin-form")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const username = getFieldVal("#auth-username").trim();
    const password = getFieldVal("#auth-password");
    const totpCode = getFieldVal("#auth-totp").trim();
    try {
      const data = await api("/api/v1/user/signin", {
        method: "POST",
        body: JSON.stringify({
          username,
          password,
          totp_code: totpCode || undefined
        })
      });
      userSessionToken = data?.token || null;
      setFieldVal("#auth-password", "");
      setFieldVal("#auth-totp", "");
      const status = $("#auth-status");
      if (status) {
        status.textContent = `Signed in as ${data.username} (expires in ${data.expires_in}s, 2FA ${data.totp_enabled ? "enabled" : "off"})`;
      }
      setStatus(`Signed in locally as ${data.username}`);
    } catch (err) {
      setStatus(`Sign-in failed: ${String(err)}`);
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
        body: JSON.stringify({ token: userSessionToken })
      });
      userSessionToken = data?.token || null;
      const status = $("#auth-status");
      if (status) {
        status.textContent = `Refreshed session for ${data.username} (expires in ${data.expires_in}s)`;
      }
      setStatus("Session token refreshed");
    } catch (err) {
      setStatus(`Token refresh failed: ${String(err)}`);
    }
  });
  $("#twofa-setup-btn")?.addEventListener("click", async () => {
    try {
      const data = await api("/api/v1/2fa/setup", {
        method: "POST",
        body: JSON.stringify({})
      });
      const resEl = $("#twofa-setup-result");
      if (resEl)
        resEl.textContent = `Secret: ${data.secret}
URI: ${data.otpauth_uri}`;
      setStatus("Two-factor secret generated; verify a code to enable 2FA");
    } catch (err) {
      setStatus(`2FA setup failed: ${String(err)}`);
    }
  });
  $("#twofa-enable-form")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const code = getFieldVal("#twofa-enable-code").trim();
    if (!code)
      return;
    try {
      const data = await api("/api/v1/2fa/enable", {
        method: "POST",
        body: JSON.stringify({ code })
      });
      setFieldVal("#twofa-enable-code", "");
      if (data?.enabled) {
        setStatus("Two-factor authentication enabled");
      }
    } catch (err) {
      setStatus(`Enable 2FA failed: ${String(err)}`);
    }
  });
}

// src/main.ts
var profiles = [];
var activeSessions = [];
var tags = [];
var folders = [];
var selectedProfileIds = new Set;
var lastDialogTrigger = null;
var lastConfirmTrigger = null;
var editingFingerprint;
var storageLocked = false;
function folderName(id) {
  const folder = folders.find((f) => f.id === id);
  return folder ? folder.name : "Default";
}
function tagById(id) {
  return tags.find((t) => t.id === id || t.name === id);
}
function hasActiveFilters() {
  return Boolean($("#profile-search")?.value.trim() || $("#folder-filter")?.value || $("#tag-filter")?.value);
}
function resetFilters() {
  const search = $("#profile-search");
  const folderFilter = $("#folder-filter");
  const tagFilter = $("#tag-filter");
  if (search)
    search.value = "";
  if (folderFilter)
    folderFilter.value = "";
  if (tagFilter)
    tagFilter.value = "";
  renderSidebarFolders();
  renderProfiles();
}
function updateNavCounts() {
  const profileCount = $("#nav-count-profiles");
  if (profileCount)
    profileCount.textContent = String(profiles.length);
  const sessionCount = $("#nav-count-sessions");
  if (sessionCount)
    sessionCount.textContent = String(activeSessions.length);
  const personasBadge = $("#nav-count-personas");
  if (personasBadge)
    personasBadge.textContent = String(personaCount());
}
function isProfileRunning(p) {
  return activeSessions.some((s) => s.profile_id && s.profile_id === p.id || s.profile_name === p.name);
}
function redactProxyHost(proxy) {
  if (!proxy)
    return "";
  try {
    const parsed = new URL(proxy);
    return parsed.host || proxy;
  } catch {
    return proxy.replace(/^[^@]+@/, "");
  }
}
function updateBulkActions(visible = profiles.filter(passesFilters)) {
  const bulkBar = $("#bulk-actions");
  const bulkCount = $("#bulk-count");
  const selectAll = $("#select-all-profiles");
  const count = selectedProfileIds.size;
  if (bulkBar)
    bulkBar.hidden = count === 0;
  if (bulkCount)
    bulkCount.textContent = `${count} selected`;
  if (selectAll) {
    const visibleIds = visible.map((p) => p.id);
    const selectedVisible = visibleIds.filter((id) => selectedProfileIds.has(id)).length;
    selectAll.disabled = visibleIds.length === 0;
    selectAll.checked = visibleIds.length > 0 && selectedVisible === visibleIds.length;
    selectAll.indeterminate = selectedVisible > 0 && selectedVisible < visibleIds.length;
  }
}
function passesFilters(p) {
  const query = ($("#profile-search")?.value ?? "").trim().toLowerCase();
  const folderId = $("#folder-filter")?.value ?? "";
  const tagId = $("#tag-filter")?.value ?? "";
  if (query) {
    const tagNames = (p.tags || []).map((id) => tagById(id)?.name || "").join(" ").toLowerCase();
    const proxyText = (p.proxy || "").toLowerCase();
    const urlText = (p.container_url || "").toLowerCase();
    if (!p.name.toLowerCase().includes(query) && !urlText.includes(query) && !proxyText.includes(query) && !tagNames.includes(query)) {
      return false;
    }
  }
  if (folderId && p.folder_id !== folderId)
    return false;
  if (tagId && !(p.tags || []).includes(tagId))
    return false;
  return true;
}
function renderProfiles() {
  const validIds = new Set(profiles.map((p) => p.id));
  for (const id of [...selectedProfileIds]) {
    if (!validIds.has(id))
      selectedProfileIds.delete(id);
  }
  const list = $("#profile-list");
  if (!list)
    return;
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
  const resetBtn = $("#reset-filters");
  if (resetBtn)
    resetBtn.hidden = !filtered;
  const tableShell = $("#profile-table-shell");
  if (tableShell)
    tableShell.hidden = visible.length === 0;
  const emptyBox = $("#profiles-empty");
  if (emptyBox) {
    const showEmpty = visible.length === 0 && !storageLocked;
    emptyBox.hidden = !showEmpty;
    if (showEmpty) {
      const emptyTitle = $("#profiles-empty-title");
      const emptyDesc = $("#profiles-empty-desc");
      const emptyCreate = $("#empty-create-btn");
      const emptyReset = $("#empty-reset-btn");
      if (filtered && profiles.length > 0) {
        if (emptyTitle)
          emptyTitle.textContent = "No matching profiles.";
        if (emptyDesc)
          emptyDesc.textContent = "Adjust or reset your search and filters to see profiles.";
        if (emptyCreate)
          emptyCreate.hidden = true;
        if (emptyReset)
          emptyReset.hidden = false;
      } else {
        if (emptyTitle)
          emptyTitle.textContent = "No profiles in this workspace.";
        if (emptyDesc)
          emptyDesc.textContent = "Create a profile to launch an isolated browser session.";
        if (emptyCreate)
          emptyCreate.hidden = false;
        if (emptyReset)
          emptyReset.hidden = true;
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
      if (checkbox.checked)
        selectedProfileIds.add(p.id);
      else
        selectedProfileIds.delete(p.id);
      updateBulkActions(visible);
    });
    checkCol.appendChild(checkbox);
    const nameCol = el("div", { className: "profile-col-name" });
    const nameRow = el("div", { className: "profile-name-row" });
    nameRow.appendChild(el("strong", { className: "profile-name-text", text: p.name }));
    const running = isProfileRunning(p);
    nameRow.appendChild(el("span", {
      className: `status-pill ${running ? "status-pill-running" : "status-pill-stopped"}`,
      text: running ? "Running" : "Stopped"
    }));
    const metaParts = [folderName(p.folder_id)];
    if (p.proxy)
      metaParts.push(`Proxy: ${redactProxyHost(p.proxy)}`);
    nameCol.append(nameRow, el("div", { className: "profile-folder-meta", text: metaParts.join(" · ") }));
    const engineCol = el("div", { className: "profile-col-engine" });
    const engineBadges = el("div", { className: "profile-engine-badges" });
    engineBadges.appendChild(el("span", { className: "tag tag-engine", text: p.browser || "Chrome" }));
    engineBadges.appendChild(el("span", {
      className: "tag",
      text: p.engine === "PureCdp" ? "Pure CDP" : p.mode || "WebDriver"
    }));
    const where = p.engine === "PureCdp" ? "Chrome on this computer" : p.container_url || "";
    engineCol.append(engineBadges, el("div", { className: "profile-target-text font-mono", text: where, attrs: { title: where } }));
    const tagsCol = el("div", { className: "profile-col-tags" });
    if (p.headless)
      tagsCol.appendChild(el("span", { className: "tag", text: "headless" }));
    if (p.external_profile)
      tagsCol.appendChild(el("span", { className: "tag external", text: "external" }));
    if (p.fingerprint)
      tagsCol.appendChild(el("span", { className: "tag external", text: "masked" }));
    if (p.latitude != null && p.longitude != null) {
      tagsCol.appendChild(el("span", { className: "tag", text: `${p.latitude.toFixed(2)}, ${p.longitude.toFixed(2)}` }));
    }
    for (const tagId of p.tags || []) {
      const tag = tagById(tagId);
      if (tag)
        tagsCol.appendChild(el("span", { className: "tag", text: tag.name }));
    }
    const actionsCol = el("div", { className: "profile-col-actions" });
    const launchRow = el("div", { className: "profile-launch-row" });
    const urlInput = el("input", {
      className: "profile-url-input",
      attrs: { type: "url", placeholder: "Start URL (optional)", "aria-label": `Start URL for ${p.name}` }
    });
    const launchBtn = el("button", { className: "primary", text: "Launch", attrs: { type: "button" } });
    launchBtn.addEventListener("click", async () => {
      launchBtn.disabled = true;
      launchBtn.textContent = "Starting...";
      setStatus(`Launching ${p.name}...`);
      try {
        const info = await invoke("launch_profile", { id: p.id, startUrl: urlInput.value || undefined });
        setStatus(`Launched ${info.profile_name} -> ${info.session_id}`);
        await refreshSessions();
      } catch (e) {
        setStatus(`Launch failed: ${String(e)}`);
      } finally {
        launchBtn.disabled = false;
        launchBtn.textContent = "Launch";
      }
    });
    const windowBtn = el("button", {
      className: "secondary",
      text: "Open in app",
      attrs: { type: "button", "aria-label": `Open ${p.name} in a window of this app` }
    });
    windowBtn.addEventListener("click", async () => {
      windowBtn.disabled = true;
      windowBtn.textContent = "Opening...";
      try {
        await invoke("open_profile_window", { id: p.id, url: urlInput.value || undefined });
        setStatus(`Opened ${p.name} in an app window`);
      } catch (e) {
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
      attrs: { type: "button", "aria-label": `Give ${p.name} a random identity` }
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
async function refreshProfiles() {
  const loadingEl = $("#profiles-loading");
  const errorEl = $("#profiles-error");
  const errorText = $("#profiles-error-text");
  const refreshBtn = $("#refresh-profiles");
  if (errorEl)
    errorEl.hidden = true;
  if (loadingEl && profiles.length === 0)
    loadingEl.hidden = false;
  if (refreshBtn) {
    refreshBtn.disabled = true;
    refreshBtn.textContent = "Refreshing...";
  }
  try {
    profiles = await invoke("list_profiles");
    renderSidebarFolders();
    renderProfiles();
  } catch (e) {
    const msg = `Profile refresh failed: ${String(e)}`;
    setStatus(msg);
    if (errorEl && errorText) {
      errorText.textContent = msg;
      errorEl.hidden = false;
    }
  } finally {
    if (loadingEl)
      loadingEl.hidden = true;
    if (refreshBtn) {
      refreshBtn.disabled = false;
      refreshBtn.textContent = "Refresh";
    }
  }
}
async function refreshSessions() {
  const list = $("#session-list");
  if (!list)
    return;
  list.textContent = "";
  let sessions = [];
  try {
    sessions = await invoke("list_sessions");
  } catch (e) {
    setStatus(`Session refresh failed: ${String(e)}`);
  }
  activeSessions = sessions;
  const emptyEl = $("#sessions-empty");
  if (emptyEl)
    emptyEl.hidden = sessions.length > 0;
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
      if (!navInput.value)
        return;
      navBtn.disabled = true;
      setStatus("Navigating...");
      try {
        await invoke("navigate_session", { sessionId: s.session_id, url: navInput.value });
        setStatus("Navigation complete");
      } catch (e) {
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
        const path = await invoke("take_screenshot", { sessionId: s.session_id });
        setStatus(`Screenshot saved: ${path}`);
      } catch (e) {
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
          accuracy: acc.value ? Number(acc.value) : undefined
        });
        setStatus("Geolocation updated");
      } catch (e) {
        setStatus(`Geolocation failed: ${String(e)}`);
      }
    });
    const closeBtn = el("button", { className: "danger", text: "Close session", attrs: { type: "button" } });
    closeBtn.addEventListener("click", async () => {
      closeBtn.disabled = true;
      try {
        await invoke("close_session", { sessionId: s.session_id });
        await refreshSessions();
      } catch (e) {
        setStatus(`Close session failed: ${String(e)}`);
        closeBtn.disabled = false;
      }
    });
    geoRow.append(lat, lon, acc, geoBtn, closeBtn);
    li.appendChild(geoRow);
    list.appendChild(li);
  }
}
function renderSidebarFolders() {
  const list = $("#sidebar-folders");
  if (!list)
    return;
  list.textContent = "";
  const currentFolder = $("#folder-filter")?.value || "";
  const makeFolderItem = (id, label, count) => {
    const li = el("li");
    const isActive = currentFolder === id;
    const btn = el("button", {
      className: `nav-item${isActive ? " is-active" : ""}`,
      attrs: {
        type: "button",
        title: label,
        "aria-label": `${label} (${count})`
      }
    });
    if (isActive)
      btn.setAttribute("aria-current", "true");
    btn.append(el("span", { className: "nav-label", text: label }), el("span", { className: "nav-count", text: String(count) }));
    btn.addEventListener("click", () => {
      const folderFilter = $("#folder-filter");
      if (folderFilter)
        folderFilter.value = id;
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
function renderOrgLists() {
  const folderList = $("#folder-list");
  if (folderList) {
    folderList.textContent = "";
    for (const f of folders) {
      const li = el("li");
      li.appendChild(el("span", { text: f.name }));
      const rename = el("button", { className: "chip-btn", text: "Rename", attrs: { type: "button", "aria-label": `Rename folder ${f.name}` } });
      rename.addEventListener("click", async () => {
        const name = prompt(`Rename folder "${f.name}"`, f.name);
        if (!name || name === f.name)
          return;
        try {
          await api(`/api/v1/folders/${f.id}`, { method: "POST", body: JSON.stringify({ name }) });
          refreshOrg();
        } catch (e) {
          setStatus(`Rename failed: ${String(e)}`);
        }
      });
      const del = el("button", { className: "chip-btn", text: "Delete", attrs: { type: "button", "aria-label": `Delete folder ${f.name}` } });
      del.addEventListener("click", async () => {
        try {
          await api(`/api/v1/folders/${f.id}`, { method: "DELETE" });
          refreshOrg();
        } catch (e) {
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
        if (!name || name === t.name)
          return;
        try {
          await api(`/api/v1/tags/${t.id}`, { method: "POST", body: JSON.stringify({ name }) });
          refreshOrg();
        } catch (e) {
          setStatus(`Rename failed: ${String(e)}`);
        }
      });
      const del = el("button", { className: "chip-btn", text: "Delete", attrs: { type: "button", "aria-label": `Delete tag ${t.name}` } });
      del.addEventListener("click", async () => {
        try {
          await api(`/api/v1/tags/${t.id}`, { method: "DELETE" });
          refreshOrg();
        } catch (e) {
          setStatus(`Delete failed: ${String(e)}`);
        }
      });
      li.append(rename, del);
      tagList.appendChild(li);
    }
  }
  const folderFilter = $("#folder-filter");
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
  const tagFilter = $("#tag-filter");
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
async function refreshOrg() {
  try {
    const [tagData, folderData] = await Promise.all([
      api("/api/v1/tags"),
      api("/api/v1/folders")
    ]);
    tags = tagData || [];
    folders = folderData || [];
    renderOrgLists();
    renderProfiles();
  } catch (e) {
    setStatus(`Refresh failed: ${String(e)}`);
  }
}
var profileDialog = $("#profile-dialog");
function fillDialogTags(selected) {
  const wrap = $("#profile-tags");
  if (!wrap)
    return;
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
  if (!sel)
    return;
  sel.textContent = "";
  sel.appendChild(el("option", { text: "Default", attrs: { value: "default" } }));
  for (const f of folders) {
    sel.appendChild(el("option", { text: f.name, attrs: { value: f.id } }));
  }
  sel.value = current || "default";
}
function openProfileDialog(profile) {
  lastDialogTrigger = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  activateDialogTab("#tab-overview");
  const isEdit = Boolean(profile);
  const title = $("#profile-dialog-title");
  if (title)
    title.textContent = isEdit && profile ? `Edit ${profile.name}` : "New profile";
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
  setFieldVal("#referrer-rules", isEdit && profile && Array.isArray(profile.referrer_rules) && profile.referrer_rules.length > 0 ? JSON.stringify(profile.referrer_rules, null, 2) : "");
  const headless = $("#headless");
  if (headless)
    headless.checked = isEdit && profile ? Boolean(profile.headless) : false;
  fillDialogFolders(isEdit && profile ? profile.folder_id : "default");
  fillDialogTags(isEdit && profile ? profile.tags || [] : []);
  editingFingerprint = isEdit && profile?.fingerprint && typeof profile.fingerprint === "object" && !Array.isArray(profile.fingerprint) ? profile.fingerprint : undefined;
  fillFingerprint(editingFingerprint);
  profileDialog?.showModal();
}
function syncEngineFields() {
  const webdriver = getFieldVal("#profile-engine") === "WebDriver";
  const urlInput = $("#container-url");
  const modeSelect = $("#profile-mode");
  if (urlInput) {
    urlInput.required = webdriver;
    urlInput.disabled = !webdriver;
  }
  if (modeSelect)
    modeSelect.disabled = !webdriver;
}
async function submitProfileDialog(e) {
  e.preventDefault();
  const parseNum = (id) => {
    const v = getFieldVal(id).trim();
    return v ? Number(v) : undefined;
  };
  const selectedTags = [...document.querySelectorAll("#profile-tags input:checked")].map((i) => i.value);
  const id = getFieldVal("#profile-id");
  const browserCoreId = getFieldVal("#browser-core-id").trim();
  const executablePath = getFieldVal("#executable-path").trim();
  const userDataDir = getFieldVal("#user-data-dir").trim();
  const rulesRaw = getFieldVal("#referrer-rules").trim();
  let referrerRules;
  if (rulesRaw) {
    try {
      const parsed = JSON.parse(rulesRaw);
      if (!Array.isArray(parsed)) {
        throw new Error("Expected a JSON array of referrer rule objects");
      }
      referrerRules = parsed;
    } catch (err) {
      setStatus(`Invalid referrer rules JSON: ${String(err)}`);
      return;
    }
  }
  const body = {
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
    headless: $("#headless")?.checked ?? false,
    folder_id: getFieldVal("#profile-folder"),
    tags: selectedTags
  };
  if (browserCoreId)
    body.browser_core_id = browserCoreId;
  else if (id)
    body.browser_core_id = null;
  if (executablePath)
    body.executable_path = executablePath;
  else if (id)
    body.executable_path = null;
  if (userDataDir)
    body.user_data_dir = userDataDir;
  else if (id)
    body.user_data_dir = null;
  if (referrerRules)
    body.referrer_rules = referrerRules;
  else if (id)
    body.referrer_rules = [];
  const fingerprint = buildFingerprint(editingFingerprint);
  if (fingerprint)
    body.fingerprint = fingerprint;
  else if (id)
    body.fingerprint = null;
  try {
    if (id) {
      await api(`/api/v1/profiles/${id}`, { method: "POST", body: JSON.stringify(body) });
      setStatus(`Updated ${String(body.name)}`);
    } else {
      await invoke("create_profile", { new: body });
      setStatus(`Created ${String(body.name)}`);
    }
    profileDialog?.close();
    refreshProfiles();
  } catch (err) {
    setStatus(`Save failed: ${String(err)}`);
  }
}
var confirmDialog = $("#confirm-dialog");
var confirmAction = null;
function askConfirm(message, action, okLabel = "Delete") {
  lastConfirmTrigger = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  const msgEl = $("#confirm-message");
  const okBtn = $("#confirm-ok");
  if (msgEl)
    msgEl.textContent = message;
  if (okBtn)
    okBtn.textContent = okLabel;
  confirmAction = action;
  confirmDialog?.showModal();
}
function confirmDeleteProfile(p) {
  askConfirm(`Delete profile "${p.name}"? This cannot be undone.`, async () => {
    try {
      await invoke("delete_profile", { id: p.id });
      setStatus(`Deleted ${p.name}`);
      await refreshProfiles();
    } catch (e) {
      setStatus(`Delete failed: ${String(e)}`);
    }
  });
}
async function cloneProfile(p) {
  setStatus(`Cloning ${p.name}...`);
  try {
    const newName = `${p.name} (copy)`;
    await api(`/api/v1/profiles/${p.id}/clone`, {
      method: "POST",
      body: JSON.stringify({ name: newName })
    });
    setStatus(`Cloned as ${newName}`);
    await refreshProfiles();
  } catch (e) {
    setStatus(`Clone failed: ${String(e)}`);
  }
}
async function randomizeProfile(p) {
  const run = async () => {
    setStatus(`Randomizing ${p.name}...`);
    try {
      const result = await invoke("randomize_fingerprint", { id: p.id });
      setStatus(`Randomized ${p.name}: ${result.os} identity, seed ${result.seed}`);
      await refreshProfiles();
    } catch (e) {
      setStatus(`Randomize failed: ${String(e)}`);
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
    setStatus(`Export failed: ${String(e)}`);
  }
}
async function showStorageStatus() {
  const banner = $("#storage-banner");
  if (!banner)
    return;
  try {
    const status = await invoke("storage_status");
    const message = status.error || status.warning;
    storageLocked = !status.ok;
    const createBtn = $("#open-create");
    if (createBtn)
      createBtn.disabled = storageLocked;
    renderProfiles();
    banner.hidden = !message;
    banner.textContent = message || "";
    banner.classList.toggle("warning", status.ok);
  } catch (e) {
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
    if (confirmAction)
      await confirmAction();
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
  $("#select-all-profiles")?.addEventListener("change", (event) => {
    const target = event.target;
    const checked = target.checked;
    const visible = profiles.filter(passesFilters);
    for (const p of visible) {
      if (checked)
        selectedProfileIds.add(p.id);
      else
        selectedProfileIds.delete(p.id);
    }
    renderProfiles();
  });
  $("#bulk-clear")?.addEventListener("click", () => {
    selectedProfileIds.clear();
    renderProfiles();
  });
  $("#bulk-launch")?.addEventListener("click", async () => {
    const ids = [...selectedProfileIds];
    if (ids.length === 0)
      return;
    const btn = $("#bulk-launch");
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
    setStatus(failed > 0 ? `Bulk launch finished: ${launched} started, ${failed} failed` : `Launched ${launched} profile(s)`);
    if (btn) {
      btn.disabled = false;
      btn.textContent = "Launch";
    }
    await refreshSessions();
  });
  $("#bulk-delete")?.addEventListener("click", () => {
    const ids = [...selectedProfileIds];
    if (ids.length === 0)
      return;
    askConfirm(`Delete ${ids.length} selected profile(s)? This cannot be undone.`, async () => {
      let deleted = 0;
      for (const id of ids) {
        try {
          await invoke("delete_profile", { id });
          selectedProfileIds.delete(id);
          deleted += 1;
        } catch (e) {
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
    } catch (e) {
      setStatus(`Stop all failed: ${String(e)}`);
    }
  });
  initWorkspaceControls();
  initBrowserCores();
  initToolsAndSecurity(() => [...selectedProfileIds], refreshProfiles);
  initLoginOrchestrator({
    onCountChange: updateNavCounts,
    onSessionsChange: refreshSessions
  });
  $("#folder-form")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const input = $("#new-folder");
    const name = input?.value.trim() ?? "";
    if (!name)
      return;
    try {
      await api("/api/v1/folders", { method: "POST", body: JSON.stringify({ name }) });
      if (input)
        input.value = "";
      refreshOrg();
    } catch (err) {
      setStatus(`Add folder failed: ${String(err)}`);
    }
  });
  $("#tag-form")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const input = $("#new-tag");
    const name = input?.value.trim() ?? "";
    if (!name)
      return;
    try {
      await api("/api/v1/tags", {
        method: "POST",
        body: JSON.stringify({ name, color: getFieldVal("#new-tag-color") })
      });
      if (input)
        input.value = "";
      refreshOrg();
    } catch (err) {
      setStatus(`Add tag failed: ${String(err)}`);
    }
  });
  const apiBaseEl = $("#api-base");
  const apiDot = $("#api-status-dot");
  const apiPill = $("#api-endpoint-pill");
  try {
    const baseUrl = await apiBase();
    const displayHost = baseUrl.replace(/^https?:\/\//, "");
    if (apiBaseEl)
      apiBaseEl.textContent = displayHost;
    apiPill?.setAttribute("title", `Local API active at ${baseUrl}/api/v1`);
    apiDot?.classList.remove("is-checking", "is-offline");
    apiDot?.classList.add("is-online");
  } catch {
    if (apiBaseEl)
      apiBaseEl.textContent = "API offline";
    apiPill?.setAttribute("title", "Local API unavailable");
    apiDot?.classList.remove("is-checking", "is-online");
    apiDot?.classList.add("is-offline");
  }
  showStorageStatus();
  refreshOrg().then(refreshProfiles);
  refreshSessions();
  refreshWorkspaces();
  refreshBrowserCores();
});

//# debugId=DAB970DD5F4945E964756E2164756E21
//# sourceMappingURL=app.js.map
