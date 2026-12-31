export function $<T extends HTMLElement = HTMLElement>(sel: string): T | null {
  return document.querySelector<T>(sel);
}

export interface ElementOptions {
  className?: string;
  text?: string | null;
  attrs?: Record<string, string>;
}

export function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  { className, text, attrs }: ElementOptions = {},
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text != null) node.textContent = text;
  if (attrs) {
    for (const [key, value] of Object.entries(attrs)) {
      node.setAttribute(key, value);
    }
  }
  return node;
}

export function setFieldVal(sel: string, val: string | number | null | undefined): void {
  const node = $<HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement>(sel);
  if (node) node.value = val == null ? "" : String(val);
}

export function getFieldVal(sel: string): string {
  return $<HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement>(sel)?.value ?? "";
}

export function setStatus(msg: string): void {
  const statusEl = $("#status");
  if (statusEl) statusEl.textContent = msg;
}
