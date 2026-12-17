import { beforeEach, describe, expect, it, vi } from "vitest";
import type {
  DashboardSnapshot,
  DownstreamMcpSummary,
  PluginSummary,
  VaultCatalogEntryView,
  VaultCatalogSnapshot,
} from "../types";

const invokeMock = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(),
}));

import { renderDownstreamMcps } from "../views/bridge/downstream";
import {
  estimateSelectedExtrasMb,
  filterVaultCatalogEntries,
  formatBytesCompact,
  formatCompatibilityLabel,
  formatRuntimeStatusBadge,
  formatVaultSyncLabel,
  renderPluginsView,
  renderVaultCatalogUi,
} from "../views/plugins";

function setupPluginsDom(): void {
  document.body.innerHTML = `
    <div id="toast-region"></div>
    <div id="toast-stack"></div>
    <span id="hub-agg-count">0</span>
    <span id="hub-plugins-count">0</span>
    <span id="hub-skills-count">0</span>
    <table>
      <tbody id="mcp-hub-body"></tbody>
    </table>
    <table>
      <tbody id="plugins-body"></tbody>
    </table>
    <table>
      <tbody id="skills-body"></tbody>
    </table>
  `;
}

function makePluginSummary(overrides: Partial<PluginSummary> = {}): PluginSummary {
  return {
    id: "plg_notebook_1",
    name: "airlock-notebook",
    version: "0.2.0",
    description: "NotebookAir engine",
    source: "local:plugins/airlock-notebook",
    install_dir: "D:/data/plugins/plg_notebook_1",
    enabled: true,
    trusted: true,
    manifest_sha256: "deadbeef",
    mcp_servers_count: 1,
    skills_count: 3,
    required_secrets: [],
    missing_secrets: [],
    configured_secrets: [],
    installed_at: "2026-12-07 23:40:00",
    pack_id: "notebook",
    pack_display_name: "NotebookAir",
    runtime_kind: "uv",
    runtime_status: "ready",
    runtime_extras: [
      { id: "heavy-layout", label: "Deep PDF Layout (Docling)", est_mb: 1800 },
      { id: "zotero", label: "Zotero & BibTeX Sync", est_mb: 15 },
    ],
    enabled_extras: ["zotero"],
    runtime_bytes: 120 * 1024 * 1024,
    cache_bytes: 32 * 1024 * 1024,
    total_disk_bytes: 152 * 1024 * 1024,
    has_ui: true,
    ui_title: "NotebookAir",
    ui_icon: "book-open",
    ...overrides,
  };
}

function makeSnapshot(plugins: PluginSummary[]): DashboardSnapshot {
  return {
    plugins,
    skills: [],
    external_skill_dirs: [],
    require_workspace_skill_trust: false,
  } as unknown as DashboardSnapshot;
}

