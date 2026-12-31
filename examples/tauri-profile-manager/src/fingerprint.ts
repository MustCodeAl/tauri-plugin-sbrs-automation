import type {
  FingerprintConfig,
  FingerprintPolicy,
  FingerprintWebGl,
  FingerprintWebRtc,
} from "./tauri_types.js";
import { $, el, getFieldVal, setFieldVal } from "./dom.js";

const STATE_MODES: ReadonlyArray<readonly [string, string]> = [
  ["", "Keep what is typed (the browser's own where nothing is)"],
  ["natural", "Natural (ignore what is typed)"],
  ["random", "Random (draw what is not typed)"],
];
const STATE_MODES_WITH_OFF: ReadonlyArray<readonly [string, string]> = [
  ...STATE_MODES,
  ["off", "Off (turn the API off)"],
];
const CANVAS_MODES: ReadonlyArray<readonly [string, string]> = [
  ["", "Keep the profile's policy"],
  ["Natural", "Natural (no noise)"],
  ["Persistent", "Persistent (per seed)"],
  ["Random", "Random (per session)"],
  ["Low", "Low"],
];
const POPUP_MODES: ReadonlyArray<readonly [string, string]> = [
  ["", "Answer with the position, if one is typed"],
  ["Prompt", "Prompt (the browser asks)"],
  ["Block", "Block (deny the request)"],
];

