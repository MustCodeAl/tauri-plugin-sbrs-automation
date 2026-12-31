import { $ } from "./dom.js";

const THEME_STORAGE_KEY = "sbrs_pm_theme";
const SIDEBAR_STORAGE_KEY = "sbrs_pm_sidebar_collapsed";

const VIEW_TITLES: Record<string, string> = {
  all: "Profile Manager",
  sessions: "Running Sessions",
  orchestrator: "Login Orchestrator",
  org: "Folders & Tags",
  tools: "Tools & Security",
};

const VIEW_NAV_IDS: Record<string, string> = {
  all: "#nav-all",
  sessions: "#nav-sessions",
  orchestrator: "#nav-orchestrator",
  org: "#nav-org",
  tools: "#nav-tools",
};

const DIALOG_TABS: ReadonlyArray<readonly [string, string]> = [
  ["#tab-overview", "#panel-overview"],
  ["#tab-network", "#panel-network"],
  ["#tab-storage", "#panel-storage"],
  ["#tab-masking", "#panel-masking"],
];

let activeView = "all";
let isMobileMenuOpen = false;
let desktopCollapsed = false;

const compactViewportQuery = window.matchMedia("(max-width: 1119px)");
const mobileViewportQuery = window.matchMedia("(max-width: 759px)");

export function getActiveView(): string {
  return activeView;
}

