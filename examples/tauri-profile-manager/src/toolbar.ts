// The toolbar of a profile's app window. It runs in its own webview, above the
// page: the page never sees it, and only it can ask the app to move the page
// (`control_profile_window`, which acts over the page's DevTools channel).
import type { ProfilePagePayload } from "./tauri_types.js";

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const address = document.getElementById("address") as HTMLInputElement | null;
const reload = document.getElementById("reload") as HTMLButtonElement | null;
let loading = false;

function showError(error: unknown): void {
  if (!address) return;
  address.setCustomValidity(String(error));
  address.reportValidity();
}

function act(action: string): void {
  invoke("control_profile_window", { action }).catch(showError);
}

function setLoading(on: boolean): void {
  loading = on;
  if (!reload) return;
  reload.textContent = on ? "✕" : "↻";
  reload.title = on ? "Stop" : "Reload (⌘R)";
  reload.setAttribute("aria-label", on ? "Stop" : "Reload");
}

document.getElementById("back")?.addEventListener("click", () => act("back"));
document.getElementById("forward")?.addEventListener("click", () => act("forward"));
reload?.addEventListener("click", () => act(loading ? "stop" : "reload"));

document.getElementById("go")?.addEventListener("submit", (event: Event) => {
  event.preventDefault();
  if (!address) return;
  address.setCustomValidity("");
  invoke("control_profile_window", { address: address.value })
    .then(() => address.blur())
    .catch(showError);
});

address?.addEventListener("input", () => address.setCustomValidity(""));
address?.addEventListener("focus", () => address.select());

document.addEventListener("keydown", (event: KeyboardEvent) => {
  if (!event.metaKey && !event.ctrlKey) return;
  const keys: Record<string, string> = { "[": "back", "]": "forward", r: "reload" };
  const mapped = keys[event.key];
  if (mapped) {
    event.preventDefault();
    act(mapped);
  } else if (event.key === "l") {
    event.preventDefault();
    address?.focus();
  }
});

// Sync theme with the main Profile Manager window when stored in localStorage.
function applyStoredTheme(): void {
  try {
    const saved = window.localStorage.getItem("sbrs_pm_theme");
    if (saved === "dark") {
      document.documentElement.setAttribute("data-theme", "dark");
    } else {
      document.documentElement.removeAttribute("data-theme");
    }
  } catch {
    // Ignore storage access errors in restricted contexts.
  }
}

applyStoredTheme();
window.addEventListener("storage", (event: StorageEvent) => {
  if (event.key === "sbrs_pm_theme") applyStoredTheme();
});

// Each load of the page, from the app: its address and whether it is loading.
void listen<ProfilePagePayload>("profile-page", ({ payload }) => {
  if (address && document.activeElement !== address) {
    address.value = payload.url === "about:blank" ? "" : payload.url;
  }
  setLoading(payload.loading);
});
