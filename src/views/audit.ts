import { invoke } from "@tauri-apps/api/core";
import { $, setToast } from "../dom";
import type {
  AuditAddedPayload,
  AuditEntry,
  DashboardSnapshot,
  RestorePoint,
  RestorePointDiff,
} from "../types";
import { openRevertConflictModal } from "./modals";
import { mountMemoryLedgerController } from "./memory-ledger";

type DiffViewMode = "unified" | "split";

interface UnifiedRow {
  kind: "hunk" | "meta" | "ctx" | "add" | "del";
  oldLn: number | null;
  newLn: number | null;
  text: string;
}

interface SplitCell {
  kind: "ctx" | "add" | "del" | "empty";
  ln: number | null;
  text: string;
}

interface SplitRow {
  kind: "hunk" | "meta" | "pair";
  bannerText?: string;
  left?: SplitCell;
  right?: SplitCell;
}

interface ParsedDiffData {
  added: number;
  removed: number;
  unified: UnifiedRow[];
  split: SplitRow[];
}

const DIFF_MODE_KEY = "airlock_diff_mode";
const narrowDiffQuery =
  typeof window !== "undefined" && typeof window.matchMedia === "function"
    ? window.matchMedia("(max-width: 1040px)")
    : null;

const DEFAULT_AUDIT_RENDER_LIMIT = 60;
let selectedAuditId: string | null = null;
let auditSearchQuery = "";
let auditSourceFilter = "ALL";
let auditPackFilter = "ALL";
let auditRevertableOnly = false;
let auditRenderLimit = DEFAULT_AUDIT_RENDER_LIMIT;
let snapGetterRef: (() => DashboardSnapshot | null) | null = null;
let diffViewMode: DiffViewMode = (() => {
  try {
    return localStorage.getItem(DIFF_MODE_KEY) === "split" ? "split" : "unified";
  } catch {
    return "unified";
  }
})();

function parseUnifiedDiffRows(diffText: string): ParsedDiffData {
  const lines = diffText.split("\n");
  const unified: UnifiedRow[] = [];
  const split: SplitRow[] = [];
  const hunkRe = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/;

  let oldLine = 1;
  let newLine = 1;
  let hasSeenHunk = false;
  let added = 0;
  let removed = 0;
  let pendingDels: Array<{ ln: number; text: string }> = [];
  let pendingAdds: Array<{ ln: number; text: string }> = [];

  const flushPending = (): void => {
    const count = Math.max(pendingDels.length, pendingAdds.length);
    for (let i = 0; i < count; i++) {
      const delItem = pendingDels[i];
      const addItem = pendingAdds[i];
      split.push({
        kind: "pair",
        left: delItem
          ? { kind: "del", ln: delItem.ln, text: delItem.text }
          : { kind: "empty", ln: null, text: "" },
        right: addItem
          ? { kind: "add", ln: addItem.ln, text: addItem.text }
          : { kind: "empty", ln: null, text: "" },
      });
    }
    pendingDels = [];
    pendingAdds = [];
  };

  for (const rawLine of lines) {
    const line = rawLine.endsWith("\r") ? rawLine.slice(0, -1) : rawLine;
    const hunkMatch = hunkRe.exec(line);
    if (hunkMatch) {
      flushPending();
      hasSeenHunk = true;
      oldLine = Number.parseInt(hunkMatch[1], 10) || 1;
      newLine = Number.parseInt(hunkMatch[2], 10) || 1;
      unified.push({ kind: "hunk", oldLn: null, newLn: null, text: line });
      split.push({ kind: "hunk", bannerText: line });
      continue;
    }

    if (
      line.startsWith("diff --git") ||
      line.startsWith("index ") ||
      line.startsWith("--- ") ||
      line.startsWith("+++ ")
    ) {
      flushPending();
      unified.push({ kind: "meta", oldLn: null, newLn: null, text: line });
      split.push({ kind: "meta", bannerText: line });
      continue;
    }

    if (line.startsWith("+")) {
      added += 1;
      const ln = newLine++;
      unified.push({ kind: "add", oldLn: null, newLn: ln, text: line });
      pendingAdds.push({ ln, text: line });
      continue;
    }

    if (line.startsWith("-")) {
      removed += 1;
      const ln = oldLine++;
      unified.push({ kind: "del", oldLn: ln, newLn: null, text: line });
      pendingDels.push({ ln, text: line });
      continue;
    }

    flushPending();
    if (!hasSeenHunk && line === "\\ No newline at end of file") {
      unified.push({ kind: "meta", oldLn: null, newLn: null, text: line });
      split.push({ kind: "meta", bannerText: line });
      continue;
    }

    const oLn = oldLine++;
    const nLn = newLine++;
    unified.push({ kind: "ctx", oldLn: oLn, newLn: nLn, text: line });
    split.push({
      kind: "pair",
      left: { kind: "ctx", ln: oLn, text: line },
      right: { kind: "ctx", ln: nLn, text: line },
    });
  }

  flushPending();
  return { added, removed, unified, split };
}