const DIMENSION_SETTINGS: Record<string, string[]> = {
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
const CAN_BE_OFF = new Set(["media_devices_masking", "webrtc_masking", "geolocation_masking"]);

function fillSelect(sel: HTMLSelectElement, modes: ReadonlyArray<readonly [string, string]>): void {
  sel.textContent = "";
  for (const [value, label] of modes) {
    sel.appendChild(el("option", { text: label, attrs: { value } }));
  }
}

export function fillFlagSelects(): void {
  for (const sel of document.querySelectorAll<HTMLSelectElement>("select.masking-flag")) {
    const flag = sel.dataset.flag ?? "";
    fillSelect(sel, CAN_BE_OFF.has(flag) ? STATE_MODES_WITH_OFF : STATE_MODES);
  }
  for (const sel of document.querySelectorAll<HTMLSelectElement>("select.canvas-flag")) {
    fillSelect(sel, CANVAS_MODES);
  }
  for (const sel of document.querySelectorAll<HTMLSelectElement>("select.popup-flag")) {
    fillSelect(sel, POPUP_MODES);
  }
}

function fpText(id: string): string | undefined {
  const v = getFieldVal(id).trim();
  return v || undefined;
}

function fpNum(id: string): number | undefined {
  const v = getFieldVal(id).trim();
  return v ? Number(v) : undefined;
}

const FORM_FINGERPRINT_KEYS = [
  "os_type", "platform", "hardware_concurrency", "device_memory", "max_touch_points", "vendor",
  "languages", "accept_languages", "timezone", "screen", "pixel_ratio", "color_depth", "webgl",
  "media_devices", "fonts", "webrtc", "seed",
];
const FORM_POLICY_KEYS = ["webrtc_policy", "canvas_noise"];

function withoutFormFields(existing?: FingerprintConfig): FingerprintConfig {
  const kept: FingerprintConfig = { ...(existing || {}) };
  for (const key of FORM_FINGERPRINT_KEYS) delete kept[key];
  for (const sel of document.querySelectorAll<HTMLSelectElement>("select.masking-flag")) {
    if (!sel.value) continue;
    const flag = sel.dataset.flag ?? "";
    for (const key of DIMENSION_SETTINGS[flag] || []) delete kept[key];
  }
  if (kept.policy) {
    kept.policy = Object.fromEntries(
      Object.entries(kept.policy).filter(([key]) => !FORM_POLICY_KEYS.includes(key)),
    ) as FingerprintPolicy;
  }
  return kept;
}

function applyState(fp: FingerprintConfig, flag: string, state: string): void {
  for (const key of DIMENSION_SETTINGS[flag] || []) {
    if (state === "natural") delete fp[key];
    else if (state === "random") fp[key] ??= "random";
    else if (state === "off") fp[key] = "off";
  }
}

export function buildFingerprint(existing?: FingerprintConfig): FingerprintConfig | undefined {
  if (!$<HTMLInputElement>("#masking-enabled")?.checked) return undefined;

  const fp: FingerprintConfig = {};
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

  const screenW = fpNum("#fp-screen-w");
  const screenH = fpNum("#fp-screen-h");
  if (screenW != null || screenH != null) {
    fp.screen = { width: screenW ?? 1920, height: screenH ?? 1080 };
  }
  const pixelRatio = fpNum("#fp-pixel-ratio");
  if (pixelRatio != null) fp.pixel_ratio = pixelRatio;
  const colorDepth = fpNum("#fp-color-depth");
  if (colorDepth != null) fp.color_depth = colorDepth;
  const webgl: FingerprintWebGl = {};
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

  const fontsRaw = getFieldVal("#fp-fonts").trim();
  if (fontsRaw) {
    fp.fonts = fontsRaw.split("\n").map((f) => f.trim()).filter(Boolean);
  }

  const webrtc: FingerprintWebRtc = {};
  const webrtcPublic = fpText("#fp-webrtc-public");
  if (webrtcPublic) webrtc.public_ip = webrtcPublic;
  const webrtcLocal = fpText("#fp-webrtc-local");
  if (webrtcLocal) webrtc.local_ip = webrtcLocal;
  if (Object.keys(webrtc).length > 0) fp.webrtc = webrtc;
  const seed = fpNum("#fp-seed");
  if (seed != null) fp.seed = seed;

  const policy: FingerprintPolicy = {};
  const webrtcPolicy = fpText("#fp-webrtc-policy");
  if (webrtcPolicy) policy.webrtc_policy = webrtcPolicy;
  const canvas = fpText("#flag-canvas");
  if (canvas) policy.canvas_noise = canvas;
  if (Object.keys(policy).length > 0) fp.policy = policy;

  for (const sel of document.querySelectorAll<HTMLSelectElement>("select.masking-flag")) {
    applyState(fp, sel.dataset.flag ?? "", sel.value);
  }
  const popup = fpText("#flag-geo-popup");
  if (popup === "Block") fp.geolocation = "off";
  else if (popup === "Prompt") delete fp.geolocation;

  const kept = withoutFormFields(existing);
  const merged: FingerprintConfig = { ...kept, ...fp };
  if (kept.policy || fp.policy) merged.policy = { ...kept.policy, ...fp.policy };
  return Object.keys(merged).length > 0 ? merged : undefined;
}

function stateOf(fp: FingerprintConfig | undefined, flag: string): string {
  const keys = DIMENSION_SETTINGS[flag] || [];
  if (CAN_BE_OFF.has(flag) && keys.length > 0 && keys.every((key) => fp?.[key] === "off")) {
    return "off";
  }
  return "";
}

export function fillFingerprint(fp?: FingerprintConfig): void {
  const enabled = Boolean(fp);
  const maskingCheck = $<HTMLInputElement>("#masking-enabled");
  const maskingDetails = $<HTMLDetailsElement>("#masking-details");
  if (maskingCheck) maskingCheck.checked = enabled;
  if (maskingDetails) maskingDetails.open = enabled;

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
  setFieldVal("#fp-fonts", Array.isArray(fp?.fonts) ? fp.fonts.join("\n") : "");
  setFieldVal("#fp-webrtc-policy", fp?.policy?.webrtc_policy);
  setFieldVal("#fp-webrtc-public", webrtc?.public_ip);
  setFieldVal("#fp-webrtc-local", webrtc?.local_ip);
  setFieldVal("#fp-seed", fp?.seed);

  for (const sel of document.querySelectorAll<HTMLSelectElement>("select.masking-flag")) {
    sel.value = stateOf(fp, sel.dataset.flag ?? "");
  }
  setFieldVal("#flag-canvas", fp?.policy?.canvas_noise);
  setFieldVal("#flag-geo-popup", fp?.geolocation === "off" ? "Block" : "");
}
