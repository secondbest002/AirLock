import { invoke } from "@tauri-apps/api/core";
import { $, copyToClipboard, setToast } from "../../dom";
import type {
  DashboardSnapshot,
  PlaygroundRunResult,
  WebMcpBenchmarkUiResponse,
} from "../../types";

let lastBenchmarkMarkdown = "";

export function formatPlaygroundMetrics(res: PlaygroundRunResult): string {
  const status = res.is_error ? "ERROR / BLOCKED" : "OK";
  const pct =
    res.raw_bytes > 0
      ? Math.round(((res.raw_bytes - res.guarded_bytes) / res.raw_bytes) * 100)
      : 0;
  const wsPart = res.workspace ? `@${res.workspace}` : "default";
  return `${status} · ${wsPart} · ${res.schema_profile} · ${res.duration_ms}ms · ${res.raw_bytes}B → ${res.guarded_bytes}B (${pct}% saved, ~${res.tokens_saved_est} tok)`;
}

export function formatBenchmarkSummary(resp: WebMcpBenchmarkUiResponse): string {
  const r = resp.report;
  const verdict = r.total_failed === 0 && r.scenarios.length > 0 ? "PASS" : "FAIL";
  return `${verdict} · ${r.total_passed}/${r.scenarios.length} scenarios · ${r.schema_tools_count} tools (${r.schema_bytes}B) · ${r.total_round_trips} round-trips · ${r.harness_nudges_observed} nudges · ${r.elapsed_ms}ms`;
}

export function syncPlaygroundWorkspaces(snap: DashboardSnapshot): void {
  const wsSelect = document.getElementById("sim-workspace-select") as HTMLSelectElement | null;
  if (!wsSelect) return;
  if (document.activeElement === wsSelect) return;

  const prev = wsSelect.value;
  wsSelect.replaceChildren();

  const defOpt = document.createElement("option");
  defOpt.value = "";
  defOpt.textContent = "Default Workspace";
  wsSelect.appendChild(defOpt);

  for (const ws of snap.workspaces.filter((w) => w.enabled)) {
    const opt = document.createElement("option");
    opt.value = ws.alias;
    opt.textContent = `@${ws.alias} (${ws.effective_guardrail})`;
    wsSelect.appendChild(opt);
  }

  if (prev && Array.from(wsSelect.options).some((o) => o.value === prev)) {
    wsSelect.value = prev;
  }
}

function renderBenchmarkTable(resp: WebMcpBenchmarkUiResponse): void {
  const summaryEl = document.getElementById("bench-summary");
  const tbody = document.getElementById("bench-results-body");
  const copyBtn = document.getElementById("btn-copy-webmcp-bench") as HTMLButtonElement | null;

  lastBenchmarkMarkdown = resp.markdown;
  if (copyBtn) {
    copyBtn.disabled = !lastBenchmarkMarkdown;
  }
  if (summaryEl) {
    summaryEl.textContent = formatBenchmarkSummary(resp);
  }
  if (!tbody) return;

  tbody.replaceChildren();
  for (const sc of resp.report.scenarios) {
    const tr = document.createElement("tr");

    const tdName = document.createElement("td");
    tdName.textContent = sc.name || sc.id;
    tr.appendChild(tdName);

    const tdStatus = document.createElement("td");
    const badge = document.createElement("span");
    badge.className = sc.passed ? "badge badge-ok" : "badge badge-err";
    badge.textContent = sc.passed ? "PASS" : "FAIL";
    tdStatus.appendChild(badge);
    tr.appendChild(tdStatus);

    const tdRt = document.createElement("td");
    tdRt.textContent = String(sc.round_trips);
    tr.appendChild(tdRt);

    const tdMs = document.createElement("td");
    tdMs.textContent = `${sc.duration_ms}ms`;
    tr.appendChild(tdMs);

    const tdNotes = document.createElement("td");
    tdNotes.textContent = sc.notes;
    tr.appendChild(tdNotes);

    tbody.appendChild(tr);
  }
}

export function bindPlaygroundHandlers(onRefresh: () => Promise<void>): void {
  const simSelect = $("sim-tool-select") as HTMLSelectElement;
  const simArgs = $("sim-args-input") as HTMLTextAreaElement;
  const wsSelect = document.getElementById("sim-workspace-select") as HTMLSelectElement | null;
  const profileSelect = document.getElementById("sim-profile-select") as HTMLSelectElement | null;
  const metricsEl = document.getElementById("sim-metrics-bar");
  const runBtn = $("btn-run-sim") as HTMLButtonElement;

  runBtn.addEventListener("click", async () => {
    runBtn.disabled = true;
    const origLabel = runBtn.textContent;
    runBtn.textContent = "Running...";
    try {
      const parsed = JSON.parse(simArgs.value);
      const workspace = wsSelect?.value?.trim() || null;
      const schemaProfile = profileSelect?.value || "compact";
      const res = await invoke<PlaygroundRunResult>("run_webmcp_playground", {
        toolName: simSelect.value,
        args: parsed,
        workspace,
        schemaProfile,
      });
      $("sim-output").textContent = res.output;
      if (metricsEl) {
        metricsEl.textContent = formatPlaygroundMetrics(res);
      }
      await onRefresh();
      setToast(
        res.is_error
          ? `Tool ${simSelect.value} returned an error / was blocked.`
          : `Tool ${simSelect.value} finished (${res.duration_ms}ms).`
      );
    } catch (err) {
      $("sim-output").textContent = `Error: ${String(err)}`;
      if (metricsEl) {
        metricsEl.textContent = `ERROR · ${String(err)}`;
      }
    } finally {
      runBtn.disabled = false;
      runBtn.textContent = origLabel;
    }
  });

  const benchBtn = document.getElementById("btn-run-webmcp-bench") as HTMLButtonElement | null;
  if (benchBtn) {
    benchBtn.addEventListener("click", async () => {
      benchBtn.disabled = true;
      const origLabel = benchBtn.textContent;
      benchBtn.textContent = "Running Benchmark...";
      const summaryEl = document.getElementById("bench-summary");
      if (summaryEl) {
        summaryEl.textContent = "Running 4 deterministic WebMCP scenarios...";
      }
      try {
        const resp = await invoke<WebMcpBenchmarkUiResponse>("run_webmcp_benchmark_ui");
        renderBenchmarkTable(resp);
        setToast(
          resp.report.total_failed === 0
            ? `Benchmark PASS (${resp.report.total_passed}/${resp.report.scenarios.length}).`
            : `Benchmark finished with ${resp.report.total_failed} failure(s).`
        );
      } catch (err) {
        if (summaryEl) {
          summaryEl.textContent = `Benchmark failed: ${String(err)}`;
        }
        setToast(`Benchmark failed: ${String(err)}`, "warn");
      } finally {
        benchBtn.disabled = false;
        benchBtn.textContent = origLabel;
      }
    });
  }

  const copyBenchBtn = document.getElementById("btn-copy-webmcp-bench") as HTMLButtonElement | null;
  if (copyBenchBtn) {
    copyBenchBtn.addEventListener("click", async () => {
      if (!lastBenchmarkMarkdown) return;
      await copyToClipboard(lastBenchmarkMarkdown, "WebMCP Benchmark Report");
    });
  }
}
