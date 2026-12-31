import type { MultiLoginReport, Persona } from "./tauri_types.js";
import { api } from "./api.js";
import { $, el, getFieldVal, setStatus } from "./dom.js";

let personas: Persona[] = [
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

let lastReport: MultiLoginReport | null = null;

export function personaCount(): number {
  return personas.length;
}

export interface OrchestratorCallbacks {
  onCountChange: () => void;
  onSessionsChange: () => Promise<void>;
}

function renderPersonasTable(onCountChange: () => void): void {
  const tbody = $("#ml-persona-tbody");
  if (!tbody) return;
  tbody.textContent = "";

  for (const p of personas) {
    const tr = el("tr");

    const tdName = el("td", { text: p.name });
    tdName.style.fontWeight = "500";

    const tdRole = el("td");
    tdRole.appendChild(el("span", {
      className: `role-badge role-${p.role}`,
      text: p.role.toUpperCase(),
    }));

    const tdUser = el("td", { className: "font-mono", text: p.username });
    const tdEngine = el("td", { className: "muted", text: `${p.engine} (${p.os})` });

    const tdAction = el("td");
    const delBtn = el("button", {
      className: "secondary compact-btn",
      text: "Remove",
      attrs: { type: "button" },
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

function renderTelemetryDeck(): void {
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

    head.appendChild(el("span", { className: `status-badge ${badgeClass}`, text: badgeText }));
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
      const step = steps[i];
      if (!step) continue;
      const stepNum = i + 1;
      let stepClass = "stepper-step";
      if (p.currentStep > stepNum) stepClass += " completed";
      else if (p.currentStep === stepNum) stepClass += " active";
      stepper.appendChild(el("div", { className: stepClass, text: step.label }));
    }
    card.appendChild(stepper);

    card.appendChild(el("div", {
      className: "telemetry-step-detail font-mono",
      text: p.stepDetail || "Idle",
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

function renderPairwiseVerification(report: MultiLoginReport | null = lastReport): void {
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
      text: pair.isolated ? "PASS: Isolated Contexts" : "FAIL: Isolation Violation",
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
        list.appendChild(el("div", {
          className: "muted",
          text: ctx.error ? `Error: ${ctx.error}` : "No cookies returned for target origin.",
        }));
      } else {
        for (const c of ctx.cookies || []) {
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
        className: "cookie-digest",
        text: ctx.partition_digest ? `Partition Digest: ${ctx.partition_digest}` : "Partition Digest: --",
      }));

      jarsGrid.appendChild(card);
    }
  }

  section.style.display = "block";
}

export function initLoginOrchestrator({ onCountChange, onSessionsChange }: OrchestratorCallbacks): void {
  renderPersonasTable(onCountChange);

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

    renderPersonasTable(onCountChange);
    renderTelemetryDeck();
  });

  $("#btn-multi-login-launch")?.addEventListener("click", async () => {
    if (personas.length === 0) {
      setStatus("Add at least one persona before launching");
      return;
    }
    const targetUrl = getFieldVal("#ml-target-url").trim() || "https://seleniumbase.io/simple/login";
    const launchBtn = $<HTMLButtonElement>("#btn-multi-login-launch");
    if (!launchBtn) return;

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
      const report = await api<MultiLoginReport>("/api/v1/multi_login/run", {
        method: "POST",
        body: JSON.stringify({
          target_url: targetUrl,
          selectors: {
            username: getFieldVal("#ml-user-sel").trim() || undefined,
            password: getFieldVal("#ml-pass-sel").trim() || undefined,
            submit: getFieldVal("#ml-btn-sel").trim() || undefined,
          },
          accounts: personas.map((p) => ({
            name: p.name,
            profile_id: p.profileId || undefined,
            username: p.username || undefined,
            password: p.password || undefined,
          })),
        }),
      });

      lastReport = report;
      const contexts = report?.contexts || [];
      for (let i = 0; i < personas.length; i++) {
        const p = personas[i];
        if (!p) continue;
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
          ? `Concurrent login complete: ${contexts.length} isolated contexts, ${report.cookies_count} cookies (${report.elapsed_ms}ms).`
          : `Concurrent login finished with ${report.errors?.length || 0} error(s) in ${report.elapsed_ms}ms.`,
      );
      void onSessionsChange();
    } catch (e: unknown) {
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
    setStatus(
      lastReport.isolated
        ? "Cross-context cookie assertion: Verified 0 shared tokens across all isolated contexts."
        : "Cross-context cookie assertion: Isolation issues detected; inspect matrix below.",
    );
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