function syncDiffModeButtons(): void {
  const uniBtn = document.getElementById("btn-diff-unified");
  const splitBtn = document.getElementById("btn-diff-split");
  const isSplit = diffViewMode === "split";
  if (uniBtn) {
    uniBtn.classList.toggle("active", !isSplit);
    uniBtn.setAttribute("aria-pressed", isSplit ? "false" : "true");
  }
  if (splitBtn) {
    splitBtn.classList.toggle("active", isSplit);
    splitBtn.setAttribute("aria-pressed", isSplit ? "true" : "false");
  }
}

function renderDiffStats(added: number, removed: number): void {
  const statsEl = document.getElementById("diff-stats");
  if (!statsEl) return;
  if (added === 0 && removed === 0) {
    statsEl.hidden = true;
    statsEl.replaceChildren();
    return;
  }

  statsEl.hidden = false;
  const addSpan = document.createElement("span");
  addSpan.className = "diffstat-add";
  addSpan.textContent = `+${added}`;

  const delSpan = document.createElement("span");
  delSpan.className = "diffstat-del";
  delSpan.textContent = `-${removed}`;

  statsEl.replaceChildren(addSpan, delSpan);
}

function formatAuditShortTime(timestamp: string): string {
  const match = timestamp.match(/(\d{2}:\d{2})(?::\d{2})?/);
  return match ? match[1] : timestamp;
}

function formatAuditPath(targetPath: string | null): string {
  if (!targetPath) return "";
  return targetPath.replace(/\\/g, "/");
}

function formatAuditShortHash(entry: AuditEntry): string {
  const hash = entry.post_edit_hash || entry.original_blob_hash;
  if (hash && hash.length >= 7) {
    return hash.slice(0, 7);
  }
  if (entry.group_id) {
    return entry.group_id.length > 10 ? entry.group_id.slice(0, 10) : entry.group_id;
  }
  return entry.id.length > 7 ? entry.id.slice(-7) : entry.id;
}

function countDiffStats(diffText: string | null): { added: number; removed: number } {
  if (!diffText) return { added: 0, removed: 0 };
  let added = 0;
  let removed = 0;
  const lines = diffText.split("\n");
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (line.startsWith("+") && !line.startsWith("+++")) {
      added++;
    } else if (line.startsWith("-") && !line.startsWith("---")) {
      removed++;
    }
  }
  return { added, removed };
}

function matchesAuditFilter(entry: AuditEntry): boolean {
  if (auditSourceFilter !== "ALL" && entry.source !== auditSourceFilter) {
    return false;
  }
  if (auditPackFilter !== "ALL") {
    if (auditPackFilter === "handoff") {
      if (entry.tool_name !== "cross_pack_handoff" && entry.pack_id !== "handoff") {
        return false;
      }
    } else {
      const effectivePack = entry.pack_id ?? "core";
      if (effectivePack !== auditPackFilter) {
        return false;
      }
    }
  }
  if (auditRevertableOnly && !(entry.can_revert && !entry.reverted)) {
    return false;
  }
  const q = auditSearchQuery.trim().toLowerCase();
  if (!q) return true;
  const hay = `${entry.tool_name} ${entry.source} ${entry.pack_id ?? ""} ${entry.workspace_alias ?? ""} ${entry.target_path ?? ""} ${entry.summary}`.toLowerCase();
  return hay.includes(q);
}

