import { invoke } from "@tauri-apps/api/core";
import { escapeHtml } from "../dom";
import type {
  MemoryProvenance,
  MemoryRecord,
  MemoryTier,
  VerificationEntry,
  VerificationStatus,
} from "../types";

export type MemoryAction = "trust" | "promote" | "deprecate" | "delete";
export type MemoryTierFilter = "all" | MemoryTier;

export interface MemoryBadge {
  label: "Verified" | "Candidate" | "Stale" | "Superseded";
  variant: "ok" | "info" | "warn" | "muted";
}

export type MemoryLedgerInvoker = (
  command: string,
  args?: Record<string, unknown>
) => Promise<unknown>;

export interface MemoryLedgerState {
  workspaceId: string | null;
  entries: VerificationEntry[];
  memories: MemoryRecord[];
  activeTier: MemoryTierFilter;
}

export interface MemoryLedgerControllerOptions {
  ledgerContainer?: HTMLElement | null;
  memoryContainer?: HTMLElement | null;
  workspaceId?: string | null;
  invoker?: MemoryLedgerInvoker;
  onActionResult?: (action: MemoryAction, memoryId: string, result: unknown) => void;
  onError?: (context: string, err: unknown) => void;
  onTrust?: (memoryId: string) => Promise<unknown>;
  onPromote?: (memoryId: string) => Promise<unknown>;
  onDeprecate?: (memoryId: string) => Promise<unknown>;
  onDelete?: (memoryId: string) => Promise<unknown>;
}

export interface MemoryLedgerController {
  refresh: (workspaceId?: string | null) => Promise<void>;
  setState: (entries: VerificationEntry[], memories: MemoryRecord[]) => void;
  setTierFilter: (tier: MemoryTierFilter) => void;
  getState: () => MemoryLedgerState;
  destroy: () => void;
}

const MAX_STRENGTH_SCALE = 5;
export const DEFAULT_MEMORY_RENDER_LIMIT = 60;

const MEMORY_TIER_FILTERS: ReadonlyArray<{ value: MemoryTierFilter; label: string }> = [
  { value: "all", label: "All" },
  { value: "recipe", label: "Recipe" },
  { value: "playbook", label: "Playbook" },
  { value: "profile", label: "Profile" },
];

function isMemoryTierFilter(value: string | null): value is MemoryTierFilter {
  return value === "all" || value === "recipe" || value === "playbook" || value === "profile";
}

function normalizeVerificationStatus(status: string): VerificationStatus {
  switch (status.toLowerCase()) {
    case "pass":
      return "Pass";
    case "fail":
      return "Fail";
    case "stale":
      return "Stale";
    case "waived":
      return "Waived";
    default:
      return "Stale";
  }
}

export function resolveMemoryBadge(memory: MemoryRecord): MemoryBadge {
  if (memory.valid_until !== null) {
    return { label: "Superseded", variant: "muted" };
  }
  if (memory.trust_level === "quarantined" || memory.strength < 0.5) {
    return { label: "Stale", variant: "warn" };
  }
  if (
    memory.trust_level === "trusted" ||
    memory.provenance === "verified_run" ||
    memory.provenance === "user_rule"
  ) {
    return { label: "Verified", variant: "ok" };
  }
  return { label: "Candidate", variant: "info" };
}

function provenanceTag(provenance: MemoryProvenance): string {
  switch (provenance) {
    case "user_rule":
      return "[USER_RULE]";
    case "verified_run":
      return "[VERIFIED_MEMORY]";
    case "agent_inferred":
    default:
      return "[CANDIDATE_MEMORY]";
  }
}

function clampStrengthPercent(strength: number): number {
  if (!Number.isFinite(strength)) return 0;
  return Math.max(0, Math.min(100, Math.round((strength / MAX_STRENGTH_SCALE) * 100)));
}

function strengthFillToken(badge: MemoryBadge): string {
  switch (badge.variant) {
    case "ok":
      return "var(--status-ok)";
    case "warn":
      return "var(--status-warn)";
    case "info":
      return "var(--status-info)";
    case "muted":
    default:
      return "var(--text-muted)";
  }
}