export function setActiveView(view: string): void {
  activeView = VIEW_TITLES[view] ? view : "all";
  const titleEl = $("#page-title");
  if (titleEl) titleEl.textContent = VIEW_TITLES[activeView] ?? "Profile Manager";

  for (const [key, sel] of Object.entries(VIEW_NAV_IDS)) {
    const btn = $<HTMLButtonElement>(sel);
    if (!btn) continue;
    const active = key === activeView;
    btn.classList.toggle("is-active", active);
    if (active) btn.setAttribute("aria-current", "page");
    else btn.removeAttribute("aria-current");
  }

  for (const section of document.querySelectorAll<HTMLElement>("[data-view-section]")) {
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

function syncCollapseState(): void {
  const appShell = $("#app-shell");
  const collapseBtn = $<HTMLButtonElement>("#sidebar-collapse");
  if (!appShell) return;
  const effectiveCollapsed = !mobileViewportQuery.matches && desktopCollapsed;
  appShell.classList.toggle("is-sidebar-collapsed", effectiveCollapsed);
  if (collapseBtn) {
    collapseBtn.setAttribute("aria-expanded", String(!effectiveCollapsed));
    const label = effectiveCollapsed ? "Expand navigation rail" : "Collapse navigation rail";
    collapseBtn.setAttribute("aria-label", label);
    collapseBtn.title = label;
  }
}

export function openMobileMenu(): void {
  const sidebar = $("#app-sidebar");
  const backdrop = $("#sidebar-backdrop");
  const openBtn = $<HTMLButtonElement>("#mobile-menu-open");
  const closeBtn = $<HTMLButtonElement>("#mobile-menu-close");
  const mainCol = $("#app-main-column");
  if (!sidebar || !mobileViewportQuery.matches) return;
  isMobileMenuOpen = true;
  sidebar.classList.add("is-mobile-open");
  sidebar.setAttribute("role", "dialog");
  sidebar.setAttribute("aria-modal", "true");
  sidebar.inert = false;
  if (mainCol) mainCol.inert = true;
  if (backdrop) backdrop.hidden = false;
  openBtn?.setAttribute("aria-expanded", "true");
  (closeBtn || sidebar.querySelector<HTMLElement>(".nav-item"))?.focus();
}

export function closeMobileMenu(restoreFocus = true): void {
  const sidebar = $("#app-sidebar");
  const backdrop = $("#sidebar-backdrop");
  const openBtn = $<HTMLButtonElement>("#mobile-menu-open");
  const mainCol = $("#app-main-column");
  if (!sidebar || !isMobileMenuOpen) return;
  isMobileMenuOpen = false;
  sidebar.classList.remove("is-mobile-open");
  sidebar.removeAttribute("role");
  sidebar.removeAttribute("aria-modal");
  sidebar.inert = mobileViewportQuery.matches;
  if (mainCol) mainCol.inert = false;
  if (backdrop) backdrop.hidden = true;
  openBtn?.setAttribute("aria-expanded", "false");
  if (restoreFocus) openBtn?.focus();
}

export function applyTheme(theme: string): void {
  const isDark = theme === "dark";
  if (isDark) {
    document.documentElement.setAttribute("data-theme", "dark");
  } else {
    document.documentElement.removeAttribute("data-theme");
  }
  const meta = document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]');
  if (meta) meta.content = isDark ? "dark" : "light";
  try {
    window.localStorage.setItem(THEME_STORAGE_KEY, isDark ? "dark" : "light");
  } catch {
    // Ignore storage quota or sandbox restrictions.
  }
  const toggle = $<HTMLButtonElement>("#theme-toggle");
  const label = $("#theme-toggle-label");
  if (toggle) {
    toggle.setAttribute("aria-pressed", String(isDark));
    toggle.setAttribute("aria-label", isDark ? "Switch to light theme" : "Switch to dark theme");
    toggle.title = isDark ? "Switch to light theme" : "Switch to dark theme";
  }
  if (label) label.textContent = isDark ? "Light" : "Dark";
}

export function initShellChrome(): void {
  let savedTheme = "light";
  try {
    savedTheme = window.localStorage.getItem(THEME_STORAGE_KEY) || "light";
  } catch {
    // Ignore storage access errors in restricted contexts.
  }
  applyTheme(savedTheme);

  $("#theme-toggle")?.addEventListener("click", () => {
    const next = document.documentElement.getAttribute("data-theme") === "dark" ? "light" : "dark";
    applyTheme(next);
  });

  window.addEventListener("storage", (event: StorageEvent) => {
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
    } catch {
      // Ignore storage persistence errors.
    }
  });

  $("#sidebar-workspace-btn")?.addEventListener("click", () => {
    desktopCollapsed = false;
    syncCollapseState();
    $<HTMLSelectElement>("#workspace-select")?.focus();
  });

  $("#mobile-menu-open")?.addEventListener("click", () => {
    if (isMobileMenuOpen) closeMobileMenu(true);
    else openMobileMenu();
  });
  $("#mobile-menu-close")?.addEventListener("click", () => closeMobileMenu(true));
  $("#sidebar-backdrop")?.addEventListener("click", () => closeMobileMenu(true));

  const syncViewportLayout = (): void => {
    const sidebar = $("#app-sidebar");
    const mainCol = $("#app-main-column");
    const backdrop = $("#sidebar-backdrop");
    if (!sidebar) return;
    if (!mobileViewportQuery.matches) {
      isMobileMenuOpen = false;
      sidebar.classList.remove("is-mobile-open");
      sidebar.removeAttribute("role");
      sidebar.removeAttribute("aria-modal");
      sidebar.inert = false;
      if (mainCol) mainCol.inert = false;
      if (backdrop) backdrop.hidden = true;
      $("#mobile-menu-open")?.setAttribute("aria-expanded", "false");
    } else {
      sidebar.inert = !isMobileMenuOpen;
      if (mainCol) mainCol.inert = isMobileMenuOpen;
    }
    syncCollapseState();
  };
  mobileViewportQuery.addEventListener("change", syncViewportLayout);
  compactViewportQuery.addEventListener("change", syncViewportLayout);
  syncViewportLayout();

  document.addEventListener("keydown", (event: KeyboardEvent) => {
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

export function activateDialogTab(tabSel: string): void {
  for (const [tSel, pSel] of DIALOG_TABS) {
    const tab = $<HTMLButtonElement>(tSel);
    const panel = $(pSel);
    const active = tSel === tabSel;
    if (tab) {
      tab.classList.toggle("is-active", active);
      tab.setAttribute("aria-selected", String(active));
      tab.tabIndex = active ? 0 : -1;
    }
    if (panel) panel.hidden = !active;
  }
}

export function initProfileDialogTabs(): void {
  DIALOG_TABS.forEach(([tSel], index) => {
    const tab = $<HTMLButtonElement>(tSel);
    if (!tab) return;
    tab.addEventListener("click", () => activateDialogTab(tSel));
    tab.addEventListener("keydown", (event: KeyboardEvent) => {
      let nextIdx: number | null = null;
      if (event.key === "ArrowRight") nextIdx = (index + 1) % DIALOG_TABS.length;
      else if (event.key === "ArrowLeft") nextIdx = (index - 1 + DIALOG_TABS.length) % DIALOG_TABS.length;
      else if (event.key === "Home") nextIdx = 0;
      else if (event.key === "End") nextIdx = DIALOG_TABS.length - 1;
      if (nextIdx === null) return;
      event.preventDefault();
      const targetPair = DIALOG_TABS[nextIdx];
      if (!targetPair) return;
      activateDialogTab(targetPair[0]);
      $<HTMLButtonElement>(targetPair[0])?.focus();
    });
  });
}