function buildAuditItem(
  entry: AuditEntry,
  getSnap: () => DashboardSnapshot | null
): HTMLButtonElement {
  const btn = document.createElement("button");
  btn.type = "button";
  btn.dataset.auditId = entry.id;
  btn.className = `audit-item ${entry.id === selectedAuditId ? "selected" : ""}`;
  btn.addEventListener("click", () => {
    selectedAuditId = entry.id;
    document.querySelectorAll<HTMLButtonElement>("#audit-list .audit-item").forEach((el) => {
      el.classList.toggle("selected", el.dataset.auditId === entry.id);
    });
    const found =
      getSnap()?.audit_logs.find((e) => e.id === entry.id) ?? entry;
    renderDiffInspector(found);
  });

  const dot = document.createElement("span");
  dot.className = `audit-timeline-dot ${
    entry.reverted ? "is-reverted" : entry.can_revert ? "is-revertable" : "is-info"
  }`;
  dot.setAttribute("aria-hidden", "true");
  btn.appendChild(dot);

  const relPath = formatAuditPath(entry.target_path);

  const top = document.createElement("div");
  top.className = "audit-item-top";

  const nameSpan = document.createElement("span");
  nameSpan.className = "audit-tool-name";
  nameSpan.textContent = relPath || entry.tool_name;
  nameSpan.title = relPath
    ? `${relPath}${entry.summary ? ` — ${entry.summary}` : ""}`
    : `${entry.tool_name} [${entry.source}]`;

  const timeSpan = document.createElement("span");
  timeSpan.className = `audit-item-time${entry.reverted ? " is-reverted" : ""}`;
  timeSpan.textContent = entry.reverted ? "REVERTED" : formatAuditShortTime(entry.timestamp);
  timeSpan.title = entry.timestamp;

  top.append(nameSpan, timeSpan);

  const mid = document.createElement("div");
  mid.className = "audit-item-mid";

  const toolPill = document.createElement("span");
  toolPill.className = "audit-tool-pill";
  toolPill.textContent = entry.tool_name;
  mid.appendChild(toolPill);

  const { added, removed } = countDiffStats(entry.diff_text);
  if (added > 0 || removed > 0) {
    const statWrap = document.createElement("span");
    statWrap.className = "audit-item-diffstat";
    if (added > 0) {
      const addEl = document.createElement("span");
      addEl.className = "diffstat-add";
      addEl.textContent = `+${added}`;
      statWrap.appendChild(addEl);
    }
    if (removed > 0) {
      const delEl = document.createElement("span");
      delEl.className = "diffstat-del";
      delEl.textContent = `-${removed}`;
      statWrap.appendChild(delEl);
    }
    mid.appendChild(statWrap);
  } else if (entry.tokens_saved > 0) {
    const tokEl = document.createElement("span");
    tokEl.className = "audit-item-diffstat is-muted";
    tokEl.textContent = `-${entry.tokens_saved.toLocaleString()} tok`;
    mid.appendChild(tokEl);
  }

  const bottom = document.createElement("div");
  bottom.className = "audit-item-bottom";

  const selectedLabel = document.createElement("span");
  selectedLabel.className = "audit-selected-label";
  selectedLabel.textContent = "SELECTED";

  const metaRow = document.createElement("span");
  metaRow.className = "audit-meta-inline";
  const shortHash = formatAuditShortHash(entry);
  const metaParts: string[] = [entry.source];
  if (shortHash) metaParts.push(shortHash);
  metaRow.textContent = metaParts.join(" · ");
  const titleParts: string[] = [entry.source];
  if (entry.workspace_alias) titleParts.push(`@${entry.workspace_alias}`);
  if (entry.group_id) titleParts.push(entry.group_id);
  if (entry.summary) titleParts.push(entry.summary);
  metaRow.title = titleParts.join(" · ");

  bottom.append(selectedLabel, metaRow);

  btn.append(top, mid, bottom);
  return btn;
}

export function buildNonDiffSummaryElement(entry: AuditEntry): HTMLElement {
  const wrap = document.createElement("div");
  wrap.className = "diff-summary-block";

  const metaRow = document.createElement("div");
  metaRow.className = "diff-summary-meta";

  const addBadge = (label: string, value: string): void => {
    const pill = document.createElement("span");
    pill.className = "badge badge-muted";
    pill.textContent = `${label}: ${value}`;
    metaRow.appendChild(pill);
  };

  addBadge("Tool", entry.tool_name);
  addBadge("Source", entry.source);
  if (entry.workspace_alias) {
    addBadge("Workspace", `@${entry.workspace_alias}`);
  }
  if (entry.tokens_saved > 0) {
    addBadge("Saved", `${entry.tokens_saved} tok`);
  }

  const pre = document.createElement("pre");
  pre.className = "diff-summary-pre";
  pre.textContent = entry.summary;

  wrap.append(metaRow, pre);
  return wrap;
}

const DIFF_RENDER_LINE_LIMIT = 1000;
let diffExpandedEntryId: string | null = null;
let auditSearchDebounceTimer: ReturnType<typeof setTimeout> | null = null;

