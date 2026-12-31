# Design System Specification: Profile Manager Desktop Client (`design.md`)

> Measured direction for `examples/tauri-profile-manager`. Structured around a high-density desktop browser-profile workspace with crisp light surfaces, cool slate borders, cobalt primary actions, and a matched dark theme.

## 1. Design Read & Dials

Reading this as: desktop multi-profile browser automation client for QA engineers and operators, in a crisp light-first operational workspace style (with an optional dark theme), dial **ENERGY 1 / RHYTHM 2 / MOTION 1**.

- **Core job of the screen:** locate a browser profile, verify its OS/engine/proxy/isolation state at a glance, and launch or stop it in one click.
- **Primary focal point:** the profile workspace table and its single cobalt primary action (`New profile` / `Launch`).
- **Identity motif:** cool off-white canvas (`#f5f7fb`), pure white elevated surfaces (`#ffffff`), hairline cool-blue borders (`#e4ecfb` / `#eaecf0`), and cobalt (`#005ff9`) reserved strictly for the primary action, active nav marker, and focus rings.

## 2. CSS Custom Properties (`:root`)

```css
:root {
  /* Surfaces (Light Desktop Default) */
  --bg-canvas: #f5f7fb;
  --bg-sidebar: #ffffff;
  --bg-surface: #ffffff;
  --bg-surface-subtle: #f5f8ff;
  --bg-surface-hover: #ebf3ff;
  --bg-chip: #e6eaf5;

  /* Ink & Contrast (All pairs verified >= 4.5:1) */
  --ink-primary: #101828;
  --ink-secondary: #3a4054;
  --ink-muted: #475467;
  --ink-on-accent: #ffffff;

  /* Borders */
  --border-default: #eaecf0;
  --border-cool: #e4ecfb;
  --border-strong: #c7d9fb;

  /* Accent (Single deliberate accent) */
  --accent-primary: #005ff9;
  --accent-hover: #004fd1;
  --accent-subtle: #ebf3ff;
  --focus-ring: #005ff9;

  /* Semantic Status (Paired with icon + text label) */
  --status-running-bg: #ecfdf3;
  --status-running-fg: #025e34;
  --status-info-bg: #ebf3ff;
  --status-info-fg: #1d4ed8;
  --status-warn-bg: #fff7ed;
  --status-warn-fg: #9a3412;
  --status-error-bg: #fef3f2;
  --status-error-fg: #b42318;

  /* Typography */
  --font-sans: "Heebo", "Roboto", -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
  --font-mono: ui-monospace, SFMono-Regular, "SF Mono", Menlo, Consolas, monospace;
  --text-page-title: 1.25rem;
  --text-section: 1rem;
  --text-body: 0.875rem;
  --text-label: 0.8125rem;
  --text-micro: 0.75rem;
  --leading-tight: 1.25;
  --leading-body: 1.5;

  /* Radii (Deliberate hierarchy, never uniform pills) */
  --radius-xs: 4px;
  --radius-sm: 8px;
  --radius-md: 12px;
  --radius-lg: 16px;
  --radius-pill: 999px;

  /* Spacing & Layout */
  --sidebar-width: 236px;
  --sidebar-collapsed: 64px;
  --topbar-height: 56px;
  --row-height: 52px;
  --space-1: 4px;
  --space-2: 8px;
  --space-3: 12px;
  --space-4: 16px;
  --space-5: 20px;
  --space-6: 24px;

  /* Elevation (Restrained, functional only) */
  --shadow-card: 0 1px 2px rgba(16, 24, 40, 0.04);
  --shadow-popover: 0 4px 12px rgba(16, 24, 40, 0.08);
  --shadow-modal: 0 12px 48px rgba(4, 94, 248, 0.13), 0 4px 12px rgba(16, 24, 40, 0.04);

  /* Motion (MOTION 1: crisp state transitions only) */
  --ease-ui: 120ms ease;
}

[data-theme="dark"] {
  --bg-canvas: #0b0f1a;
  --bg-sidebar: #10131c;
  --bg-surface: #161b22;
  --bg-surface-subtle: #1c222d;
  --bg-surface-hover: #212938;
  --bg-chip: #21262d;

  --ink-primary: #f0f6fc;
  --ink-secondary: #c9d1d9;
  --ink-muted: #8b949e;
  --ink-on-accent: #ffffff;

  --border-default: #30363d;
  --border-cool: #2a3550;
  --border-strong: #3b4b70;

  --accent-primary: #1f6feb;
  --accent-hover: #388bfd;
  --accent-subtle: #0d274c;
  --focus-ring: #58a6ff;

  --status-running-bg: #132e1b;
  --status-running-fg: #3fb950;
  --status-info-bg: #0d274c;
  --status-info-fg: #58a6ff;
  --status-warn-bg: #3b2c0f;
  --status-warn-fg: #e3b341;
  --status-error-bg: #381515;
  --status-error-fg: #f85149;

  --shadow-card: 0 1px 2px rgba(0, 0, 0, 0.24);
  --shadow-popover: 0 8px 24px rgba(0, 0, 0, 0.42);
  --shadow-modal: 0 24px 64px rgba(0, 0, 0, 0.56);
}
```