export function renderVerificationLedgerStrip(entries: VerificationEntry[]): string {
  const counts: Record<VerificationStatus, number> = {
    Pass: 0,
    Stale: 0,
    Fail: 0,
    Waived: 0,
  };

  for (const entry of entries) {
    const status = normalizeVerificationStatus(entry.status);
    counts[status] += 1;
  }

  const flaggedEntries = entries.filter((entry) => {
    const status = normalizeVerificationStatus(entry.status);
    return status === "Fail" || status === "Stale";
  });

  const flaggedHtml =
    flaggedEntries.length > 0
      ? `<div class="ledger-flagged-list">${flaggedEntries
          .slice(0, 4)
          .map((entry) => {
            const status = normalizeVerificationStatus(entry.status);
            const badgeClass = status === "Fail" ? "badge-danger" : "badge-warn";
            const safeClaim = escapeHtml(entry.claim);
            const safeCmd = escapeHtml(entry.command);
            const safeId = escapeHtml(entry.id);
            return `<span class="badge ${badgeClass} ledger-flag-badge" data-entry-id="${safeId}" title="${safeCmd}">${escapeHtml(status)}: ${safeClaim}</span>`;
          })
          .join("")}</div>`
      : "";

  const totalLabel =
    entries.length === 0
      ? `<span class="ledger-total">No verification checks recorded</span>`
      : `<span class="ledger-total ledger-total-mono">${entries.length} check${entries.length === 1 ? "" : "s"}</span>`;

  return [
    `<section class="verification-ledger-strip" role="region" aria-label="Verification Ledger">`,
    `<div class="ledger-head-row">`,
    `<span class="ledger-title">Verification Ledger</span>`,
    totalLabel,
    `</div>`,
    `<div class="ledger-badges ledger-metric-grid">`,
    `<span class="ledger-metric-cell badge badge-ok${counts.Pass === 0 ? " is-zero" : ""}" data-status="Pass">${counts.Pass} Pass</span>`,
    `<span class="ledger-metric-cell badge badge-warn${counts.Stale === 0 ? " is-zero" : ""}" data-status="Stale">${counts.Stale} Stale</span>`,
    `<span class="ledger-metric-cell badge badge-danger${counts.Fail === 0 ? " is-zero" : ""}" data-status="Fail">${counts.Fail} Fail</span>`,
    `<span class="ledger-metric-cell badge badge-muted${counts.Waived === 0 ? " is-zero" : ""}" data-status="Waived">${counts.Waived} Waived</span>`,
    `</div>`,
    flaggedHtml,
    `</section>`,
  ].join("");
}