export function renderDiffInspector(entry: AuditEntry | null): void {
  const titleEl = $("diff-title");
  const metaEl = $("diff-meta");
  const viewerEl = $("diff-viewer");
  const revertBtn = $("btn-revert-selected") as HTMLButtonElement;
  const groupBtn = $("btn-revert-group") as HTMLButtonElement;
  const vscodeBtn = $("btn-open-vscode") as HTMLButtonElement;
  const explorerBtn = $("btn-open-explorer") as HTMLButtonElement;

  viewerEl.innerHTML = "";

  if (!entry) {
    titleEl.textContent = "Visual Diff Inspector";
    metaEl.textContent =
      "Select an audit entry on the left to inspect details or perform 1-Click Revert.";
    renderDiffStats(0, 0);
    revertBtn.disabled = true;
    groupBtn.hidden = true;
    groupBtn.disabled = true;
    vscodeBtn.disabled = true;
    explorerBtn.disabled = true;
    const empty = document.createElement("div");
    empty.className = "chat-empty";
    empty.textContent = "No diff selected.";
    viewerEl.appendChild(empty);
    return;
  }

  const relPath = formatAuditPath(entry.target_path);
  titleEl.textContent = relPath || entry.tool_name;
  titleEl.title = relPath || entry.tool_name;

  metaEl.replaceChildren();
  const metaChunks: string[] = [entry.source, entry.tool_name];
  if (entry.workspace_alias) {
    metaChunks.push(`@${entry.workspace_alias}`);
  }
  const baseMeta = document.createElement("span");
  baseMeta.textContent = metaChunks.join(" · ");
  metaEl.appendChild(baseMeta);

  if (entry.reverted) {
    const sep = document.createElement("span");
    sep.className = "diff-meta-sep";
    sep.textContent = "·";
    const badge = document.createElement("span");
    badge.className = "diff-meta-status is-reverted";
    badge.textContent = "Reverted";
    metaEl.append(sep, badge);
  } else if (entry.can_revert || entry.original_blob_hash || entry.post_edit_hash) {
    const sep = document.createElement("span");
    sep.className = "diff-meta-sep";
    sep.textContent = "·";
    const verified = document.createElement("span");
    verified.className = "diff-meta-verified";
    verified.innerHTML = `<svg width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8 1.75 13 3.75v4.1c0 3.1-2.1 5.45-5 6.4-2.9-.95-5-3.3-5-6.4v-4.1l5-2Z"/><path d="m5.75 8.2 1.55 1.55 3.1-3.25"/></svg><span>SHA-256 verified</span>`;
    metaEl.append(sep, verified);
  } else if (entry.tokens_saved > 0) {
    const sep = document.createElement("span");
    sep.className = "diff-meta-sep";
    sep.textContent = "·";
    const tok = document.createElement("span");
    tok.textContent = `-${entry.tokens_saved.toLocaleString()} tok`;
    metaEl.append(sep, tok);
  }
  metaEl.title = `${entry.timestamp} · ${entry.summary}`;
  revertBtn.disabled = !(entry.can_revert && !entry.reverted);

  if (entry.group_id) {
    const logs = snapGetterRef?.()?.audit_logs ?? [];
    const revertableCount = logs.filter(
      (e) => e.group_id === entry.group_id && e.can_revert && !e.reverted
    ).length;
    groupBtn.hidden = false;
    groupBtn.disabled = revertableCount === 0;
    groupBtn.textContent =
      revertableCount > 0 ? `Revert Group (${revertableCount})` : "Group Reverted";
  } else {
    groupBtn.hidden = true;
    groupBtn.disabled = true;
  }

  const hasTargetPath = Boolean(entry.target_path);
  vscodeBtn.disabled = !hasTargetPath;
  explorerBtn.disabled = !hasTargetPath;

  if (!entry.diff_text) {
    renderDiffStats(0, 0);
    viewerEl.appendChild(buildNonDiffSummaryElement(entry));
    return;
  }

  const parsed = parseUnifiedDiffRows(entry.diff_text);
  renderDiffStats(parsed.added, parsed.removed);

  if (diffExpandedEntryId !== null && diffExpandedEntryId !== entry.id) {
    diffExpandedEntryId = null;
  }
  const isExpanded = diffExpandedEntryId === entry.id;

  const effectiveMode: DiffViewMode =
    diffViewMode === "split" && !(narrowDiffQuery?.matches ?? false) ? "split" : "unified";

  const appendTruncationBanner = (target: HTMLElement, totalRows: number): void => {
    const remaining = totalRows - DIFF_RENDER_LINE_LIMIT;
    const banner = document.createElement("div");
    banner.className = "diff-truncation-banner";
    const info = document.createElement("span");
    info.textContent = `Showing first ${DIFF_RENDER_LINE_LIMIT.toLocaleString()} of ${totalRows.toLocaleString()} lines (${remaining.toLocaleString()} hidden for responsiveness).`;
    const expandBtn = document.createElement("button");
    expandBtn.type = "button";
    expandBtn.className = "btn btn-secondary btn-xs";
    expandBtn.textContent = `Show all ${totalRows.toLocaleString()} lines`;
    expandBtn.addEventListener("click", () => {
      diffExpandedEntryId = entry.id;
      renderDiffInspector(entry);
    });
    banner.append(info, expandBtn);
    target.appendChild(banner);
  };

  if (effectiveMode === "split") {
    const grid = document.createElement("div");
    grid.className = "diff-split-grid";
    const splitRows =
      isExpanded || parsed.split.length <= DIFF_RENDER_LINE_LIMIT
        ? parsed.split
        : parsed.split.slice(0, DIFF_RENDER_LINE_LIMIT);
    for (const row of splitRows) {
      if (row.kind !== "pair") {
        const banner = document.createElement("div");
        banner.className = `diff-split-banner ${row.kind === "hunk" ? "diff-hunk" : "diff-meta-line"}`;
        banner.textContent = row.bannerText ?? "";
        grid.appendChild(banner);
        continue;
      }

      const makeCell = (cell: SplitCell | undefined, sideClass: string): HTMLDivElement => {
        const el = document.createElement("div");
        el.className = `diff-split-cell ${sideClass} ${
          cell?.kind === "add"
            ? "diff-add"
            : cell?.kind === "del"
              ? "diff-del"
              : cell?.kind === "empty"
                ? "diff-cell-empty"
                : ""
        }`.trim();
        const ln = document.createElement("span");
        ln.className = "diff-ln";
        ln.textContent = cell?.ln !== null && cell?.ln !== undefined ? String(cell.ln) : "";
        const code = document.createElement("span");
        code.className = "diff-code";
        code.textContent = cell?.text ?? "";
        el.append(ln, code);
        return el;
      };

      grid.append(makeCell(row.left, "diff-split-left"), makeCell(row.right, "diff-split-right"));
    }
    viewerEl.appendChild(grid);
    if (!isExpanded && parsed.split.length > DIFF_RENDER_LINE_LIMIT) {
      appendTruncationBanner(viewerEl, parsed.split.length);
    }
    return;
  }

  const unifiedRows =
    isExpanded || parsed.unified.length <= DIFF_RENDER_LINE_LIMIT
      ? parsed.unified
      : parsed.unified.slice(0, DIFF_RENDER_LINE_LIMIT);
  for (const row of unifiedRows) {
    const div = document.createElement("div");
    div.className = `diff-line diff-unified-row ${
      row.kind === "add"
        ? "diff-add"
        : row.kind === "del"
          ? "diff-del"
          : row.kind === "hunk"
            ? "diff-hunk"
            : row.kind === "meta"
              ? "diff-meta-line"
              : ""
    }`.trim();

    const oldLn = document.createElement("span");
    oldLn.className = "diff-ln";
    oldLn.textContent =
      row.kind === "hunk" ? "..." : row.oldLn !== null ? String(row.oldLn) : "";

    const newLn = document.createElement("span");
    newLn.className = "diff-ln";
    newLn.textContent =
      row.kind === "hunk" ? "..." : row.newLn !== null ? String(row.newLn) : "";

    const code = document.createElement("span");
    code.className = "diff-code";
    code.textContent = row.text;

    div.append(oldLn, newLn, code);
    viewerEl.appendChild(div);
  }
  if (!isExpanded && parsed.unified.length > DIFF_RENDER_LINE_LIMIT) {
    appendTruncationBanner(viewerEl, parsed.unified.length);
  }
}