## 3. Verified Contrast Matrix (WCAG AA)

Every text pairing below was measured with `contrast-check.py`:

| Pairing (Foreground on Background) | Ratio | Normal Text (4.5:1) | Large Text (3.0:1) |
|---|---:|---|---|
| `#101828` on `#ffffff` (primary text on card/table) | 17.75:1 | PASS | PASS |
| `#101828` on `#f5f7fb` (primary text on canvas) | 16.55:1 | PASS | PASS |
| `#3a4054` on `#ffffff` (secondary text on surface) | 10.29:1 | PASS | PASS |
| `#475467` on `#ffffff` (muted labels on surface) | 7.69:1 | PASS | PASS |
| `#475467` on `#f5f7fb` (muted labels on canvas) | 7.17:1 | PASS | PASS |
| `#ffffff` on `#005ff9` (primary button text) | 5.24:1 | PASS | PASS |
| `#025e34` on `#ecfdf3` (running status badge) | 7.50:1 | PASS | PASS |
| `#1d4ed8` on `#ebf3ff` (engine / info badge) | 6.00:1 | PASS | PASS |
| `#9a3412` on `#fff7ed` (warning / proxy-check badge) | 6.88:1 | PASS | PASS |
| `#b42318` on `#fef3f2` (error / failed status badge) | 6.05:1 | PASS | PASS |
| `#f0f6fc` on `#161b22` (dark primary text on card) | 15.89:1 | PASS | PASS |
| `#8b949e` on `#161b22` (dark muted labels on card) | 5.62:1 | PASS | PASS |
| `#ffffff` on `#1f6feb` (dark primary button text) | 4.63:1 | PASS | PASS |

## 4. Desktop Shell & Information Architecture

Structure the Tauri window as a two-pane operational client rather than stacked marketing cards:

1. **Left Navigation Rail (`236px` expanded, collapsible to `64px` icon rail with `aria-expanded`):**
   - **Workspace Switcher** pinned at top (select active workspace or create one via compact inline action).
   - **Primary Views** grouped cleanly with quiet section labels:
     - `All Profiles` (with real live count badge)
     - `Running Sessions` (active CDP / WebDriver instances)
     - `Login Orchestrator` (concurrent multi-account flows + pairwise cookie isolation matrix)
     - `Proxies` (saved proxy presets and geo routing)
   - **Folders / Groups** tree beneath Primary Views (`All folders`, user-created folders, tag filter shortcuts).
   - **Footer** pinned to bottom: local WebDriver API endpoint status (`127.0.0.1:<port>` with single state dot that marks real server state, no pulsing loop) and light/dark theme toggle.
2. **Sticky Workspace Topbar (`56px`):**
   - Left: view title + instant search input (`Search profiles by name, tag, or proxy`) + compact folder/tag filter dropdowns.
   - Right: bulk action bar (appears only when one or more rows are checked: `Start Selected`, `Stop Selected`, `Delete`), `Refresh`, and the single primary cobalt button (`New Profile`).