export function renderMemoryPanel(
  memories: MemoryRecord[],
  activeTier: MemoryTierFilter = "all",
  searchQuery = "",
  renderLimit: number = DEFAULT_MEMORY_RENDER_LIMIT
): string {
  const counts: Record<MemoryTierFilter, number> = {
    all: memories.length,
    recipe: 0,
    playbook: 0,
    profile: 0,
  };
  for (const memory of memories) {
    if (memory.tier === "recipe" || memory.tier === "playbook" || memory.tier === "profile") {
      counts[memory.tier] += 1;
    }
  }

  const safeQueryAttr = escapeHtml(searchQuery);
  const filterBarHtml = [
    `<div class="memory-toolbar">`,
    `<div class="btn-row memory-tier-filters" role="tablist" aria-label="Memory tier filter">`,
    ...MEMORY_TIER_FILTERS.map((tab) => {
      const isSelected = activeTier === tab.value;
      const btnClass = isSelected ? "btn btn-secondary btn-xs active" : "btn btn-ghost btn-xs";
      return `<button type="button" role="tab" class="${btnClass}" aria-selected="${isSelected ? "true" : "false"}" data-memory-tier-filter="${tab.value}">${tab.label} (${counts[tab.value]})</button>`;
    }),
    `</div>`,
    `<input type="search" class="mono-input memory-search-input" data-memory-search="true" placeholder="Search memories..." value="${safeQueryAttr}" aria-label="Search procedural memories" />`,
    `</div>`,
  ].join("");

  const q = searchQuery.trim().toLowerCase();
  const tierMemories =
    activeTier === "all" ? memories : memories.filter((memory) => memory.tier === activeTier);
  const visibleMemories = q
    ? tierMemories.filter(
        (m) =>
          m.trigger_pattern.toLowerCase().includes(q) ||
          m.lesson.toLowerCase().includes(q) ||
          m.outcome.toLowerCase().includes(q)
      )
    : tierMemories;

  if (visibleMemories.length === 0) {
    const emptyMsg = q
      ? `No memories match "${escapeHtml(searchQuery.trim())}".`
      : activeTier === "all"
      ? "No procedural memories recorded for this workspace yet."
      : `No ${activeTier} memories recorded for this workspace yet.`;
    const emptySub = q
      ? "Try a different keyword or switch back to All."
      : "Verified recipes, playbooks, and workspace rules captured during agent sessions will appear here automatically.";
    return [
      `<section class="memory-ledger-panel" role="region" aria-label="Procedural Memory">`,
      filterBarHtml,
      `<div class="memory-empty memory-empty-card">`,
      `<div class="memory-empty-title">${emptyMsg}</div>`,
      `<div class="memory-empty-sub">${emptySub}</div>`,
      `</div>`,
      `</section>`,
    ].join("");
  }

  const displayedMemories =
    visibleMemories.length > renderLimit ? visibleMemories.slice(0, renderLimit) : visibleMemories;
  const hiddenCount = visibleMemories.length - displayedMemories.length;

  const cardsHtml = displayedMemories
    .map((memory) => {
      const badge = resolveMemoryBadge(memory);
      const safeId = escapeHtml(memory.id);
      const safeTrigger = escapeHtml(memory.trigger_pattern);
      const safeLesson = escapeHtml(memory.lesson);
      const safeOutcome = escapeHtml(memory.outcome);
      const safeTier = escapeHtml(memory.tier);
      const safeProvenance = escapeHtml(provenanceTag(memory.provenance));
      const safeStrengthValue = Number.isFinite(memory.strength)
        ? Number(memory.strength.toFixed(2))
        : 0;
      const strengthPct = clampStrengthPercent(memory.strength);
      const fillColor = strengthFillToken(badge);
      const safeReuseCount = Number.isFinite(memory.reuse_count) ? Math.max(0, Math.floor(memory.reuse_count)) : 0;

      const pathsHtml =
        memory.covered_paths.length > 0
          ? `<div class="memory-paths">${memory.covered_paths
              .slice(0, 4)
              .map((p) => `<span class="badge badge-muted memory-path-badge">${escapeHtml(p)}</span>`)
              .join("")}</div>`
          : "";

      const outcomeHtml =
        memory.tier !== "profile" || memory.outcome.trim().length > 0
          ? `<div class="memory-outcome">Outcome: ${safeOutcome}</div>`
          : "";

      const promoteBtnHtml =
        memory.tier !== "profile"
          ? `<button type="button" class="btn btn-secondary btn-xs" data-action="promote" data-memory-id="${safeId}">Promote to SKILL.md</button>`
          : "";

      return [
        `<article class="memory-card" data-memory-card="${safeId}" data-memory-tier="${safeTier}">`,
        `<div class="memory-card-top">`,
        `<div class="memory-card-heading">`,
        `<div class="memory-card-trigger">${safeTrigger}</div>`,
        `<div class="memory-card-meta">${safeProvenance} · ${safeTier} · reuses: ${safeReuseCount}</div>`,
        `</div>`,
        `<span class="badge badge-${badge.variant}" data-memory-badge="${escapeHtml(badge.label)}">${escapeHtml(badge.label)}</span>`,
        `</div>`,
        `<p class="memory-lesson">${safeLesson}</p>`,
        outcomeHtml,
        pathsHtml,
        `<div class="memory-meter-row">`,
        `<span class="memory-meter-label">Strength ${safeStrengthValue}</span>`,
        `<div class="memory-meter-track" role="meter" aria-label="Memory strength" aria-valuemin="0" aria-valuemax="${MAX_STRENGTH_SCALE}" aria-valuenow="${safeStrengthValue}">`,
        `<div class="memory-meter-fill" style="width:${strengthPct}%;background:${fillColor};"></div>`,
        `</div>`,
        `</div>`,
        `<div class="btn-row memory-actions">`,
        `<button type="button" class="btn btn-secondary btn-xs" data-action="trust" data-memory-id="${safeId}">Trust</button>`,
        promoteBtnHtml,
        `<button type="button" class="btn btn-ghost btn-xs" data-action="deprecate" data-memory-id="${safeId}">Deprecate</button>`,
        `<button type="button" class="btn btn-danger btn-xs" data-action="delete" data-memory-id="${safeId}">Delete</button>`,
        `</div>`,
        `</article>`,
      ].join("");
    })
    .join("");

  const capNoticeHtml =
    hiddenCount > 0
      ? `<div class="list-cap-footer" data-memory-cap-notice="true"><span>Showing ${displayedMemories.length} of ${visibleMemories.length} memories</span><button type="button" class="btn btn-secondary btn-xs" data-memory-show-all="true">Show all (${hiddenCount} more)</button></div>`
      : "";

  return [
    `<section class="memory-ledger-panel" role="region" aria-label="Procedural Memory">`,
    filterBarHtml,
    cardsHtml,
    capNoticeHtml,
    `</section>`,
  ].join("");
}

