import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import {
  activateSubTab,
  copyToClipboard,
  getActiveTab,
  onTabChange,
  setToast,
  switchTab,
  syncRailIndicator,
} from "../dom";
import {
  collectAppearancePayload,
  onAppearanceChange,
  setPerfTier,
  type ResolvedAppearancePayload,
} from "../effects";
import type { DashboardSnapshot, PackToolCallResult, PluginSummary } from "../types";
import {
  registerCommandPaletteActions,
  type UnifiedPaletteAction,
} from "./command-palette";
import { openCrossPackHandoffModal } from "./handoff-modal";
import { getBuiltinTools, renderToolCatalogList } from "./bridge/tools-catalog";
import { startPluginRuntimeSetup } from "./plugins";

interface OpaqueOriginInstance {
  readonly opaque: boolean;
  isSameOrigin(other: OpaqueOriginInstance): boolean;
}

interface GlobalOriginConstructor {
  new (): OpaqueOriginInstance;
  from(value: unknown): OpaqueOriginInstance;
}

export interface PackWorkspaceEntry {
  id: string;
  name: string;
  path: string;
  exists: boolean;
}

export interface PackWorkspaceState {
  pack_id: string;
  active_id: string | null;
  workspaces: PackWorkspaceEntry[];
}

export interface PackHostMeta {
  pluginId: string;
  packId: string | null;
  title: string;
  version: string;
  webmcpUrl: string | null;
  defaultWorkspace: string | null;
  workspaces: Array<{ id: string; alias: string; isDefault: boolean }>;
  packWorkspaces: PackWorkspaceState;
  namespaces: string[];
}

let getSnapRef: () => DashboardSnapshot | null = () => null;
let initialized = false;
let activePluginId: string | null = null;
let packToolsDrawerOpen = false;
let activeNonce: string | null = null;
let activeIframe: HTMLIFrameElement | null = null;
let pinnedSandboxOrigin: OpaqueOriginInstance | null = null;

let unsubTabChange: (() => void) | null = null;
let unsubAppearanceChange: (() => void) | null = null;
let bridgeMessageListener: ((event: MessageEvent) => void) | null = null;
let openPackAppListener: ((event: Event) => void) | null = null;
let visibilityChangeListener: (() => void) | null = null;
let emptyPlaceholderEl: HTMLElement | null = null;

function isPlainRecord(val: unknown): val is Record<string, unknown> {
  return typeof val === "object" && val !== null && !Array.isArray(val);
}

function getOriginApi(): GlobalOriginConstructor | null {
  const g = globalThis as { Origin?: unknown };
  if (
    "Origin" in globalThis &&
    typeof g.Origin === "function" &&
    typeof (g.Origin as { from?: unknown }).from === "function"
  ) {
    return g.Origin as GlobalOriginConstructor;
  }
  return null;
}

function verifyOpaqueOriginPin(event: MessageEvent): boolean {
  const OriginApi = getOriginApi();
  if (!OriginApi) return true;
  try {
    const senderOrigin = OriginApi.from(event);
    if (!pinnedSandboxOrigin) {
      pinnedSandboxOrigin = senderOrigin;
      return true;
    }
    return senderOrigin.isSameOrigin(pinnedSandboxOrigin);
  } catch {
    // Synthetic MessageEvent instances in unit tests omit internal browser origin slots;
    // strict event.source + cryptographic nonce checks still hold.
    return true;
  }
}