export function renderAuditList(
  logs: AuditEntry[],
  getSnap: () => DashboardSnapshot | null
): void {
  snapGetterRef = getSnap;
  const container = $("audit-list");
  container.innerHTML = "";

  const filtered = [...logs].reverse().filter(matchesAuditFilter);

  if (filtered.length === 0) {
    const empty = document.createElement("div");
    empty.className = "chat-empty";
    empty.textContent =
      logs.length === 0
        ? "No tool activity recorded in this session."
        : "No audit entries match the current filter.";
    container.appendChild(empty);
    const currentSelected = logs.find((e) => e.id === selectedAuditId) ?? null;
    renderDiffInspector(currentSelected);
    return;
  }

  if (!selectedAuditId || !logs.some((e) => e.id === selectedAuditId)) {
    selectedAuditId = filtered[0].id;
  }

  const displayed =
    filtered.length > auditRenderLimit ? filtered.slice(0, auditRenderLimit) : filtered;

  for (const entry of displayed) {
    container.appendChild(buildAuditItem(entry, getSnap));
  }

  if (filtered.length > displayed.length) {
    const hiddenCount = filtered.length - displayed.length;
    const footer = document.createElement("div");
    footer.className = "list-cap-footer";
    footer.dataset.auditCapNotice = "true";

    const label = document.createElement("span");
    label.textContent = `Showing ${displayed.length} of ${filtered.length} entries`;

    const showAllBtn = document.createElement("button");
    showAllBtn.type = "button";
    showAllBtn.className = "btn btn-secondary btn-xs";
    showAllBtn.dataset.auditShowAll = "true";
    showAllBtn.textContent = `Show all (${hiddenCount} more)`;
    showAllBtn.addEventListener("click", () => {
      auditRenderLimit = Number.POSITIVE_INFINITY;
      renderAuditList(snapGetterRef?.()?.audit_logs ?? logs, getSnap);
    });

    footer.append(label, showAllBtn);
    container.appendChild(footer);
  }

  const selected = logs.find((e) => e.id === selectedAuditId) ?? null;
  renderDiffInspector(selected);
}