function isMemoryAction(value: string | null): value is MemoryAction {
  return value === "trust" || value === "promote" || value === "deprecate" || value === "delete";
}

export function mountMemoryLedgerController(
  options: MemoryLedgerControllerOptions
): MemoryLedgerController {
  const callInvoke: MemoryLedgerInvoker =
    options.invoker ??
    ((command: string, args?: Record<string, unknown>) => invoke(command, args));

  const state: MemoryLedgerState = {
    workspaceId: options.workspaceId ?? null,
    entries: [],
    memories: [],
    activeTier: "all",
  };

  let searchQuery = "";
  let memoryRenderLimit = DEFAULT_MEMORY_RENDER_LIMIT;

  const render = (): void => {
    if (options.ledgerContainer) {
      options.ledgerContainer.innerHTML = renderVerificationLedgerStrip(state.entries);
    }
    if (options.memoryContainer) {
      const prevInput = options.memoryContainer.querySelector<HTMLInputElement>(
        'input[data-memory-search="true"]'
      );
      const hadFocus = Boolean(prevInput && document.activeElement === prevInput);
      const selStart = prevInput?.selectionStart ?? null;
      const selEnd = prevInput?.selectionEnd ?? null;

      options.memoryContainer.innerHTML = renderMemoryPanel(
        state.memories,
        state.activeTier,
        searchQuery,
        memoryRenderLimit
      );

      if (hadFocus) {
        const nextInput = options.memoryContainer.querySelector<HTMLInputElement>(
          'input[data-memory-search="true"]'
        );
        if (nextInput) {
          nextInput.focus();
          if (selStart !== null && selEnd !== null) {
            nextInput.setSelectionRange(selStart, selEnd);
          }
        }
      }
    }
    const summaryMeta = document.getElementById("ledger-drawer-summary-meta");
    if (summaryMeta) {
      const checksLabel = `${state.entries.length} check${state.entries.length === 1 ? "" : "s"}`;
      const memLabel = `${state.memories.length} memor${state.memories.length === 1 ? "y" : "ies"}`;
      summaryMeta.textContent = `${checksLabel} · ${memLabel}`;
    }
    const hubMemBadge = document.getElementById("hub-memory-count");
    if (hubMemBadge) {
      hubMemBadge.textContent = String(state.memories.length);
    }
    const panel = document.getElementById("memory-ledger-panel");
    if (panel instanceof HTMLDetailsElement) {
      const hasFail = state.entries.some((e) => normalizeVerificationStatus(e.status) === "Fail");
      if (hasFail) {
        panel.open = true;
      }
    }
  };

  const refresh = async (nextWorkspaceId?: string | null): Promise<void> => {
    if (nextWorkspaceId !== undefined) {
      state.workspaceId = nextWorkspaceId;
    }
    try {
      const payload = { workspaceId: state.workspaceId };
      const [entries, memories] = await Promise.all([
        callInvoke("verification_ledger_list", payload),
        callInvoke("memory_list", payload),
      ]);
      state.entries = Array.isArray(entries) ? (entries as VerificationEntry[]) : [];
      state.memories = Array.isArray(memories) ? (memories as MemoryRecord[]) : [];
      render();
    } catch (err) {
      options.onError?.("refresh", err);
    }
  };

  const executeAction = async (action: MemoryAction, memoryId: string): Promise<void> => {
    try {
      let result: unknown;
      switch (action) {
        case "trust":
          result = options.onTrust
            ? await options.onTrust(memoryId)
            : await callInvoke("memory_set_trust", { id: memoryId, trustLevel: "trusted" });
          break;
        case "promote":
          result = options.onPromote
            ? await options.onPromote(memoryId)
            : await callInvoke("memory_promote_to_skill", { id: memoryId });
          break;
        case "deprecate":
          result = options.onDeprecate
            ? await options.onDeprecate(memoryId)
            : await callInvoke("memory_deprecate", { id: memoryId });
          break;
        case "delete":
          result = options.onDelete
            ? await options.onDelete(memoryId)
            : await callInvoke("memory_delete", { id: memoryId });
          break;
      }
      options.onActionResult?.(action, memoryId, result);
      await refresh();
    } catch (err) {
      options.onError?.(action, err);
    }
  };

  const handleClick = (event: Event): void => {
    const target = event.target;
    if (!(target instanceof Element)) return;
    const showAllBtn = target.closest<HTMLButtonElement>("button[data-memory-show-all]");
    if (showAllBtn) {
      memoryRenderLimit = Number.POSITIVE_INFINITY;
      render();
      return;
    }
    const filterButton = target.closest<HTMLButtonElement>("button[data-memory-tier-filter]");
    if (filterButton) {
      const nextTier = filterButton.getAttribute("data-memory-tier-filter");
      if (isMemoryTierFilter(nextTier) && nextTier !== state.activeTier) {
        state.activeTier = nextTier;
        memoryRenderLimit = DEFAULT_MEMORY_RENDER_LIMIT;
        render();
      }
      return;
    }
    const button = target.closest<HTMLButtonElement>("button[data-action][data-memory-id]");
    if (!button) return;
    const action = button.getAttribute("data-action");
    const memoryId = button.getAttribute("data-memory-id");
    if (!isMemoryAction(action) || !memoryId) return;
    void executeAction(action, memoryId);
  };

  const handleInput = (event: Event): void => {
    const target = event.target;
    if (!(target instanceof HTMLInputElement)) return;
    if (target.dataset.memorySearch !== "true") return;
    searchQuery = target.value;
    memoryRenderLimit = DEFAULT_MEMORY_RENDER_LIMIT;
    render();
  };

  options.memoryContainer?.addEventListener("click", handleClick);
  options.memoryContainer?.addEventListener("input", handleInput);

  return {
    refresh,
    setState: (entries: VerificationEntry[], memories: MemoryRecord[]) => {
      state.entries = entries;
      state.memories = memories;
      render();
    },
    setTierFilter: (tier: MemoryTierFilter) => {
      state.activeTier = tier;
      render();
    },
    getState: () => ({
      workspaceId: state.workspaceId,
      entries: [...state.entries],
      memories: [...state.memories],
      activeTier: state.activeTier,
    }),
    destroy: () => {
      options.memoryContainer?.removeEventListener("click", handleClick);
      options.memoryContainer?.removeEventListener("input", handleInput);
    },
  };
}
