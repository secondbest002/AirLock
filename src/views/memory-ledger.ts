import { invoke } from "@tauri-apps/api/core";
import { escapeHtml } from "../dom";
import type {
  MemoryProvenance,
  MemoryRecord,
  VerificationEntry,
  VerificationStatus,
} from "../types";

export type MemoryAction = "trust" | "promote" | "deprecate" | "delete";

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
  getState: () => MemoryLedgerState;
  destroy: () => void;
}

const MAX_STRENGTH_SCALE = 5;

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
      ? `<div class="ledger-flagged-list" style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;padding-top:8px;border-top:1px solid var(--border-subtle);">${flaggedEntries
          .slice(0, 4)
          .map((entry) => {
            const status = normalizeVerificationStatus(entry.status);
            const badgeClass = status === "Fail" ? "badge-danger" : "badge-warn";
            const safeClaim = escapeHtml(entry.claim);
            const safeCmd = escapeHtml(entry.command);
            const safeId = escapeHtml(entry.id);
            return `<span class="badge ${badgeClass}" data-entry-id="${safeId}" title="${safeCmd}" style="max-width:260px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${escapeHtml(status)}: ${safeClaim}</span>`;
          })
          .join("")}</div>`
      : "";

  const totalLabel =
    entries.length === 0
      ? `<span style="font-size:11px;color:var(--text-muted);">No verification checks recorded</span>`
      : `<span style="font-size:11px;color:var(--text-muted);font-family:var(--font-mono);">${entries.length} check${entries.length === 1 ? "" : "s"}</span>`;

  return [
    `<section class="card verification-ledger-strip" role="region" aria-label="Verification Ledger" style="padding:10px 12px;background:var(--bg-surface);border:1px solid var(--border-subtle);border-radius:var(--radius-md);">`,
    `<div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">`,
    `<div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">`,
    `<span style="font-size:11.5px;font-weight:600;color:var(--text-primary);letter-spacing:0.01em;">Verification Ledger</span>`,
    `<span class="badge badge-ok" data-status="Pass">${counts.Pass} Pass</span>`,
    `<span class="badge badge-warn" data-status="Stale">${counts.Stale} Stale</span>`,
    `<span class="badge badge-danger" data-status="Fail">${counts.Fail} Fail</span>`,
    `<span class="badge badge-muted" data-status="Waived">${counts.Waived} Waived</span>`,
    `</div>`,
    totalLabel,
    `</div>`,
    flaggedHtml,
    `</section>`,
  ].join("");
}

export function renderMemoryPanel(memories: MemoryRecord[]): string {
  if (memories.length === 0) {
    return [
      `<section class="card memory-ledger-panel" role="region" aria-label="Procedural Memory" style="background:var(--bg-surface);border:1px solid var(--border-subtle);border-radius:var(--radius-lg);padding:var(--space-4);">`,
      `<div style="font-size:12px;color:var(--text-muted);">No procedural memories recorded for this workspace yet.</div>`,
      `</section>`,
    ].join("");
  }

  const cardsHtml = memories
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
          ? `<div style="display:flex;flex-wrap:wrap;gap:4px;margin-top:6px;">${memory.covered_paths
              .slice(0, 4)
              .map(
                (p) =>
                  `<span class="badge badge-muted" style="font-family:var(--font-mono);font-size:10.5px;">${escapeHtml(p)}</span>`
              )
              .join("")}</div>`
          : "";

      return [
        `<article class="memory-card" data-memory-card="${safeId}" style="background:var(--bg-elevated);border:1px solid var(--border-default);border-radius:var(--radius-md);padding:12px;display:flex;flex-direction:column;gap:8px;">`,
        `<div style="display:flex;align-items:flex-start;justify-content:space-between;gap:8px;flex-wrap:wrap;">`,
        `<div style="min-width:0;flex:1;">`,
        `<div style="font-size:12.5px;font-weight:600;color:var(--text-primary);word-break:break-word;">${safeTrigger}</div>`,
        `<div style="font-size:11px;color:var(--text-muted);font-family:var(--font-mono);margin-top:2px;">${safeProvenance} · ${safeTier} · reuses: ${safeReuseCount}</div>`,
        `</div>`,
        `<span class="badge badge-${badge.variant}" data-memory-badge="${escapeHtml(badge.label)}">${escapeHtml(badge.label)}</span>`,
        `</div>`,
        `<p style="margin:0;font-size:12px;color:var(--text-secondary);line-height:1.45;">${safeLesson}</p>`,
        `<div style="font-size:11px;color:var(--text-muted);">Outcome: ${safeOutcome}</div>`,
        pathsHtml,
        `<div style="display:flex;align-items:center;gap:8px;">`,
        `<span style="font-size:11px;color:var(--text-muted);font-family:var(--font-mono);min-width:74px;">Strength ${safeStrengthValue}</span>`,
        `<div role="meter" aria-label="Memory strength" aria-valuemin="0" aria-valuemax="${MAX_STRENGTH_SCALE}" aria-valuenow="${safeStrengthValue}" style="flex:1;height:6px;background:var(--bg-surface);border:1px solid var(--border-subtle);border-radius:var(--radius-pill);overflow:hidden;">`,
        `<div style="width:${strengthPct}%;height:100%;background:${fillColor};border-radius:var(--radius-pill);"></div>`,
        `</div>`,
        `</div>`,
        `<div class="btn-row" style="gap:6px;flex-wrap:wrap;margin-top:2px;">`,
        `<button type="button" class="btn btn-secondary btn-xs" data-action="trust" data-memory-id="${safeId}">Trust</button>`,
        `<button type="button" class="btn btn-secondary btn-xs" data-action="promote" data-memory-id="${safeId}">Promote to SKILL.md</button>`,
        `<button type="button" class="btn btn-ghost btn-xs" data-action="deprecate" data-memory-id="${safeId}">Deprecate</button>`,
        `<button type="button" class="btn btn-danger btn-xs" data-action="delete" data-memory-id="${safeId}">Delete</button>`,
        `</div>`,
        `</article>`,
      ].join("");
    })
    .join("");

  return [
    `<section class="card memory-ledger-panel" role="region" aria-label="Procedural Memory" style="background:var(--bg-surface);border:1px solid var(--border-subtle);border-radius:var(--radius-lg);padding:var(--space-4);display:flex;flex-direction:column;gap:10px;">`,
    cardsHtml,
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
  };

  const render = (): void => {
    if (options.ledgerContainer) {
      options.ledgerContainer.innerHTML = renderVerificationLedgerStrip(state.entries);
    }
    if (options.memoryContainer) {
      options.memoryContainer.innerHTML = renderMemoryPanel(state.memories);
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
    const button = target.closest<HTMLButtonElement>("button[data-action][data-memory-id]");
    if (!button) return;
    const action = button.getAttribute("data-action");
    const memoryId = button.getAttribute("data-memory-id");
    if (!isMemoryAction(action) || !memoryId) return;
    void executeAction(action, memoryId);
  };

  options.memoryContainer?.addEventListener("click", handleClick);

  return {
    refresh,
    setState: (entries: VerificationEntry[], memories: MemoryRecord[]) => {
      state.entries = entries;
      state.memories = memories;
      render();
    },
    getState: () => ({
      workspaceId: state.workspaceId,
      entries: [...state.entries],
      memories: [...state.memories],
    }),
    destroy: () => {
      options.memoryContainer?.removeEventListener("click", handleClick);
    },
  };
}