3. **Main Content Region (`#f5f7fb` canvas with `#ffffff` table surface):**
   - **Profiles Table** (replaces loose cards on desktop so operators scan 12+ profiles at once):
     - Columns chosen for operational decisions: checkbox, **Profile Name** (plus folder/tag chips), **Status** (`Stopped` / `Starting` / `Running` badge with icon + label), **Browser & OS** (engine badge + OS persona), **Proxy** (redacted host + country code or `Direct`), **Notes / Last Run**, and **Actions** (`Start` / `Stop` primary row action + `Edit` / `Clone` / `Delete` secondary buttons).
     - Row height `52px`, subtle `#f5f8ff` hover row highlight, crisp `1px solid #eaecf0` row dividers, zero decorative left stripes.
   - **Profile Editor Drawer / Modal (`520px` right slide-over or centered dialog, `--shadow-modal`):**
     - Tabbed configuration inside the drawer: **Overview** (name, folder, tags, notes), **Proxy** (direct / HTTP / SOCKS5 + test button), **Browser & Fingerprint** (engine mode Pure CDP vs WebDriver, OS persona, screen/timezone/WebRTC policy), and **Storage & Cookies** (profile vault path, import/export cookies).
     - Closes on `Escape` and returns focus to the trigger button.
   - **Concurrent Login Orchestrator & Pairwise Isolation Matrix:**
     - Split two-column operational deck (`1fr 1fr` >= `1024px`, single column `< 1024px`): left column holds target portal URL, selectors, and persona table; right column holds live session stepper cards (`Launch` -> `Navigate` -> `Auth` -> `Verify`) and the pairwise cookie intersection table (`J_A ∩ J_B = ∅`) rendered in `--font-mono`.

## 5. Typography Scale

| Role | Size | Weight | Line Height | Font |
|---|---:|---:|---:|---|
| View Heading (`h1`) | `20px` (`1.25rem`) | `700` | `26px` | `--font-sans` |
| Section Heading (`h2`) | `16px` (`1rem`) | `600` | `22px` | `--font-sans` |
| Card / Drawer Subheading (`h3`) | `14px` (`0.875rem`) | `600` | `20px` | `--font-sans` |
| Table Cell & Body (`p`, `td`) | `14px` (`0.875rem`) | `400` / `500` | `20px` | `--font-sans` |
| Form Label & Table Header (`th`) | `12px` (`0.75rem`) | `600` | `16px` | `--font-sans` |
| Selectors, Context IDs, Cookies | `12px` (`0.75rem`) | `400` / `500` | `18px` | `--font-mono` |

## 6. Component & State Rules

- **Empty states:** name why the list is empty and supply the exact action (`No profiles in this workspace. Create a profile to launch an isolated browser session.`). Filtered-to-zero states provide a `Reset filters` button.
- **Loading states:** disable only the active button with explicit status text (`Starting...`, `Verifying isolation...`) and render structured table skeleton rows while fetching workspace data.
- **Error states:** inline alert banner (`role="alert"`) paired with an error icon, the concrete failure message from Tauri IPC, and a `Retry` action. Never color-only.
- **Buttons & Affordances:** native `<button type="button">` for actions, `cursor: pointer` on enabled controls, `cursor: not-allowed` on disabled controls, `:focus-visible` `2px solid var(--focus-ring)` with `2px` offset in both themes. Never remove focus outlines.
- **Window Toolbar (`toolbar.html` / `toolbar.css`):** compact `40px` address bar for launched webview windows using matching `--bg-surface`, `--border-default`, `--ink-primary`, and `--focus-ring` tokens.

## 7. Responsive Breakpoints (3 States)

1. **Wide Desktop (`>= 1120px`):** `236px` expanded sidebar + full 7-column profile table + 2-column orchestrator deck.
2. **Compact Desktop / Small Window (`760px` to `1119px`):** `64px` collapsed icon sidebar (with accessible tooltips/`aria-label` + expand toggle), Notes column hidden into row detail drawer, orchestrator stacks cleanly to 1 column.
3. **Narrow Viewport (`< 760px`):** sidebar moves into a dismissible slide-over drawer triggered by a labeled `Menu` button (`44x44px` tap target, closes on `Escape` and restores focus), profile table reflows into stacked summary rows with zero horizontal overflow, and all interactive controls meet `44x44px` minimum touch targets with `8px` spacing.

## 8. Decision Reasons (R-31)

- **Why cool off-white `#f5f7fb` + `#ffffff` cards by default with `#0b0f1a` dark mode:** long profile tables with dense status pills and proxy metadata scan faster with lower glare on crisp cool-neutral surfaces, while dark mode preserves parity for operators working in dark desktop environments.
- **Why single cobalt accent `#005ff9`:** separates primary launch/create actions and keyboard focus from semantic green/amber/red session state indicators without color competition.
- **Why table layout over profile card grid on desktop:** operators compare status, browser engine, proxy exit, and tags across dozens of profiles simultaneously; tabular alignment makes scanning and bulk selection direct.
- **Why `MOTION 1`:** desktop automation tools prioritize immediate feedback over decorative animation; transitions stay at `120ms` on hover/focus/drawer toggles and turn off under `prefers-reduced-motion: reduce`.
