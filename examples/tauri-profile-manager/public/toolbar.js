// src/toolbar.ts
var { invoke } = window.__TAURI__.core;
var { listen } = window.__TAURI__.event;
var address = document.getElementById("address");
var reload = document.getElementById("reload");
var loading = false;
function showError(error) {
  if (!address)
    return;
  address.setCustomValidity(String(error));
  address.reportValidity();
}
function act(action) {
  invoke("control_profile_window", { action }).catch(showError);
}
function setLoading(on) {
  loading = on;
  if (!reload)
    return;
  reload.textContent = on ? "✕" : "↻";
  reload.title = on ? "Stop" : "Reload (⌘R)";
  reload.setAttribute("aria-label", on ? "Stop" : "Reload");
}
document.getElementById("back")?.addEventListener("click", () => act("back"));
document.getElementById("forward")?.addEventListener("click", () => act("forward"));
reload?.addEventListener("click", () => act(loading ? "stop" : "reload"));
document.getElementById("go")?.addEventListener("submit", (event) => {
  event.preventDefault();
  if (!address)
    return;
  address.setCustomValidity("");
  invoke("control_profile_window", { address: address.value }).then(() => address.blur()).catch(showError);
});
address?.addEventListener("input", () => address.setCustomValidity(""));
address?.addEventListener("focus", () => address.select());
document.addEventListener("keydown", (event) => {
  if (!event.metaKey && !event.ctrlKey)
    return;
  const keys = { "[": "back", "]": "forward", r: "reload" };
  const mapped = keys[event.key];
  if (mapped) {
    event.preventDefault();
    act(mapped);
  } else if (event.key === "l") {
    event.preventDefault();
    address?.focus();
  }
});
function applyStoredTheme() {
  try {
    const saved = window.localStorage.getItem("sbrs_pm_theme");
    if (saved === "dark") {
      document.documentElement.setAttribute("data-theme", "dark");
    } else {
      document.documentElement.removeAttribute("data-theme");
    }
  } catch {}
}
applyStoredTheme();
window.addEventListener("storage", (event) => {
  if (event.key === "sbrs_pm_theme")
    applyStoredTheme();
});
listen("profile-page", ({ payload }) => {
  if (address && document.activeElement !== address) {
    address.value = payload.url === "about:blank" ? "" : payload.url;
  }
  setLoading(payload.loading);
});

//# debugId=4A1C0ED0D731EDEE64756E2164756E21
//# sourceMappingURL=toolbar.js.map
