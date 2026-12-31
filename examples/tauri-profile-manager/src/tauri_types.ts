export type {
  ApiStatus,
  Bookmark,
  BrowserCookie,
  BrowserCore,
  BrowserCoreSource,
  Engine,
  Folder,
  MultiLoginAccount,
  MultiLoginContextResult,
  MultiLoginErrorEntry,
  MultiLoginReport,
  MultiLoginRequest,
  MultiLoginSelectors,
  NewProfile,
  PairwiseIsolationEntry,
  Profile,
  RandomizeRequest,
  Randomized,
  ReferrerRule,
  SessionInfo,
  StorageStatus,
  Tag,
  Value,
  Workspace,
} from "./generated_types.js";

import type {
  BrowserCookie,
  Folder,
  MultiLoginContextResult,
  PairwiseIsolationEntry,
  Randomized,
  Tag,
  Workspace,
} from "./generated_types.js";

export type TagItem = Tag;
export type FolderItem = Folder;
export type WorkspaceItem = Workspace;
export type RandomizeResult = Randomized;
export type CookieEntry = BrowserCookie;
export type MultiLoginContextReport = MultiLoginContextResult;
export type MultiLoginPairReport = PairwiseIsolationEntry;

export interface TauriEvent<T> {
  event: string;
  payload: T;
}

export interface TauriGlobal {
  core: {
    invoke: <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
  };
  event: {
    listen: <T = unknown>(
      event: string,
      handler: (event: TauriEvent<T>) => void,
    ) => Promise<() => void>;
  };
}

declare global {
  interface Window {
    __TAURI__: TauriGlobal;
  }
}

export interface ProfilePagePayload {
  url: string;
  loading: boolean;
}

export interface ApiEnvelope<T = unknown> {
  status?: {
    error_code?: string | number;
    message?: string;
  };
  data: T;
}

export interface FingerprintScreen {
  width: number;
  height: number;
}

export interface FingerprintWebGl {
  vendor?: string;
  renderer?: string;
}

export interface FingerprintMediaDevices {
  audio_inputs: number;
  audio_outputs: number;
  video_inputs: number;
}

export interface FingerprintWebRtc {
  public_ip?: string;
  local_ip?: string;
}

export interface FingerprintPolicy {
  webrtc_policy?: string;
  canvas_noise?: string;
  [key: string]: unknown;
}

export interface FingerprintConfig {
  os_type?: string;
  platform?: string;
  hardware_concurrency?: number;
  device_memory?: number;
  max_touch_points?: number;
  vendor?: string;
  languages?: string;
  accept_languages?: string;
  timezone?: string;
  screen?: FingerprintScreen;
  pixel_ratio?: number;
  color_depth?: number;
  webgl?: FingerprintWebGl;
  media_devices?: FingerprintMediaDevices | "off" | "random";
  fonts?: string[] | "random";
  webrtc?: FingerprintWebRtc | "off" | "random";
  geolocation?: string;
  seed?: number;
  policy?: FingerprintPolicy;
  [key: string]: unknown;
}

export interface Persona {
  id: string;
  name: string;
  role: string;
  username: string;
  password: string;
  os: string;
  engine: string;
  profileId: string | null;
  status: "idle" | "running" | "success" | "error";
  sessionId: string | null;
  cookiesCount: number;
  contextId: string | null;
  partitionDigest?: string | null;
  currentStep: number;
  stepDetail: string;
  cookies: CookieEntry[];
}
