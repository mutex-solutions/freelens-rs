# Freelens desktop workspace

## Operating model

The Cluster catalog card itself opens a context (the pinned star only fixes it as a sidebar/picker shortcut). The masthead sets context and namespace. A green point indicates a successful cluster request; the separate Bridge pill reports the approval bridge, **not** cluster health. The overview intentionally covers the entire cluster. Tables and pod tools identify their scope. Context changes clear selection, split view, and dock sessions so a draft or shell cannot silently follow the user to another cluster. Export unsaved edits before switching. The catalog previews independently saved kubeconfigs by path; configure the host's `KUBECONFIG` to make those contexts available throughout the workspace.

The left tree groups kinds by task. Star a view to keep it above the tree. Navigation tabs are shortcuts to recent views, not independent copies of the cluster session. Split opens a second resource list with its own search, sort, columns and selection. The second pane refreshes on scope change or manual refresh; the primary list subscribes to snapshots and changes, reverting to five-second polling when the watch is unavailable. Tables page the loaded data, not unreturned rows beyond a server limit. Bulk selection supports copying names, not destructive operations.

The right inspector is transient and can be docked to the right or bottom (resizable, DevTools-style) with logs wrapped or horizontally scrollable. Docked detail panel preserves the same tabs and actions. The lower dock holds long-lived tools: logs, terminals, YAML drafts, Helm files, port forwards and plan previews. Drag its upper edge to resize. Minimizing or switching dock tabs keeps their sessions mounted; closing a session releases its listener and asks the host to stop its stream. Use **Stop** to end a port forward; it is a host process independent of the view. Leaving the full-page terminal ends that session; use the dock to keep terminals while navigating.

Closing an edited YAML tab asks for confirmation. The editor compares the draft to the opening text and ignores differences in line endings. **Close tool** is disabled on edited tabs while the interface shows planning in progress. Drafts stay in memory and are never saved or applied automatically.

## Visual language

The Switchpoint mark (two angular routing blocks forming an F plus an amber cluster node) marks the workspace. The navigation rail and tab strip use a quiet surface, while selected items get a narrow accent edge. Status uses both text and color. Inter Variable, SVG icons, the Monaco editor worker and xterm are bundled locally. No font or editor CDN is required.

- `workspace.ts` defines the route groups, preference mapping, built-in palettes and workspace state. Freelens, Ayu, Ayu Mirage, Dracula, Graphite, Catppuccin, Solarized and High Contrast provide base, panel and hue values. Light mode uses neutral paper surfaces with a darker theme-derived accent. A custom accent overrides the theme hue. Import a `freelens.app/v1` Theme under **Preferences → Personalization**; Duplicate creates a YAML starting point. The renderer uses background, panel, foreground and accent; host-only fields may not affect the preview.
- `workspace.css` derives text, secondary text, borders, hover, accent and status tokens. `styles.css` holds shared tables, forms, indicators, approval dialogs and detail rules. `panels.css` handles tools, overlays and responsive behavior. Use the semantic tokens rather than literal colors. The terminal has a fixed dark canvas for ANSI text.
- Type sizes range from 10–12 px for labels through 13 px for primary data and 21–23 px for headings. Controls use 6 px corners and panels use 10 px. The layout prioritizes rows and wrapping over decorative whitespace. Narrow panes stack overview sections; narrow windows replace the rail with a dismissible overlay and hide split mode. Motion respects reduced-motion preferences.
- Metrics compare current node usage to requested pod resources, **not** to capacity. The bars share a local maximum per unit; there is no invented time series. Missing metrics show a dash. The pod ring shows phase counts and provides a labeled numeric legend.

## Keyboard map

| Key | Action |
| --- | --- |
| Ctrl/⌘ K | Find views, contexts, namespaces, loaded resources, enabled extension interfaces and commands |
| ↑ / ↓, Enter | Move through palette matches and run the selected command |
| `/` | Focus the current view's search field, or open the palette |
| F1–F4, F6–F12 | Activate hotbar slots in order; edit slots under Preferences → App |
| F5 | Refresh connection, active view, selection and supporting data |
| Ctrl/⌘ Enter | Submit an action form or active YAML draft **for planning**, never approve |
| Esc | Cancel a draft-discard prompt; close the palette, notifications, review, action or detail; otherwise minimize the dock |
| Tab / Shift Tab | Move among controls; Enter or Space activates a focused button |