describe("Blueprint 24 Phase 2 — Isolated Runtime, Extras & True Purge UI", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    setupPluginsDom();
  });

  it("formats compact byte totals, estimates extras MB, and maps runtime badges", () => {
    expect(formatBytesCompact(0)).toBe("0 B");
    expect(formatBytesCompact(512)).toBe("512 B");
    expect(formatBytesCompact(1536)).toBe("1.5 KB");
    expect(formatBytesCompact(152 * 1024 * 1024)).toBe("152.0 MB");
    expect(formatBytesCompact(2 * 1024 * 1024 * 1024)).toBe("2.00 GB");

    const extras = makePluginSummary().runtime_extras ?? [];
    expect(estimateSelectedExtrasMb(extras, ["heavy-layout", "zotero"])).toBe(1815);
    expect(estimateSelectedExtrasMb(extras, [])).toBe(0);

    expect(formatRuntimeStatusBadge("ready")).toEqual({
      label: "Runtime Ready",
      cls: "badge badge-ok",
    });
    expect(formatRuntimeStatusBadge("syncing")).toEqual({
      label: "Syncing...",
      cls: "badge badge-info",
    });
    expect(formatRuntimeStatusBadge("error")).toEqual({
      label: "Runtime Error",
      cls: "badge badge-danger",
    });
    expect(formatRuntimeStatusBadge("not_provisioned")).toEqual({
      label: "Not Provisioned",
      cls: "badge badge-muted",
    });
  });

  it("renders runtime status, disk usage badge, Extras, Purge Runtime, Open App safely without XSS", () => {
    invokeMock.mockResolvedValue({
      runtime_bytes: 120 * 1024 * 1024,
      cache_bytes: 32 * 1024 * 1024,
      total_bytes: 152 * 1024 * 1024,
    });

    const xss = '<img src=x onerror=alert(1)><script>alert(1)</script>';
    const plg = makePluginSummary({
      name: xss,
      description: xss,
    });
    const onSnapshot = vi.fn();

    renderPluginsView(makeSnapshot([plg]), onSnapshot);

    const tbody = document.getElementById("plugins-body")!;
    expect(tbody.querySelector("script")).toBeNull();
    expect(tbody.querySelector("img")).toBeNull();
    expect(tbody.textContent).toContain("Ready");
    expect(tbody.textContent).toContain("152.0 MB");

    const buttons = Array.from(tbody.querySelectorAll("button")).map((b) =>
      b.textContent?.trim()
    );
    expect(buttons).toContain("Extras");
    expect(buttons).toContain("Purge Runtime");
    expect(buttons).toContain("Open App");
    expect(buttons).toContain("Uninstall");
  });

  it("arms and executes purge_plugin_runtime on second click", async () => {
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "get_plugin_disk_usage") {
        return { runtime_bytes: 1024, cache_bytes: 2048, total_bytes: 3072 };
      }
      if (cmd === "purge_plugin_runtime") {
        return makeSnapshot([
          makePluginSummary({
            runtime_status: "not_provisioned",
            enabled_extras: [],
            runtime_bytes: 0,
            cache_bytes: 0,
            total_disk_bytes: 0,
          }),
        ]);
      }
      return {};
    });

    const onSnapshot = vi.fn();
    renderPluginsView(
      makeSnapshot([makePluginSummary({ id: "plg_notebook_purge" })]),
      onSnapshot
    );

    const purgeBtn = Array.from(document.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Purge Runtime"
    )!;
    expect(purgeBtn).toBeDefined();

    purgeBtn.click();
    expect(purgeBtn.textContent).toBe("Confirm Purge?");
    expect(invokeMock).not.toHaveBeenCalledWith("purge_plugin_runtime", expect.anything());

    purgeBtn.click();
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(invokeMock).toHaveBeenCalledWith("purge_plugin_runtime", {
      pluginId: "plg_notebook_purge",
      includeCaches: true,
    });
    expect(onSnapshot).toHaveBeenCalledTimes(1);
  });

  it("renders 1-click Setup Runtime button for not_provisioned plugin and invokes sync_plugin_runtime", async () => {
    const syncJob = {
      job_id: "job-sync-1",
      command: "uv sync",
      label: "Sync runtime: airlock-notebook",
      status: "running",
      exit_code: null,
      started_at: "2026-12-08 13:20:00",
      elapsed_secs: 0,
      line_count: 0,
    };
    const updatedSnap = makeSnapshot([
      makePluginSummary({ id: "plg_nb_setup", runtime_status: "syncing" }),
    ]);
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "get_plugin_disk_usage") {
        return { runtime_bytes: 0, cache_bytes: 0, total_bytes: 0 };
      }
      if (cmd === "sync_plugin_runtime") {
        return {
          plugin_id: "plg_nb_setup",
          job: syncJob,
          extras: ["zotero"],
          venv_path: "D:/data/plugin-runtimes/plg_nb_setup/.venv",
          cache_dir: "D:/data/plugin-caches/plg_nb_setup",
        };
      }
      if (cmd === "get_dashboard_state") {
        return updatedSnap;
      }
      return {};
    });

    const onSnapshot = vi.fn();
    renderPluginsView(
      makeSnapshot([
        makePluginSummary({
          id: "plg_nb_setup",
          runtime_status: "not_provisioned",
          enabled_extras: ["zotero"],
        }),
      ]),
      onSnapshot
    );

    const setupBtn = Array.from(document.querySelectorAll("#plugins-body button")).find(
      (b) => b.textContent?.trim() === "Setup Runtime"
    ) as HTMLButtonElement | undefined;
    expect(setupBtn).toBeDefined();

    setupBtn!.click();
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(invokeMock).toHaveBeenCalledWith("sync_plugin_runtime", {
      pluginId: "plg_nb_setup",
      extras: ["zotero"],
    });
    expect(onSnapshot).toHaveBeenCalledWith(updatedSnap);
  });

  it("renders NEEDS RUNTIME badge, wrapped error callout, and 1-click Setup Runtime in Downstream Servers", async () => {
    const plugin = makePluginSummary({
      id: "plg_nb_downstream",
      runtime_status: "not_provisioned",
      enabled_extras: [],
    });
    const updatedSnap = makeSnapshot([plugin]);
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "sync_plugin_runtime") {
        return {
          plugin_id: "plg_nb_downstream",
          job: {
            job_id: "job-sync-2",
            command: "uv sync",
            label: "Sync runtime",
            status: "running",
            exit_code: null,
            started_at: "2026-12-08 13:20:00",
            elapsed_secs: 0,
            line_count: 0,
          },
          extras: [],
          venv_path: "D:/data/plugin-runtimes/plg_nb_downstream/.venv",
          cache_dir: "D:/data/plugin-caches/plg_nb_downstream",
        };
      }
      if (cmd === "get_dashboard_state") {
        return updatedSnap;
      }
      return {};
    });

    const server: DownstreamMcpSummary = {
      id: "plg_nb_downstream::notebook",
      name: "airlock-notebook (notebook)",
      namespace: "notebook",
      transport: "stdio",
      url: "",
      has_bearer_token: false,
      command: "uv",
      args: ["run", "--no-sync", "--project", "D:/plugins/nb", "python", "server/notebook_mcp.py"],
      enabled: true,
      status: "needs_runtime",
      tools_count: 0,
      last_error: "Python runtime belum disiapkan. Klik 'Setup Runtime' untuk memasang dependensi.",
      plugin_id: "plg_nb_downstream",
    };

    const onSnapshot = vi.fn();
    renderDownstreamMcps([server], onSnapshot, [plugin]);

    const tbody = document.getElementById("mcp-hub-body")!;
    expect(tbody.textContent).toContain("NEEDS RUNTIME");
    const errNote = tbody.querySelector(".mcp-err-note");
    expect(errNote?.textContent).toContain("Setup Runtime");

    const setupBtn = Array.from(tbody.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Setup Runtime"
    ) as HTMLButtonElement | undefined;
    expect(setupBtn).toBeDefined();

    setupBtn!.click();
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(invokeMock).toHaveBeenCalledWith("sync_plugin_runtime", {
      pluginId: "plg_nb_downstream",
      extras: [],
    });
    expect(onSnapshot).toHaveBeenCalledWith(updatedSnap);
  });
});

