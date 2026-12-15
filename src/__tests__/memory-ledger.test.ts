import { describe, expect, it, vi } from "vitest";
import type { MemoryRecord, VerificationEntry } from "../types";
import {
  DEFAULT_MEMORY_RENDER_LIMIT,
  mountMemoryLedgerController,
  renderMemoryPanel,
  renderVerificationLedgerStrip,
  resolveMemoryBadge,
} from "../views/memory-ledger";

function makeEntry(overrides: Partial<VerificationEntry> = {}): VerificationEntry {
  return {
    id: "check-1",
    workspace_id: "ws-tauri",
    claim: "Frontend typecheck passes",
    command: "npm run typecheck",
    covered_paths: ["src/types.ts"],
    covered_hashes: { "src/types.ts": "abc123" },
    last_exit_code: 0,
    last_output_excerpt: "ok",
    status: "Pass",
    waiver_reason: null,
    verified_at: "2026-12-05T10:00:00Z",
    git_head: "deadbeef",
    ...overrides,
  };
}

function makeMemory(overrides: Partial<MemoryRecord> = {}): MemoryRecord {
  return {
    id: "mem-1",
    workspace_id: "ws-tauri",
    tier: "recipe",
    trigger_pattern: "vitest jsdom missing matchMedia",
    steps: "Guard window.matchMedia in view helpers",
    outcome: "Unit tests pass cleanly",
    lesson: "Avoid top-level window.matchMedia calls in pure render helpers",
    covered_paths: ["src/views/memory-ledger.ts"],
    code_hash: "sha256-123",
    strength: 3.5,
    reuse_count: 2,
    provenance: "verified_run",
    trust_level: "trusted",
    valid_from: "2026-12-05T09:00:00Z",
    valid_until: null,
    supersedes_id: null,
    last_used_at: "2026-12-05T10:00:00Z",
    created_at: "2026-12-05T09:00:00Z",
    ...overrides,
  };
}