export function appendAuditIncremental(
  snap: DashboardSnapshot | null,
  payload: AuditAddedPayload,
  getSnap: () => DashboardSnapshot | null
): void {
  const { entry, metrics } = payload;

  $("metric-tokens-saved").textContent = metrics.tokens_saved_total.toLocaleString("en-US");
  $("metric-turns-saved").textContent = metrics.turns_saved_total.toLocaleString("en-US");

  if (snap) {
    snap.metrics = metrics;
    snap.audit_logs.push(entry);
    if (snap.audit_logs.length > 200) {
      snap.audit_logs.splice(0, snap.audit_logs.length - 200);
    }
    $("audit-count-badge").textContent = String(snap.audit_logs.length);
  }

  if (!matchesAuditFilter(entry)) {
    return;
  }

  const container = $("audit-list");
  const emptyPlaceholder = container.querySelector(".chat-empty");
  if (emptyPlaceholder) {
    emptyPlaceholder.remove();
  }

  const wasUnselected = !selectedAuditId;
  if (wasUnselected) {
    selectedAuditId = entry.id;
  }

  container.prepend(buildAuditItem(entry, getSnap));

  const items = container.querySelectorAll(".audit-item");
  const maxVisible = Number.isFinite(auditRenderLimit) ? auditRenderLimit : 200;
  for (let i = maxVisible; i < items.length; i++) {
    items[i].remove();
  }

  if (wasUnselected) {
    renderDiffInspector(entry);
  }
}