Function keys and `/` do not take over typing in the editor, terminal or form fields. Native window shortcuts can take precedence. Focus inside an extension belongs to the sandbox; return focus to the parent before using workspace shortcuts.

## Boundaries and failure handling

`api.ts` uses native Tauri IPC when `__TAURI_INTERNALS__` is present. It never substitutes demo data for failed native requests. `live.ts` listens before starting a stream, buffers early messages until its ID is known and filters other sessions. Log text is bounded; unsupported streaming falls back to current-log snapshots, not previous-container data. Queries ignore late responses after unmount. Unavailable editor imports fall back to a textarea; terminal failures produce a status instead of an imitation shell.

Resource changes, one-shot exec, Helm operations and GitOps patches create plans. The server diff, context, targets, expiry and risk in the review dialog are authoritative. Local YAML validation only checks syntax and identity. The in-editor diff compares the draft with its opening snapshot. Do not apply redaction markers as real values. Secret rows expose only their summary. Helm YAML is reserialized with Secret objects and common sensitive keys hidden; arbitrary free-form chart values may still contain private material. Treat outputs, logs and copied prompts as sensitive.

Interactive pod shells require an explicit direct-access confirmation and are not plan-mediated per keystroke. Local tools, repository changes, forwards and package management use their dedicated commands. Mutating plugins require explicit consent. The assistant assembles local evidence without an external model. Proxy and trust settings are persisted for the host; the renderer does not change the webview TLS policy.

Extensions render only in `sandbox="allow-scripts"` frames with opaque origins and host-supplied CSP. The parent stamps the Tauri script nonce, verifies the active frame's `event.source` and request shape, and forwards the installed extension identity to the capability broker. Replies target the same frame; the activity list records methods and outcomes. Do not add same-origin access or render package HTML in the host DOM.

## Development checks

From this package, run `pnpm install --frozen-lockfile`, then `pnpm build` for strict TypeScript and Vite. `pnpm dev` or `pnpm preview` in an ordinary browser shows a labeled **DEMO** session. The simulator uses synthetic records and stores demo preferences locally. Its terminal echoes input without executing it. It does not model all API errors, command effects or streaming lifetimes. Do not enter real credentials.

Smoke path: overview → Pods → inspect YAML and logs → move logs into dock → open a template and preview its diff → Deployments → Scale → review a **demo** plan → confirm an audit entry → open the demo extension and request contexts → toggle variant and reload. Verify a narrow viewport, an unavailable metrics source and a context change with dock tabs open. Native integration requires a separate Tauri-hosted run with a test cluster.

Draft-close regression (manual, in the demo; there is no UI test harness):

1. **Apply YAML**, type a ConfigMap, **Preview diff**, then **Close tool**. A "Discard draft?" dialog names the tab. **Cancel** and, on a second try, Esc both keep the tab, the diff preview and the exact text (**Export** to compare); the dock stays expanded.
2. Open a second edited manifest and a terminal. Close the first manifest and choose **Discard draft**: only that tab closes and the second draft is intact. The terminal closes without a prompt.
3. Close a blank manifest, an untouched **Create resource** template, and a template edited then undone. None prompts. Repeat the undo with a template that mixes CRLF and LF.
4. With an edited manifest open, switch context. One context-switch confirmation appears; dismissing it keeps the draft, accepting it closes the dock tools.
5. With plan creation delayed, choose **Review plan** on an edited manifest. Its **Close tool** is disabled until the review opens or planning fails; a terminal tab still closes.

Node detail includes a Pods tab (pods scheduled on that node, filtered by namespace/status/search with an Open in Pods view link). The Pods view offers inline namespace, node and status filters; node filtering uses the Kubernetes field selector spec.nodeName. Overview content is capped to a readable centered width on ultrawide windows.