describe("Blueprint 18 Phase 4 — Verification Ledger Strip & Memory Management Panel", () => {
  it("renders Verification Ledger strip with accurate Pass / Stale / Fail / Waived counts and semantic badges", () => {
    const entries: VerificationEntry[] = [
      makeEntry({ id: "c1", status: "Pass" }),
      makeEntry({ id: "c2", status: "Pass" }),
      makeEntry({ id: "c3", status: "Stale", claim: "Cargo tests stale after edit" }),
      makeEntry({ id: "c4", status: "Fail", claim: "Clippy lint failed" }),
      makeEntry({ id: "c5", status: "Waived", waiver_reason: "Legacy script skipped" }),
    ];

    const html = renderVerificationLedgerStrip(entries);
    const root = document.createElement("div");
    root.innerHTML = html;

    expect(root.querySelector('[data-status="Pass"]')?.textContent).toContain("2");
    expect(root.querySelector('[data-status="Pass"]')?.classList.contains("badge-ok")).toBe(true);
    expect(root.querySelector('[data-status="Stale"]')?.textContent).toContain("1");
    expect(root.querySelector('[data-status="Stale"]')?.classList.contains("badge-warn")).toBe(true);
    expect(root.querySelector('[data-status="Fail"]')?.textContent).toContain("1");
    expect(root.querySelector('[data-status="Fail"]')?.classList.contains("badge-danger")).toBe(true);
    expect(root.querySelector('[data-status="Waived"]')?.textContent).toContain("1");
    expect(root.querySelector('[data-status="Waived"]')?.classList.contains("badge-muted")).toBe(true);
  });

  it("renders empty Verification Ledger strip cleanly when no entries exist", () => {
    const html = renderVerificationLedgerStrip([]);
    expect(html).toContain("0 Pass");
    expect(html).toContain("0 Stale");
    expect(html).toContain("0 Fail");
    expect(html).toContain("0 Waived");
  });

  it("resolves memory badges for Verified, Candidate, Stale, and Superseded states", () => {
    expect(
      resolveMemoryBadge(makeMemory({ provenance: "verified_run", trust_level: "trusted", valid_until: null }))
    ).toEqual({ label: "Verified", variant: "ok" });

    expect(
      resolveMemoryBadge(makeMemory({ provenance: "agent_inferred", trust_level: "candidate", strength: 1.5 }))
    ).toEqual({ label: "Candidate", variant: "info" });

    expect(
      resolveMemoryBadge(makeMemory({ trust_level: "quarantined", strength: 1.0 }))
    ).toEqual({ label: "Stale", variant: "warn" });

    expect(
      resolveMemoryBadge(makeMemory({ trust_level: "candidate", strength: 0.2 }))
    ).toEqual({ label: "Stale", variant: "warn" });

    expect(
      resolveMemoryBadge(makeMemory({ valid_until: "2026-12-05T11:00:00Z" }))
    ).toEqual({ label: "Superseded", variant: "muted" });
  });

  it("renders memory cards with strength meter bar and human action buttons", () => {
    const memories: MemoryRecord[] = [
      makeMemory({ id: "mem-verified", strength: 4.0, provenance: "verified_run", trust_level: "trusted" }),
      makeMemory({ id: "mem-candidate", strength: 1.5, provenance: "agent_inferred", trust_level: "candidate" }),
      makeMemory({ id: "mem-superseded", valid_until: "2026-12-05T12:00:00Z" }),
    ];

    const html = renderMemoryPanel(memories);
    const root = document.createElement("div");
    root.innerHTML = html;

    const cards = root.querySelectorAll("[data-memory-card]");
    expect(cards.length).toBe(3);

    const firstMeter = cards[0].querySelector('[role="meter"]');
    expect(firstMeter).not.toBeNull();
    expect(firstMeter?.getAttribute("aria-valuenow")).toBe("4");

    const actions = Array.from(cards[0].querySelectorAll("button[data-action]")).map((btn) => ({
      action: btn.getAttribute("data-action"),
      id: btn.getAttribute("data-memory-id"),
      label: btn.textContent?.trim(),
    }));
    expect(actions).toEqual([
      { action: "trust", id: "mem-verified", label: "Trust" },
      { action: "promote", id: "mem-verified", label: "Promote to SKILL.md" },
      { action: "deprecate", id: "mem-verified", label: "Deprecate" },
      { action: "delete", id: "mem-verified", label: "Delete" },
    ]);

    expect(cards[0].textContent).toContain("Verified");
    expect(cards[1].textContent).toContain("Candidate");
    expect(cards[2].textContent).toContain("Superseded");
  });

  it("escapes XSS payloads in verification claims, memory fields, and data-memory-id attributes", () => {
    const xss = `<img src=x onerror="alert(1)"><script>evil()</script>`;
    const maliciousId = `id-" onmouseover="alert(2)`;

    const ledgerHtml = renderVerificationLedgerStrip([
      makeEntry({ id: maliciousId, status: "Fail", claim: xss, command: xss }),
    ]);
    expect(ledgerHtml).not.toContain("<script>");
    expect(ledgerHtml).not.toContain("<img ");
    expect(ledgerHtml).toContain("&lt;script&gt;evil()&lt;/script&gt;");

    const panelHtml = renderMemoryPanel([
      makeMemory({
        id: maliciousId,
        trigger_pattern: xss,
        lesson: xss,
        outcome: xss,
        covered_paths: [xss],
      }),
    ]);
    const root = document.createElement("div");
    root.innerHTML = panelHtml;

    expect(root.querySelector("script")).toBeNull();
    expect(root.querySelector("img")).toBeNull();

    const trustBtn = root.querySelector<HTMLButtonElement>('button[data-action="trust"]');
    expect(trustBtn).not.toBeNull();
    expect(trustBtn?.getAttribute("onmouseover")).toBeNull();
    expect(trustBtn?.getAttribute("data-memory-id")).toBe(maliciousId);
  });

  it("binds delegated action clicks and invokes Tauri commands via mountMemoryLedgerController", async () => {
    const ledgerContainer = document.createElement("div");
    const memoryContainer = document.createElement("div");
    document.body.append(ledgerContainer, memoryContainer);

    const sampleEntries = [makeEntry({ id: "c-pass", status: "Pass" })];
    const sampleMemories = [makeMemory({ id: "mem-42", trust_level: "candidate", provenance: "agent_inferred" })];

    const invoker = vi.fn(async (cmd: string, _args?: Record<string, unknown>) => {
      if (cmd === "verification_ledger_list") return sampleEntries;
      if (cmd === "memory_list") return sampleMemories;
      return "ok";
    });

    const controller = mountMemoryLedgerController({
      ledgerContainer,
      memoryContainer,
      workspaceId: "ws-tauri",
      invoker,
    });

    await controller.refresh();

    expect(invoker).toHaveBeenCalledWith("verification_ledger_list", { workspaceId: "ws-tauri" });
    expect(invoker).toHaveBeenCalledWith("memory_list", { workspaceId: "ws-tauri" });
    expect(ledgerContainer.textContent).toContain("1 Pass");
    expect(memoryContainer.querySelectorAll("[data-memory-card]").length).toBe(1);

    const clickAction = async (action: string) => {
      const btn = memoryContainer.querySelector<HTMLButtonElement>(
        `button[data-action="${action}"][data-memory-id="mem-42"]`
      );
      expect(btn).not.toBeNull();
      btn!.click();
      await new Promise((resolve) => setTimeout(resolve, 0));
    };

    await clickAction("trust");
    expect(invoker).toHaveBeenCalledWith("memory_set_trust", { id: "mem-42", trustLevel: "trusted" });

    await clickAction("promote");
    expect(invoker).toHaveBeenCalledWith("memory_promote_to_skill", { id: "mem-42" });

    await clickAction("deprecate");
    expect(invoker).toHaveBeenCalledWith("memory_deprecate", { id: "mem-42" });

    await clickAction("delete");
    expect(invoker).toHaveBeenCalledWith("memory_delete", { id: "mem-42" });

    controller.destroy();
    ledgerContainer.remove();
    memoryContainer.remove();
  });

  it("caps initial memory cards at DEFAULT_MEMORY_RENDER_LIMIT and expands all on Show all click", () => {
    const memoryContainer = document.createElement("div");
    document.body.appendChild(memoryContainer);

    const manyMemories = Array.from({ length: DEFAULT_MEMORY_RENDER_LIMIT + 15 }, (_, idx) =>
      makeMemory({ id: `mem-${idx + 1}`, trigger_pattern: `Pattern #${idx + 1}` })
    );

    const controller = mountMemoryLedgerController({
      memoryContainer,
      workspaceId: "ws-tauri",
      invoker: vi.fn(async () => []),
    });

    controller.setState([], manyMemories);

    expect(memoryContainer.querySelectorAll("[data-memory-card]").length).toBe(
      DEFAULT_MEMORY_RENDER_LIMIT
    );
    const notice = memoryContainer.querySelector('[data-memory-cap-notice="true"]');
    expect(notice?.textContent).toContain(
      `Showing ${DEFAULT_MEMORY_RENDER_LIMIT} of ${manyMemories.length} memories`
    );

    const showAllBtn = memoryContainer.querySelector<HTMLButtonElement>(
      'button[data-memory-show-all="true"]'
    );
    expect(showAllBtn).not.toBeNull();
    showAllBtn!.click();

    expect(memoryContainer.querySelectorAll("[data-memory-card]").length).toBe(
      manyMemories.length
    );
    expect(memoryContainer.querySelector('[data-memory-cap-notice="true"]')).toBeNull();

    controller.destroy();
    memoryContainer.remove();
  });
});