describe("Blueprint 22 Phase 4 — Vault Catalog UI, Policy & Dev Override Flow", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    setupPluginsDom();
    document.body.insertAdjacentHTML(
      "beforeend",
      `
        <span id="vault-sync-status"></span>
        <div id="vault-catalog-grid"></div>
      `
    );
  });

  function makeVaultSnapshot(offline = false): VaultCatalogSnapshot {
    const entries: VaultCatalogEntryView[] = [
      {
        vault_id: "airlock-official",
        entry: {
          id: "airlock-notebook",
          kind: "pack",
          maintainer_tier: "first-party",
          name: "NotebookAir",
          description: "Notebook research pack",
          tags: ["pack"],
          source: {
            type: "git",
            repo_url: "https://github.com/secondbest002/airlock-notebook",
            git_tag: "v1.3.0",
            commit_sha: "9f3c21a8e4b09f3c21a8e4b09f3c21a8e4b09f3c",
          },
          update_policy_default: "notify",
          est_disk_mb: 42,
        },
        compatibility_status: { compatible: true, reasons: [] },
        installed_plugin_id: "plg_notebook_1",
        installed_version: "1.2.0",
        installed_ref: "7f8a16a",
        update_available: true,
      },
      {
        vault_id: "airlock-official",
        entry: {
          id: "airlock-future",
          kind: "mcp-plugin",
          maintainer_tier: "curated-upstream",
          name: "Future Inspector",
          description: "Requires newer Airlock",
          tags: ["debug"],
          source: {
            type: "git",
            repo_url: "https://github.com/secondbest002/airlock-future",
            git_tag: "v2.0.0",
            commit_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
          },
          compatibility: { min_airlock_version: "2.0.0", pack_api_version: 2 },
          update_policy_default: "notify",
          est_disk_mb: 18,
        },
        compatibility_status: {
          compatible: false,
          reasons: ["Requires Airlock >= 2.0.0"],
        },
        installed_plugin_id: null,
        installed_version: null,
        installed_ref: null,
        update_available: false,
      },
    ];

    return {
      sources: [
        {
          id: "airlock-official",
          display_name: "Airlock Official Vault",
          registry_url: "https://raw.githubusercontent.com/secondbest002/airlock-vault/main/registry.json",
          enabled: true,
          last_etag: "\"abc123\"",
          last_checked_at: "2026-12-17T14:00:00Z",
        },
      ],
      entries,
      offline,
      host_version: "1.4.2",
      host_pack_api_version: 1,
    };
  }

  it("filters Vault catalog entries by kind, updates, and search query", () => {
    const snap = makeVaultSnapshot(false);
    expect(filterVaultCatalogEntries(snap.entries, "all", "").length).toBe(2);
    expect(filterVaultCatalogEntries(snap.entries, "pack", "").map((e) => e.entry.id)).toEqual([
      "airlock-notebook",
    ]);
    expect(filterVaultCatalogEntries(snap.entries, "updates", "").map((e) => e.entry.id)).toEqual([
      "airlock-notebook",
    ]);
    expect(filterVaultCatalogEntries(snap.entries, "all", "future").map((e) => e.entry.id)).toEqual([
      "airlock-future",
    ]);
    expect(formatCompatibilityLabel(snap.entries[1])).toBe("Requires Airlock >= 2.0.0");
  });

  it("renders Vault Catalog offline fallback status and disables incompatible install actions", () => {
    const offlineSnap = makeVaultSnapshot(true);
    expect(formatVaultSyncLabel(offlineSnap)).toContain("Offline Cache");

    renderVaultCatalogUi(offlineSnap);
    const statusText = document.getElementById("vault-sync-status")?.textContent ?? "";
    expect(statusText).toContain("Offline Cache");

    const grid = document.getElementById("vault-catalog-grid")!;
    const cards = grid.querySelectorAll(".vault-card");
    expect(cards.length).toBe(2);

    const incompatCard = grid.querySelector('[data-vault-entry-id="airlock-future"]')!;
    expect(incompatCard.classList.contains("is-incompatible")).toBe(true);
    expect(incompatCard.textContent).toContain("Requires Airlock >= 2.0.0");
    const incompatBtn = incompatCard.querySelector("button") as HTMLButtonElement;
    expect(incompatBtn.disabled).toBe(true);
  });

  it("locks update policy selector to Manual when dev_override_path is active and invokes set_plugin_update_policy", async () => {
    const devPlg = makePluginSummary({
      id: "plg_dev_1",
      name: "airlock-image",
      dev_override_path: "D:/Projects/airlock-image",
      update_policy: "manual",
    });
    const normalPlg = makePluginSummary({
      id: "plg_norm_1",
      name: "airlock-notebook",
      dev_override_path: null,
      update_policy: "notify",
    });

    const updatedSnap = makeSnapshot([devPlg, { ...normalPlg, update_policy: "auto" }]);
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "set_plugin_update_policy") return updatedSnap;
      return { runtime_bytes: 0, cache_bytes: 0, total_bytes: 0 };
    });

    const onSnapshot = vi.fn();
    renderPluginsView(makeSnapshot([devPlg, normalPlg]), onSnapshot);

    const selects = Array.from(
      document.querySelectorAll<HTMLSelectElement>("select.vault-policy-select")
    );
    expect(selects.length).toBe(2);
    expect(selects[0].disabled).toBe(true);
    expect(selects[0].value).toBe("manual");
    expect(document.body.textContent).toContain("Dev Override");

    expect(selects[1].disabled).toBe(false);
    selects[1].value = "auto";
    selects[1].dispatchEvent(new Event("change"));
    await new Promise((resolve) => setTimeout(resolve, 10));

    expect(invokeMock).toHaveBeenCalledWith("set_plugin_update_policy", {
      pluginId: "plg_norm_1",
      policy: "auto",
    });
    expect(onSnapshot).toHaveBeenCalledWith(updatedSnap);
  });
});