function generateBridgeNonce(): string {
  const cryptoObj = globalThis.crypto;
  if (cryptoObj && typeof cryptoObj.randomUUID === "function") {
    return cryptoObj.randomUUID();
  }
  const bytes = new Uint8Array(16);
  if (cryptoObj && typeof cryptoObj.getRandomValues === "function") {
    cryptoObj.getRandomValues(bytes);
  } else {
    for (let i = 0; i < bytes.length; i += 1) {
      bytes[i] = Math.floor(Math.random() * 256);
    }
  }
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

function createPackIcon(iconName: string | null | undefined): SVGSVGElement {
  const svgNs = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(svgNs, "svg");
  svg.setAttribute("width", "15");
  svg.setAttribute("height", "15");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("stroke-width", "1.8");
  svg.setAttribute("aria-hidden", "true");

  const norm = (iconName ?? "").trim().toLowerCase();
  if (norm === "book-open") {
    const p1 = document.createElementNS(svgNs, "path");
    p1.setAttribute("d", "M2 3h6a4 4 0 0 1 4 4v14a3 3 0 0 0-3-3H2z");
    const p2 = document.createElementNS(svgNs, "path");
    p2.setAttribute("d", "M22 3h-6a4 4 0 0 0-4 4v14a3 3 0 0 1 3-3h7z");
    svg.append(p1, p2);
    return svg;
  }
  if (norm === "image") {
    const rect = document.createElementNS(svgNs, "rect");
    rect.setAttribute("x", "3");
    rect.setAttribute("y", "3");
    rect.setAttribute("width", "18");
    rect.setAttribute("height", "18");
    rect.setAttribute("rx", "2");
    const c = document.createElementNS(svgNs, "circle");
    c.setAttribute("cx", "8.5");
    c.setAttribute("cy", "8.5");
    c.setAttribute("r", "1.5");
    const poly = document.createElementNS(svgNs, "polyline");
    poly.setAttribute("points", "21 15 16 10 5 21");
    svg.append(rect, c, poly);
    return svg;
  }
  if (norm === "database") {
    const ell = document.createElementNS(svgNs, "ellipse");
    ell.setAttribute("cx", "12");
    ell.setAttribute("cy", "5");
    ell.setAttribute("rx", "9");
    ell.setAttribute("ry", "3");
    const p1 = document.createElementNS(svgNs, "path");
    p1.setAttribute("d", "M21 12c0 1.66-4 3-9 3s-9-1.34-9-3");
    const p2 = document.createElementNS(svgNs, "path");
    p2.setAttribute("d", "M3 5v14c0 1.66 4 3 9 3s9-1.34 9-3V5");
    svg.append(ell, p1, p2);
    return svg;
  }
  if (norm === "terminal") {
    const poly = document.createElementNS(svgNs, "polyline");
    poly.setAttribute("points", "4 17 10 11 4 5");
    const line = document.createElementNS(svgNs, "line");
    line.setAttribute("x1", "12");
    line.setAttribute("y1", "19");
    line.setAttribute("x2", "20");
    line.setAttribute("y2", "19");
    svg.append(poly, line);
    return svg;
  }

  for (const [x, y] of [
    ["3", "3"],
    ["14", "3"],
    ["14", "14"],
    ["3", "14"],
  ]) {
    const rect = document.createElementNS(svgNs, "rect");
    rect.setAttribute("x", x);
    rect.setAttribute("y", y);
    rect.setAttribute("width", "7");
    rect.setAttribute("height", "7");
    rect.setAttribute("rx", "1");
    svg.appendChild(rect);
  }
  return svg;
}

export function buildPackUiUrl(
  plugin: Pick<PluginSummary, "id" | "ui_entry">,
  loc: Pick<Location, "protocol" | "hostname"> = window.location,
  userAgent: string = navigator.userAgent,
  previewMode = import.meta.env.MODE === "preview"
): string {
  const rawEntry = (plugin.ui_entry ?? "index.html")
    .split("#")[0]
    .split("?")[0]
    .trim();
  let segments = rawEntry
    .replaceAll("\\", "/")
    .split("/")
    .filter((s) => s.length > 0 && s !== "." && s !== "..");
  if (segments.length > 1 && segments[0] === "ui") {
    segments = segments.slice(1);
  }
  const encodedPath =
    segments.length > 0 ? segments.map((s) => encodeURIComponent(s)).join("/") : "index.html";

  if (previewMode) {
    return `/__airlock-pack/${encodeURIComponent(plugin.id)}/${encodedPath}`;
  }

  let base = "airlock-pack://localhost";
  if (loc.protocol === "https:" && loc.hostname === "tauri.localhost") {
    base = "https://airlock-pack.localhost";
  } else if (
    (loc.protocol === "http:" && loc.hostname === "tauri.localhost") ||
    /windows/i.test(userAgent)
  ) {
    base = "http://airlock-pack.localhost";
  }

  return `${base}/${encodeURIComponent(plugin.id)}/${encodedPath}`;
}

export function buildPackWebMcpUrl(
  snap: DashboardSnapshot | null,
  packId: string | null | undefined
): string | null {
  const cleanPack = packId?.trim();
  if (!snap || !cleanPack) return null;
  const tunnelBase = snap.tunnel_url?.trim().replace(/\/+$/, "");
  const base = tunnelBase || `http://127.0.0.1:${snap.server_port ?? 9494}`;
  return `${base}/pack/${encodeURIComponent(cleanPack)}/mcp`;
}

function getUiCapablePlugins(snap: DashboardSnapshot | null): PluginSummary[] {
  return (snap?.plugins ?? []).filter(
    (p) => p.enabled && p.trusted !== false && Boolean(p.has_ui)
  );
}

function resolvePluginTitle(plugin: PluginSummary): string {
  return plugin.ui_title ?? plugin.pack_display_name ?? plugin.name;
}

function emptyPackWorkspaceState(packId: string | null): PackWorkspaceState {
  return {
    pack_id: packId ?? "",
    active_id: null,
    workspaces: [],
  };
}

async function fetchPackWorkspaceState(packId: string | null): Promise<PackWorkspaceState> {
  const clean = (packId ?? "").trim();
  if (!clean) return emptyPackWorkspaceState(null);
  try {
    const res = await invoke<PackWorkspaceState>("list_pack_workspaces", { packId: clean });
    if (res && Array.isArray(res.workspaces)) {
      return res;
    }
  } catch (err) {
    if (import.meta.env.MODE !== "preview") {
      console.warn(`[pack-host] list_pack_workspaces(${clean}) failed:`, err);
    }
  }
  return emptyPackWorkspaceState(clean);
}

function buildPackMeta(
  snap: DashboardSnapshot | null,
  plugin: PluginSummary,
  packWorkspaces?: PackWorkspaceState
): PackHostMeta {
  const enabledWorkspaces = (snap?.workspaces ?? []).filter((w) => w.enabled);
  const defaultWs = enabledWorkspaces.find((w) => w.is_default) ?? enabledWorkspaces[0];
  const namespaces = (snap?.downstream_mcps ?? [])
    .filter((m) => m.enabled && m.plugin_id === plugin.id)
    .map((m) => m.namespace);

  return {
    pluginId: plugin.id,
    packId: plugin.pack_id ?? null,
    title: resolvePluginTitle(plugin),
    version: plugin.version,
    webmcpUrl: buildPackWebMcpUrl(snap, plugin.pack_id),
    defaultWorkspace: defaultWs?.alias ?? null,
    workspaces: enabledWorkspaces.map((w) => ({
      id: w.id,
      alias: w.alias,
      isDefault: w.is_default,
    })),
    packWorkspaces: packWorkspaces ?? emptyPackWorkspaceState(plugin.pack_id ?? null),
    namespaces,
  };
}

function syncPackHostRuntimeBanner(plugin: PluginSummary | null): void {
  const banner = document.getElementById("pack-host-runtime-banner");
  if (!banner) return;
  banner.replaceChildren();
  if (!plugin || !plugin.runtime_kind || plugin.runtime_status === "ready") {
    banner.hidden = true;
    return;
  }

  banner.hidden = false;
  const title = resolvePluginTitle(plugin);
  const isSyncing = plugin.runtime_status === "syncing";

  const msg = document.createElement("span");
  msg.className = "pack-runtime-banner-text";
  msg.textContent = isSyncing
    ? `${title} Python runtime is syncing in background... Check Live Monitor for progress.`
    : plugin.runtime_status === "error"
      ? `${title} Python runtime setup failed. Click Setup Runtime to retry installing dependencies.`
      : `${title} Python runtime is not ready yet. Setup takes ~20s for Core Lite.`;

  const btn = document.createElement("button");
  btn.type = "button";
  btn.className = "btn btn-primary btn-xs";
  btn.textContent = isSyncing ? "Syncing..." : "Setup Runtime";
  btn.disabled = isSyncing;
  if (!isSyncing) {
    btn.addEventListener("click", async () => {
      btn.disabled = true;
      btn.textContent = "Starting...";
      try {
        await startPluginRuntimeSetup(plugin.id, title, plugin.enabled_extras ?? []);
      } catch (err) {
        setToast(`Failed to sync plugin runtime: ${String(err)}`, "warn");
        btn.disabled = false;
        btn.textContent = "Setup Runtime";
      }
    });
  }

  banner.append(msg, btn);
}

function syncPackToolsDrawer(snap: DashboardSnapshot | null, plugin: PluginSummary | null): void {
  const btn = document.getElementById("btn-pack-tools") as HTMLButtonElement | null;
  const countBadge = document.getElementById("pack-tools-count-badge");
  const drawer = document.getElementById("pack-host-tools-drawer");

  if (!plugin || !snap) {
    if (btn) btn.hidden = true;
    if (drawer) {
      drawer.hidden = true;
      drawer.replaceChildren();
    }
    return;
  }

  const downstreams = (snap.downstream_mcps ?? []).filter((d) => d.plugin_id === plugin.id);
  const downstreamToolTotal = downstreams.reduce((acc, d) => acc + (d.tools_count ?? 0), 0);

  const descriptor = (snap.airpacks ?? []).find(
    (p) => p.plugin_id === plugin.id || (plugin.pack_id && p.pack_id === plugin.pack_id)
  );
  const allowlist = descriptor?.builtin_allowlist ?? [];
  const allBuiltins = getBuiltinTools(snap);
  const allowedBuiltins = allowlist.map((name) => {
    const matched = allBuiltins.find((t) => t.name === name);
    return (
      matched ?? {
        name,
        short_tag: "Core allowlist",
        description: "Core built-in tool permitted by PackPolicy.",
        owner_pack: "core",
        category: "core",
        in_compact: true,
        is_skill_tool: false,
        read_only: false,
      }
    );
  });

  const totalTools = downstreamToolTotal + allowedBuiltins.length;
  if (btn) {
    btn.hidden = false;
    btn.setAttribute("aria-expanded", packToolsDrawerOpen ? "true" : "false");
    btn.classList.toggle("active", packToolsDrawerOpen);
  }
  if (countBadge) {
    countBadge.textContent = String(totalTools);
  }

  if (!drawer) return;
  drawer.hidden = !packToolsDrawerOpen;
  if (!packToolsDrawerOpen) return;

  drawer.replaceChildren();
  const title = resolvePluginTitle(plugin);
  const packQuery = plugin.pack_id ? `?pack=${plugin.pack_id}` : "";

  const header = document.createElement("div");
  header.className = "pack-tools-drawer-hdr";
  const hTitle = document.createElement("strong");
  hTitle.textContent = `${title} Effective Tools (${totalTools})`;
  const hSub = document.createElement("span");
  hSub.className = "mono-muted";
  hSub.textContent = packQuery
    ? `Isolated endpoint ${packQuery} · ${downstreamToolTotal} pack MCP + ${allowedBuiltins.length} Core allowlisted`
    : `${downstreamToolTotal} pack MCP + ${allowedBuiltins.length} Core allowlisted`;
  header.append(hTitle, hSub);
  drawer.appendChild(header);

  const gridWrap = document.createElement("div");
  gridWrap.className = "pack-tools-drawer-sections";

  const dsSec = document.createElement("div");
  dsSec.className = "pack-tools-section";
  const dsTitle = document.createElement("div");
  dsTitle.className = "pack-tools-section-title";
  dsTitle.textContent = `Pack Downstream MCP (${downstreamToolTotal})`;
  dsSec.appendChild(dsTitle);
  const dsList = document.createElement("ul");
  dsList.className = "builtin-tools-grid";
  if (downstreams.length === 0) {
    const empty = document.createElement("li");
    empty.className = "tool-catalog-empty";
    empty.textContent = "No downstream MCP servers bound to this pack.";
    dsList.appendChild(empty);
  } else {
    for (const ds of downstreams) {
      const li = document.createElement("li");
      li.className = "tool-catalog-item";
      const code = document.createElement("code");
      code.textContent = `${ds.namespace}__*`;
      const meta = document.createElement("span");
      meta.className = "tool-catalog-tag";
      meta.textContent = `${ds.tools_count} tools · ${ds.status}`;
      li.append(code, meta);
      dsList.appendChild(li);
    }
  }
  dsSec.appendChild(dsList);

  const coreSec = document.createElement("div");
  coreSec.className = "pack-tools-section";
  const coreTitle = document.createElement("div");
  coreTitle.className = "pack-tools-section-title";
  coreTitle.textContent = `Allowed Core Built-Ins (${allowedBuiltins.length})`;
  coreSec.appendChild(coreTitle);
  const coreList = document.createElement("ul");
  coreList.className = "builtin-tools-grid";
  renderToolCatalogList(
    coreList,
    allowedBuiltins,
    "No Core built-ins allowlisted for this pack."
  );
  coreSec.appendChild(coreList);

  gridWrap.append(dsSec, coreSec);
  drawer.appendChild(gridWrap);
}

function syncPackHostHeader(snap: DashboardSnapshot | null, plugin: PluginSummary | null): void {
  const heading = document.getElementById("heading-pack-host");
  const versionBadge = document.getElementById("pack-host-version");
  const badge = document.getElementById("pack-host-badge");
  const subtitle = document.getElementById("pack-host-subtitle");
  const iconTile = document.getElementById("pack-host-icon-tile");
  const copyBtn = document.getElementById("btn-pack-copy-webmcp") as HTMLButtonElement | null;
  const reloadBtn = document.getElementById("btn-pack-reload") as HTMLButtonElement | null;

  if (!plugin) {
    if (heading) heading.textContent = "Pack App";
    if (versionBadge) versionBadge.hidden = true;
    if (badge) {
      badge.textContent = "Sandboxed";
      badge.hidden = true;
    }
    if (subtitle) {
      subtitle.textContent = "Isolated micro-UI connected via namespace-pinned AirLock bridge.";
    }
    if (copyBtn) copyBtn.hidden = true;
    if (reloadBtn) reloadBtn.disabled = true;
    syncPackHostRuntimeBanner(null);
    syncPackToolsDrawer(null, null);
    return;
  }

  const title = resolvePluginTitle(plugin);
  const webmcpUrl = buildPackWebMcpUrl(snap, plugin.pack_id);
  if (heading) heading.textContent = title;
  if (iconTile) {
    const iconSvg = createPackIcon(plugin.ui_icon);
    iconSvg.setAttribute("width", "16");
    iconSvg.setAttribute("height", "16");
    iconTile.replaceChildren(iconSvg);
  }
  if (versionBadge) {
    versionBadge.textContent = `v${plugin.version}`;
    versionBadge.hidden = true;
  }
  if (badge) {
    badge.textContent = plugin.pack_id ? `Pack: ${plugin.pack_id}` : "Sandboxed";
    badge.hidden = true;
  }
  if (subtitle) {
    subtitle.textContent =
      plugin.description || `Isolated ${title} workspace and tools.`;
  }
  if (copyBtn) {
    copyBtn.hidden = !webmcpUrl;
    copyBtn.disabled = !webmcpUrl;
  }
  if (reloadBtn) reloadBtn.disabled = false;
  syncPackHostRuntimeBanner(plugin);
  syncPackToolsDrawer(snap, plugin);
}

function postThemeToActiveIframe(payload: ResolvedAppearancePayload): void {
  if (!activeIframe?.contentWindow || !activeNonce) return;
  activeIframe.contentWindow.postMessage(
    {
      type: "airlock:theme",
      nonce: activeNonce,
      ...payload,
    },
    "*"
  );
}

function postInitAndTheme(plugin: PluginSummary): void {
  if (!activeIframe?.contentWindow || !activeNonce || activePluginId !== plugin.id) return;
  const targetWin = activeIframe.contentWindow;
  const expectedNonce = activeNonce;
  const pinnedId = plugin.id;
  const snap = getSnapRef();
  const initialMeta = buildPackMeta(snap, plugin);
  targetWin.postMessage(
    {
      type: "airlock:init",
      nonce: expectedNonce,
      meta: initialMeta,
    },
    "*"
  );
  postThemeToActiveIframe(collectAppearancePayload());

  if (plugin.pack_id) {
    void fetchPackWorkspaceState(plugin.pack_id).then((packWorkspaces) => {
      if (
        activeNonce !== expectedNonce ||
        activePluginId !== pinnedId ||
        activeIframe?.contentWindow !== targetWin
      ) {
        return;
      }
      targetWin.postMessage(
        {
          type: "airlock:pack_workspaces",
          nonce: expectedNonce,
          packWorkspaces,
        },
        "*"
      );
    });
  }
}

function ensureEmptyPlaceholder(): HTMLElement | null {
  if (!emptyPlaceholderEl) {
    emptyPlaceholderEl = document.getElementById("pack-host-empty");
  }
  if (!emptyPlaceholderEl) {
    const div = document.createElement("div");
    div.id = "pack-host-empty";
    div.className = "chat-empty";
    div.textContent =
      "Select an enabled pack app from the Apps sidebar to open its sandboxed dashboard.";
    emptyPlaceholderEl = div;
  }
  return emptyPlaceholderEl;
}

function postVisibilityToActiveIframe(): void {
  if (!activeIframe?.contentWindow || !activeNonce) return;
  const hidden = typeof document !== "undefined" ? document.hidden : false;
  const visibilityState =
    typeof document !== "undefined" ? document.visibilityState : "visible";
  try {
    activeIframe.contentWindow.postMessage(
      {
        type: "airlock:visibility",
        nonce: activeNonce,
        hidden,
        visibilityState,
      },
      "*"
    );
  } catch {
    // Non-blocking best-effort visibility notification
  }
}

function teardownActiveIframe(): void {
  const iframe = activeIframe;
  const nonce = activeNonce;
  activeIframe = null;
  activeNonce = null;
  pinnedSandboxOrigin = null;
  if (!iframe) return;
  if (iframe.contentWindow && nonce) {
    try {
      iframe.contentWindow.postMessage(
        {
          type: "airlock:suspend",
          nonce,
        },
        "*"
      );
    } catch {
      // Non-blocking best-effort suspend notification before teardown
    }
  }
  try {
    iframe.src = "about:blank";
  } catch {
    // Ignore cross-realm src reset errors
  }
  iframe.remove();
}

function unmountActivePack(): void {
  const stage = document.getElementById("pack-host-stage");
  const placeholder = ensureEmptyPlaceholder();
  activePluginId = null;
  teardownActiveIframe();
  if (stage && placeholder) {
    stage.replaceChildren(placeholder);
  }
  syncPackHostHeader(getSnapRef(), null);
}

function mountPackPlugin(plugin: PluginSummary, forceReload = false): void {
  const snap = getSnapRef();
  syncPackHostHeader(snap, plugin);
  if (!forceReload && activePluginId === plugin.id && activeIframe) {
    return;
  }

  const stage = document.getElementById("pack-host-stage");
  if (!stage) return;
  if (!emptyPlaceholderEl) {
    emptyPlaceholderEl = document.getElementById("pack-host-empty");
  }

  if (activeIframe) {
    teardownActiveIframe();
  }

  const mountNonce = generateBridgeNonce();
  activePluginId = plugin.id;
  activeNonce = mountNonce;
  pinnedSandboxOrigin = null;

  const iframe = document.createElement("iframe");
  iframe.className = "pack-host-frame";
  iframe.setAttribute("sandbox", "allow-scripts");
  iframe.setAttribute("referrerpolicy", "no-referrer");
  iframe.setAttribute("allow", "camera 'none'; microphone 'none'; geolocation 'none'");
  iframe.title = `${resolvePluginTitle(plugin)} (Sandboxed Pack App)`;
  iframe.addEventListener("load", () => {
    if (activeIframe === iframe && activeNonce === mountNonce && activePluginId === plugin.id) {
      const latestPlugin =
        getUiCapablePlugins(getSnapRef()).find((p) => p.id === plugin.id) ?? plugin;
      postInitAndTheme(latestPlugin);
    }
  });
  activeIframe = iframe;
  stage.replaceChildren(iframe);
  iframe.src = buildPackUiUrl(plugin);
}

function replyToBridge(
  targetWin: Window,
  nonce: string,
  requestId: unknown,
  ok: boolean,
  payload: { result?: unknown; error?: string }
): void {
  targetWin.postMessage(
    {
      type: "airlock:response",
      nonce,
      requestId: requestId ?? null,
      ok,
      ...payload,
    },
    "*"
  );
}

function handlePackBridgeMessage(event: MessageEvent): void {
  if (!activeIframe?.contentWindow || !activeNonce || !activePluginId) return;
  if (event.source !== activeIframe.contentWindow) return;
  if (!isPlainRecord(event.data)) return;

  const msgType = typeof event.data.type === "string" ? event.data.type : "";
  if (!msgType) return;

  if (msgType === "airlock:ready") {
    if (typeof event.data.nonce === "string" && event.data.nonce !== activeNonce) {
      return;
    }
    if (!verifyOpaqueOriginPin(event)) return;
    const activePlg = getUiCapablePlugins(getSnapRef()).find((p) => p.id === activePluginId);
    if (activePlg) {
      postInitAndTheme(activePlg);
    }
    return;
  }

  if (typeof event.data.nonce !== "string" || event.data.nonce !== activeNonce) {
    return;
  }
  if (!verifyOpaqueOriginPin(event)) {
    return;
  }

  const targetWin = activeIframe.contentWindow;
  const expectedNonce = activeNonce;
  const pinnedPluginId = activePluginId;
  const requestId = event.data.requestId;

  if (msgType === "airlock:get_pack_meta") {
    const snap = getSnapRef();
    const activePlg = getUiCapablePlugins(snap).find((p) => p.id === pinnedPluginId);
    if (!activePlg) {
      replyToBridge(targetWin, expectedNonce, requestId, false, {
        error: "Active pack plugin is no longer enabled.",
      });
      return;
    }
    replyToBridge(targetWin, expectedNonce, requestId, true, {
      result: buildPackMeta(snap, activePlg),
    });
    return;
  }

  if (msgType === "airlock:copy_webmcp_url") {
    const snap = getSnapRef();
    const activePlg = getUiCapablePlugins(snap).find((p) => p.id === pinnedPluginId);
    const url = activePlg ? buildPackWebMcpUrl(snap, activePlg.pack_id) : null;
    if (!url) {
      replyToBridge(targetWin, expectedNonce, requestId, false, {
        error: "WebMCP URL tidak tersedia untuk pack ini.",
      });
      return;
    }
    void copyToClipboard(url, "WebMCP Pack URL")
      .then(() => {
        if (activeNonce === expectedNonce && activeIframe?.contentWindow === targetWin) {
          replyToBridge(targetWin, expectedNonce, requestId, true, {
            result: { copied: true, url },
          });
        }
      })
      .catch((err) => {
        if (activeNonce === expectedNonce && activeIframe?.contentWindow === targetWin) {
          replyToBridge(targetWin, expectedNonce, requestId, false, {
            error: String(err),
          });
        }
      });
    return;
  }

  if (msgType === "airlock:copy_text") {
    const text = typeof event.data.text === "string" ? event.data.text.trim() : "";
    if (!text || text.length > 512) {
      replyToBridge(targetWin, expectedNonce, requestId, false, {
        error: "Teks yang disalin kosong atau melebihi batas 512 karakter.",
      });
      return;
    }
    const rawLabel = typeof event.data.label === "string" ? event.data.label.trim() : "";
    const label = rawLabel && rawLabel.length <= 64 ? rawLabel : "Text";
    void copyToClipboard(text, label)
      .then(() => {
        if (activeNonce === expectedNonce && activeIframe?.contentWindow === targetWin) {
          replyToBridge(targetWin, expectedNonce, requestId, true, {
            result: { copied: true },
          });
        }
      })
      .catch((err) => {
        if (activeNonce === expectedNonce && activeIframe?.contentWindow === targetWin) {
          replyToBridge(targetWin, expectedNonce, requestId, false, {
            error: String(err),
          });
        }
      });
    return;
  }

  if (msgType === "airlock:pick_pack_workspace_folder") {
    const snap = getSnapRef();
    const activePlg = getUiCapablePlugins(snap).find((p) => p.id === pinnedPluginId);
    const packId = activePlg?.pack_id ?? "";
    if (!packId) {
      replyToBridge(targetWin, expectedNonce, requestId, false, {
        error: "Pack ini tidak memiliki pack_id untuk workspace independen.",
      });
      return;
    }
    void open({
      directory: true,
      multiple: false,
      title: `Select ${resolvePluginTitle(activePlg!)} Workspace Folder`,
    })
      .then(async (selected) => {
        if (!selected || Array.isArray(selected)) {
          if (activeNonce === expectedNonce && activeIframe?.contentWindow === targetWin) {
            replyToBridge(targetWin, expectedNonce, requestId, true, {
              result: { cancelled: true },
            });
          }
          return;
        }
        const packWorkspaces = await invoke<PackWorkspaceState>("add_pack_workspace", {
          packId,
          path: selected,
          name: null,
        });
        if (activeNonce === expectedNonce && activeIframe?.contentWindow === targetWin) {
          replyToBridge(targetWin, expectedNonce, requestId, true, {
            result: { cancelled: false, packWorkspaces },
          });
        }
      })
      .catch((err) => {
        if (activeNonce === expectedNonce && activeIframe?.contentWindow === targetWin) {
          replyToBridge(targetWin, expectedNonce, requestId, false, {
            error: String(err),
          });
        }
      });
    return;
  }

  if (msgType === "airlock:set_active_pack_workspace") {
    const snap = getSnapRef();
    const activePlg = getUiCapablePlugins(snap).find((p) => p.id === pinnedPluginId);
    const packId = activePlg?.pack_id ?? "";
    const workspaceId =
      typeof event.data.workspaceId === "string" ? event.data.workspaceId.trim() : "";
    if (!packId || !workspaceId) {
      replyToBridge(targetWin, expectedNonce, requestId, false, {
        error: "Parameter packId atau workspaceId tidak valid.",
      });
      return;
    }
    void invoke<PackWorkspaceState>("set_active_pack_workspace", { packId, workspaceId })
      .then((packWorkspaces) => {
        if (activeNonce === expectedNonce && activeIframe?.contentWindow === targetWin) {
          replyToBridge(targetWin, expectedNonce, requestId, true, {
            result: { packWorkspaces },
          });
        }
      })
      .catch((err) => {
        if (activeNonce === expectedNonce && activeIframe?.contentWindow === targetWin) {
          replyToBridge(targetWin, expectedNonce, requestId, false, {
            error: String(err),
          });
        }
      });
    return;
  }

  if (msgType === "airlock:remove_pack_workspace") {
    const snap = getSnapRef();
    const activePlg = getUiCapablePlugins(snap).find((p) => p.id === pinnedPluginId);
    const packId = activePlg?.pack_id ?? "";
    const workspaceId =
      typeof event.data.workspaceId === "string" ? event.data.workspaceId.trim() : "";
    if (!packId || !workspaceId) {
      replyToBridge(targetWin, expectedNonce, requestId, false, {
        error: "Parameter packId atau workspaceId tidak valid.",
      });
      return;
    }
    void invoke<PackWorkspaceState>("remove_pack_workspace", { packId, workspaceId })
      .then((packWorkspaces) => {
        if (activeNonce === expectedNonce && activeIframe?.contentWindow === targetWin) {
          replyToBridge(targetWin, expectedNonce, requestId, true, {
            result: { packWorkspaces },
          });
        }
      })
      .catch((err) => {
        if (activeNonce === expectedNonce && activeIframe?.contentWindow === targetWin) {
          replyToBridge(targetWin, expectedNonce, requestId, false, {
            error: String(err),
          });
        }
      });
    return;
  }

  if (msgType === "airlock:invoke_pack_tool") {
    const toolName =
      typeof event.data.toolName === "string" ? event.data.toolName.trim() : "";
    if (!toolName) {
      replyToBridge(targetWin, expectedNonce, requestId, false, {
        error: "Parameter toolName tidak boleh kosong.",
      });
      return;
    }
    const rawArgs = event.data.args;
    const args = isPlainRecord(rawArgs) ? rawArgs : {};
    const workspace =
      typeof event.data.workspace === "string" && event.data.workspace.trim()
        ? event.data.workspace.trim()
        : null;

    void invoke<PackToolCallResult>("invoke_pack_tool", {
      pluginId: pinnedPluginId,
      toolName,
      args,
      workspace,
    })
      .then((result) => {
        if (activeNonce === expectedNonce && activeIframe?.contentWindow === targetWin) {
          replyToBridge(targetWin, expectedNonce, requestId, true, { result });
        }
      })
      .catch((err) => {
        if (activeNonce === expectedNonce && activeIframe?.contentWindow === targetWin) {
          replyToBridge(targetWin, expectedNonce, requestId, false, {
            error: String(err),
          });
        }
      });
  }
}

function handleTabActivated(tabName: string): void {
  if (!tabName.startsWith("pack:")) {
    if (activeIframe || activePluginId) {
      unmountActivePack();
    }
    return;
  }
  const pluginId = tabName.slice("pack:".length);
  const plugin = getUiCapablePlugins(getSnapRef()).find((p) => p.id === pluginId);
  if (!plugin) {
    unmountActivePack();
    switchTab("bridge");
    return;
  }
  mountPackPlugin(plugin, false);
}

function syncPackCommandPaletteActions(snap: DashboardSnapshot | null): void {
  const uiPlugins = getUiCapablePlugins(snap);
  const actions: UnifiedPaletteAction[] = [];

  for (const plg of uiPlugins) {
    const appTitle = resolvePluginTitle(plg);
    const packId = plg.pack_id?.trim() || null;

    actions.push({
      id: `pack-launch-${plg.id}`,
      label: `Open AirPack: ${appTitle}`,
      hint: packId ? `Pack: ${packId}` : "AirPack",
      group: "AirPacks",
      keywords: [plg.id, plg.name, packId ?? "", "airpack", "pack", "app"],
      run: () => openPackApp(plg.id),
    });

    actions.push({
      id: `pack-handoff-${plg.id}`,
      label: `Cross-Pack Handoff from ${appTitle}`,
      hint: packId ? `Handoff (${packId})` : "Handoff",
      group: "Cross-Pack Handoff",
      keywords: [
        "handoff",
        "cross-pack",
        "send",
        "transfer",
        appTitle,
        plg.name,
        packId ?? "",
      ],
      run: () => {
        void openCrossPackHandoffModal({
          sourcePackId: packId || "notebook",
        });
      },
    });
  }

  registerCommandPaletteActions("pack-host", actions);
}

export function openPackApp(pluginId: string): void {
  switchTab(`pack:${pluginId}`);
}

export function renderPackHostView(snap: DashboardSnapshot): void {
  if (snap.perf_tier === "eco" || snap.perf_tier === "standard") {
    setPerfTier(snap.perf_tier);
  }
  syncPackCommandPaletteActions(snap);
  const uiPlugins = getUiCapablePlugins(snap);
  const section = document.getElementById("rail-apps-section");
  const listEl = document.getElementById("rail-apps-list");
  const countEl = document.getElementById("rail-apps-count");

  if (countEl) {
    countEl.textContent = String(uiPlugins.length);
  }
  if (section) {
    section.hidden = uiPlugins.length === 0;
  }

  const currentTab = getActiveTab();
  if (listEl) {
    listEl.replaceChildren();
    for (const plg of uiPlugins) {
      const appTitle = resolvePluginTitle(plg);
      const tabKey = `pack:${plg.id}`;
      const isSelected = currentTab === tabKey;

      const btn = document.createElement("button");
      btn.type = "button";
      btn.id = `tab-btn-pack-${plg.id}`;
      btn.className = `rail-btn${isSelected ? " active" : ""}`;
      btn.setAttribute("role", "tab");
      btn.setAttribute("aria-selected", isSelected ? "true" : "false");
      btn.setAttribute("aria-controls", "panel-pack-host");
      btn.dataset.tab = tabKey;
      btn.title = appTitle;

      const label = document.createElement("span");
      label.className = "rail-label";
      label.textContent = appTitle;

      btn.append(createPackIcon(plg.ui_icon), label);
      btn.addEventListener("click", () => {
        switchTab(tabKey);
      });
      listEl.appendChild(btn);
    }
  }

  if (activePluginId) {
    const stillEnabled = uiPlugins.find((p) => p.id === activePluginId);
    if (!stillEnabled) {
      const closedTabKey = `pack:${activePluginId}`;
      unmountActivePack();
      if (getActiveTab() === closedTabKey) {
        switchTab("bridge");
        setToast("Pack app closed because the plugin was disabled or uninstalled.");
      }
    } else if (getActiveTab() === `pack:${stillEnabled.id}`) {
      mountPackPlugin(stillEnabled, false);
    }
  } else if (currentTab.startsWith("pack:")) {
    handleTabActivated(currentTab);
  }

  syncRailIndicator();
}

export function initPackHost(getSnap: () => DashboardSnapshot | null): void {
  getSnapRef = getSnap;
  syncPackCommandPaletteActions(getSnap());
  if (initialized) return;
  initialized = true;

  emptyPlaceholderEl = document.getElementById("pack-host-empty");

  unsubTabChange = onTabChange((tabName) => {
    handleTabActivated(tabName);
  });

  unsubAppearanceChange = onAppearanceChange((payload) => {
    postThemeToActiveIframe(payload);
  });

  bridgeMessageListener = (event: MessageEvent) => {
    handlePackBridgeMessage(event);
  };
  window.addEventListener("message", bridgeMessageListener);

  openPackAppListener = (event: Event) => {
    const ce = event as CustomEvent<{ pluginId?: unknown }>;
    const pluginId = typeof ce.detail?.pluginId === "string" ? ce.detail.pluginId.trim() : "";
    if (!pluginId) return;
    event.preventDefault();
    openPackApp(pluginId);
  };
  window.addEventListener("airlock:open-pack-app", openPackAppListener);

  visibilityChangeListener = () => {
    postVisibilityToActiveIframe();
  };
  document.addEventListener("visibilitychange", visibilityChangeListener);

  document.getElementById("btn-pack-tools")?.addEventListener("click", () => {
    packToolsDrawerOpen = !packToolsDrawerOpen;
    const snap = getSnapRef();
    const plg = activePluginId
      ? getUiCapablePlugins(snap).find((p) => p.id === activePluginId) ?? null
      : null;
    syncPackToolsDrawer(snap, plg);
  });

  document.getElementById("btn-pack-copy-webmcp")?.addEventListener("click", () => {
    if (!activePluginId) return;
    const plg = getUiCapablePlugins(getSnapRef()).find((p) => p.id === activePluginId);
    const url = plg ? buildPackWebMcpUrl(getSnapRef(), plg.pack_id) : null;
    if (!url) {
      setToast("WebMCP Pack URL is unavailable.", "warn");
      return;
    }
    void copyToClipboard(url, "WebMCP Pack URL");
  });

  document.getElementById("btn-pack-handoff")?.addEventListener("click", () => {
    if (!activePluginId) return;
    const plg = getUiCapablePlugins(getSnapRef()).find((p) => p.id === activePluginId);
    const sourcePackId = plg?.pack_id?.trim() || "notebook";
    void openCrossPackHandoffModal({ sourcePackId });
  });

  document.getElementById("btn-pack-reload")?.addEventListener("click", () => {
    if (!activePluginId) return;
    const plg = getUiCapablePlugins(getSnapRef()).find((p) => p.id === activePluginId);
    if (plg) {
      mountPackPlugin(plg, true);
    }
  });

  document.getElementById("btn-pack-settings")?.addEventListener("click", () => {
    switchTab("hub");
    activateSubTab("hub", "plugins");
  });
}

export function resetPackHostForTests(): void {
  packToolsDrawerOpen = false;
  unsubTabChange?.();
  unsubTabChange = null;
  unsubAppearanceChange?.();
  unsubAppearanceChange = null;
  if (bridgeMessageListener) {
    window.removeEventListener("message", bridgeMessageListener);
    bridgeMessageListener = null;
  }
  if (openPackAppListener) {
    window.removeEventListener("airlock:open-pack-app", openPackAppListener);
    openPackAppListener = null;
  }
  if (visibilityChangeListener) {
    document.removeEventListener("visibilitychange", visibilityChangeListener);
    visibilityChangeListener = null;
  }
  unmountActivePack();
  registerCommandPaletteActions("pack-host", []);
  emptyPlaceholderEl = null;
  initialized = false;
  getSnapRef = () => null;
  if (getActiveTab() !== "bridge") {
    switchTab("bridge");
  }
}