export function initAuditView(
  getSnap: () => DashboardSnapshot | null,
  onRefresh: () => Promise<void>
): void {
  snapGetterRef = getSnap;
  syncDiffModeButtons();

  const setMode = (mode: DiffViewMode): void => {
    diffViewMode = mode;
    try {
      localStorage.setItem(DIFF_MODE_KEY, mode);
    } catch {
      // ignore storage errors
    }
    syncDiffModeButtons();
    const snap = getSnap();
    const selected = snap?.audit_logs.find((e) => e.id === selectedAuditId) ?? null;
    if (selected) {
      renderDiffInspector(selected);
    }
  };

  $("btn-diff-unified").addEventListener("click", () => setMode("unified"));
  $("btn-diff-split").addEventListener("click", () => setMode("split"));
  narrowDiffQuery?.addEventListener("change", () => {
    const snap = getSnap();
    const selected = snap?.audit_logs.find((e) => e.id === selectedAuditId) ?? null;
    if (selected && diffViewMode === "split") {
      renderDiffInspector(selected);
    }
  });

  $("btn-refresh-audit").addEventListener("click", () => void onRefresh());

  $("audit-search-input").addEventListener("input", (e) => {
    auditSearchQuery = (e.target as HTMLInputElement).value;
    auditRenderLimit = DEFAULT_AUDIT_RENDER_LIMIT;
    if (auditSearchDebounceTimer !== null) {
      clearTimeout(auditSearchDebounceTimer);
    }
    auditSearchDebounceTimer = setTimeout(() => {
      auditSearchDebounceTimer = null;
      const snap = getSnap();
      if (snap) renderAuditList(snap.audit_logs, getSnap);
    }, 150);
  });

  $("audit-source-filter").addEventListener("change", (e) => {
    auditSourceFilter = (e.target as HTMLSelectElement).value;
    auditRenderLimit = DEFAULT_AUDIT_RENDER_LIMIT;
    const snap = getSnap();
    if (snap) renderAuditList(snap.audit_logs, getSnap);
  });

  $("audit-revertable-only").addEventListener("change", (e) => {
    auditRevertableOnly = (e.target as HTMLInputElement).checked;
    auditRenderLimit = DEFAULT_AUDIT_RENDER_LIMIT;
    const snap = getSnap();
    if (snap) renderAuditList(snap.audit_logs, getSnap);
  });

  const packFilterContainer = document.getElementById("audit-pack-filters");
  if (packFilterContainer) {
    const chips = packFilterContainer.querySelectorAll<HTMLButtonElement>("button[data-pack-filter]");
    chips.forEach((chip) => {
      chip.addEventListener("click", () => {
        const nextPack = chip.dataset.packFilter || "ALL";
        auditPackFilter = nextPack;
        auditRenderLimit = DEFAULT_AUDIT_RENDER_LIMIT;
        chips.forEach((btn) => {
          const isActive = (btn.dataset.packFilter || "ALL") === nextPack;
          btn.classList.toggle("active", isActive);
          btn.setAttribute("aria-pressed", isActive ? "true" : "false");
        });
        const snap = getSnap();
        if (snap) renderAuditList(snap.audit_logs, getSnap);
      });
    });
  }

  const executeForceRevert = async (targetId: string): Promise<void> => {
    try {
      const msg = await invoke<string>("revert_audit_entry", {
        auditId: targetId,
        force: true,
      });
      setToast(msg);
      await onRefresh();
    } catch (err) {
      setToast(`Force revert failed: ${String(err)}`);
    }
  };

  $("btn-revert-selected").addEventListener("click", async () => {
    if (!selectedAuditId) return;
    const targetAuditId = selectedAuditId;
    try {
      const msg = await invoke<string>("revert_audit_entry", {
        auditId: targetAuditId,
        force: false,
      });
      setToast(msg);
      await onRefresh();
    } catch (err) {
      const errStr = String(err);
      if (errStr.includes("CONFLICT:")) {
        openRevertConflictModal(targetAuditId, errStr, executeForceRevert);
      } else {
        setToast(`Revert failed: ${errStr}`);
      }
    }
  });

  const executeForceGroupRevert = async (targetGroupId: string): Promise<void> => {
    try {
      const msg = await invoke<string>("revert_audit_group", {
        groupId: targetGroupId,
        force: true,
      });
      setToast(msg);
      await onRefresh();
    } catch (err) {
      setToast(`Force group revert failed: ${String(err)}`);
    }
  };

  $("btn-revert-group").addEventListener("click", async () => {
    const snap = getSnap();
    const selected = snap?.audit_logs.find((e) => e.id === selectedAuditId) ?? null;
    const targetGroupId = selected?.group_id;
    if (!targetGroupId) return;
    try {
      const msg = await invoke<string>("revert_audit_group", {
        groupId: targetGroupId,
        force: false,
      });
      setToast(msg);
      await onRefresh();
    } catch (err) {
      const errStr = String(err);
      if (errStr.includes("CONFLICT:")) {
        openRevertConflictModal(targetGroupId, errStr, executeForceGroupRevert);
      } else {
        setToast(`Turn group revert failed: ${errStr}`);
      }
    }
  });

  const openSelectedIn = async (mode: "vscode" | "explorer"): Promise<void> => {
    const snap = getSnap();
    const selected = snap?.audit_logs.find((e) => e.id === selectedAuditId) ?? null;
    const relPath = selected?.target_path ?? null;
    const workspaceAlias = selected?.workspace_alias ?? null;
    const workspaceRoot = selected?.workspace_root ?? null;
    try {
      const msg = await invoke<string>("open_in_editor", {
        relPath,
        mode,
        workspaceAlias,
        workspaceRoot,
      });
      setToast(msg);
    } catch (err) {
      setToast(String(err));
    }
  };

  $("btn-open-vscode").addEventListener("click", () => void openSelectedIn("vscode"));
  $("btn-open-explorer").addEventListener("click", () => void openSelectedIn("explorer"));

  const renderRestorePointsList = async (): Promise<void> => {
    const rpList = document.getElementById("rp-list");
    if (!rpList) return;
    try {
      const points = await invoke<RestorePoint[]>("list_restore_points", { workspace: null });
      rpList.replaceChildren();
      for (const pt of points.slice(0, 6)) {
        const row = document.createElement("div");
        row.style.display = "flex";
        row.style.alignItems = "center";
        row.style.justifyContent = "space-between";
        row.style.gap = "6px";
        row.style.fontSize = "12px";

        const label = document.createElement("span");
        label.className = "mono-inline";
        label.textContent = `${pt.name} (@${pt.workspace_alias} · ${pt.created_at})`;
        label.style.overflow = "hidden";
        label.style.textOverflow = "ellipsis";
        label.style.whiteSpace = "nowrap";
        row.appendChild(label);

        const actions = document.createElement("div");
        actions.style.display = "flex";
        actions.style.gap = "4px";
        actions.style.flexShrink = "0";

        const diffBtn = document.createElement("button");
        diffBtn.type = "button";
        diffBtn.className = "btn btn-secondary btn-xs";
        diffBtn.textContent = "Diff";
        diffBtn.addEventListener("click", async () => {
          try {
            const diff = await invoke<RestorePointDiff>("get_restore_point_diff", {
              pointId: pt.id,
            });
            $("diff-title").textContent = `Restore Point: ${pt.name}`;
            $("diff-meta").textContent = `@${pt.workspace_alias} · ${diff.affected_files.length} files changed since ${pt.created_at}`;
            const viewer = $("diff-viewer");
            viewer.replaceChildren();
            const pre = document.createElement("pre");
            pre.className = "mono-pre";
            pre.textContent = diff.unified_diff;
            viewer.appendChild(pre);
          } catch (err) {
            setToast(`Failed to load restore point diff: ${String(err)}`);
          }
        });
        actions.appendChild(diffBtn);

        const restoreBtn = document.createElement("button");
        restoreBtn.type = "button";
        restoreBtn.className = "btn btn-secondary btn-xs";
        restoreBtn.textContent = "Restore";
        const execForceRestore = async (targetPointId: string): Promise<void> => {
          try {
            const msg = await invoke<string>("restore_workspace_to_point", {
              pointId: targetPointId,
              force: true,
            });
            setToast(msg);
            await onRefresh();
            await renderRestorePointsList();
          } catch (err) {
            setToast(`Force restore failed: ${String(err)}`);
          }
        };
        restoreBtn.addEventListener("click", async () => {
          try {
            const msg = await invoke<string>("restore_workspace_to_point", {
              pointId: pt.id,
              force: false,
            });
            setToast(msg);
            await onRefresh();
            await renderRestorePointsList();
          } catch (err) {
            const errStr = String(err);
            if (errStr.includes("CONFLICT:")) {
              openRevertConflictModal(pt.id, errStr, execForceRestore);
            } else {
              setToast(`Restore point failed: ${errStr}`);
            }
          }
        });
        actions.appendChild(restoreBtn);

        row.appendChild(actions);
        rpList.appendChild(row);
      }
    } catch {
      // ignore initial load error in non-tauri test environments
    }
  };

  const createRpBtn = document.getElementById("btn-create-rp") as HTMLButtonElement | null;
  const rpInput = document.getElementById("rp-name-input") as HTMLInputElement | null;
  if (createRpBtn && rpInput) {
    createRpBtn.addEventListener("click", async () => {
      const name = rpInput.value.trim();
      if (!name) {
        setToast("Isi label restore point terlebih dahulu.");
        return;
      }
      createRpBtn.disabled = true;
      try {
        const pt = await invoke<RestorePoint>("create_restore_point", {
          name,
          workspace: null,
        });
        rpInput.value = "";
        setToast(`Restore point '${pt.name}' saved (@${pt.workspace_alias}).`);
        await renderRestorePointsList();
      } catch (err) {
        setToast(`Failed to save restore point: ${String(err)}`);
      } finally {
        createRpBtn.disabled = false;
      }
    });
  }

  const getWorkspaceId = (): string | null => {
    const snap = getSnap();
    return snap?.default_workspace_id || snap?.workspaces[0]?.id || null;
  };

  const memoryLedgerPanel = document.getElementById("memory-ledger-panel");
  let memoryLedgerController: ReturnType<typeof mountMemoryLedgerController> | null = null;

  if (memoryLedgerPanel) {
    let ledgerContainer = memoryLedgerPanel.querySelector<HTMLElement>("#verification-ledger-strip");
    if (!ledgerContainer) {
      ledgerContainer = document.createElement("div");
      ledgerContainer.id = "verification-ledger-strip";
      memoryLedgerPanel.appendChild(ledgerContainer);
    }

    let memoryContainer = memoryLedgerPanel.querySelector<HTMLElement>("#procedural-memory-list");
    if (!memoryContainer) {
      memoryContainer = document.createElement("div");
      memoryContainer.id = "procedural-memory-list";
      memoryLedgerPanel.appendChild(memoryContainer);
    }

    memoryLedgerController = mountMemoryLedgerController({
      ledgerContainer,
      memoryContainer,
      workspaceId: getWorkspaceId(),
      onActionResult: (action, memoryId) => {
        setToast(`Memory ${memoryId}: ${action} completed.`);
      },
      onError: (context, err) => {
        setToast(`Memory Ledger (${context}) failed: ${String(err)}`);
      },
    });
  }

  const refreshMemoryLedger = (): void => {
    if (memoryLedgerController) {
      void memoryLedgerController.refresh(getWorkspaceId());
    }
  };

  $("btn-refresh-audit").addEventListener("click", () => {
    void renderRestorePointsList();
    refreshMemoryLedger();
  });
  document.getElementById("btn-refresh-memory-ledger")?.addEventListener("click", () => {
    refreshMemoryLedger();
  });
  document
    .querySelector<HTMLButtonElement>('[data-subtab-group="hub"][data-subtab-key="memory"]')
    ?.addEventListener("click", () => {
      refreshMemoryLedger();
    });
  void renderRestorePointsList();
  refreshMemoryLedger();
}
