import { invoke } from "@tauri-apps/api/core";
import { $, formatDurationCompact, setToast } from "../../dom";
import type { DashboardSnapshot, JobSummary, LspServerSummary } from "../../types";
import { openJobLogsModal } from "../modals";

const latestJobsById = new Map<string, JobSummary>();

export function renderStatusbarJobs(jobs: JobSummary[]): void {
  const running = jobs.filter((j) => j.status === "running");
  const pill = document.getElementById("statusbar-jobs-pill");
  const pillText = document.getElementById("statusbar-jobs-text");
  if (pill && pillText) {
    pill.hidden = running.length === 0;
    if (running.length > 0) {
      const maxElapsed = Math.max(...running.map((j) => j.elapsed_secs));
      const totalLines = running.reduce((sum, j) => sum + j.line_count, 0);
      pillText.textContent =
        running.length === 1
          ? `1 job running · ${formatDurationCompact(maxElapsed)} · ${totalLines} lines`
          : `${running.length} jobs running · ${formatDurationCompact(maxElapsed)} · ${totalLines} lines`;
    }
  }

  const countBadge = document.getElementById("jobs-running-count");
  if (countBadge) {
    countBadge.textContent = `${running.length} active`;
    countBadge.className = `jobs-active-meta ${running.length > 0 ? "is-active" : ""}`.trim();
  }
}

function patchJobCard(card: HTMLElement, job: JobSummary): void {
  const idleSecs = job.idle_secs ?? 0;
  const stallHint = job.stall_hint?.trim();
  const isRunning = job.status === "running";
  const isSilent = isRunning && (idleSecs >= 15 || Boolean(stallHint));

  card.classList.toggle("is-running", isRunning);
  card.classList.toggle("is-silent", isSilent);

  const idEl = card.querySelector<HTMLElement>('[data-role="job-id"]');
  if (idEl) {
    idEl.textContent = job.job_id;
  }

  const cmdHeader = card.querySelector<HTMLElement>('[data-role="job-cmd-header"]');
  const lastLineEl = card.querySelector<HTMLElement>('[data-role="job-last-line"]');
  if (cmdHeader) {
    cmdHeader.replaceChildren();
    const cmdText = job.label ? `${job.label} (${job.command})` : job.command;
    if (job.mcp_task_id) {
      const taskBadge = document.createElement("span");
      taskBadge.className = "badge badge-info mcp-task-badge";
      taskBadge.textContent = "MCP Task";
      taskBadge.title = `MCP Task: ${job.mcp_task_id}`;
      cmdHeader.appendChild(taskBadge);
    }
    if (job.workspace_alias) {
      const wsPill = document.createElement("span");
      wsPill.className = "job-ws-pill";
      wsPill.textContent = `@${job.workspace_alias}`;
      cmdHeader.appendChild(wsPill);
    }
    if (job.label) {
      const titleSpan = document.createElement("span");
      titleSpan.className = "job-cmd-title";
      titleSpan.textContent = job.label;
      titleSpan.title = cmdText;
      const argsSpan = document.createElement("span");
      argsSpan.className = "job-cmd-args";
      argsSpan.textContent = `(${job.command})`;
      argsSpan.title = cmdText;
      cmdHeader.append(titleSpan, argsSpan);
    } else {
      const titleSpan = document.createElement("span");
      titleSpan.className = "job-cmd-title";
      titleSpan.textContent = cmdText;
      titleSpan.title = cmdText;
      cmdHeader.appendChild(titleSpan);
    }
  }
  if (lastLineEl) {
    const preview = job.last_line?.trim();
    if (preview) {
      lastLineEl.textContent = `↳ ${preview}`;
      lastLineEl.title = preview;
      lastLineEl.classList.remove("is-empty");
    } else {
      lastLineEl.textContent = isRunning ? "↳ (waiting for output...)" : "↳ (no output)";
      lastLineEl.title = "";
      lastLineEl.classList.add("is-empty");
    }
  }

  const badge = card.querySelector<HTMLElement>('[data-role="job-status-badge"]');
  const idleHint = card.querySelector<HTMLElement>('[data-role="job-idle-hint"]');
  if (badge) {
    const statusCls = isRunning
      ? "is-running"
      : job.status === "completed"
        ? "is-ok"
        : "is-err";
    const statusWord = job.status.charAt(0).toUpperCase() + job.status.slice(1);
    badge.className = `job-status-pill ${statusCls}`;
    badge.textContent = isRunning
      ? "Running"
      : job.exit_code !== null
        ? `Exit ${job.exit_code}`
        : statusWord;
  }
  if (idleHint) {
    if (isRunning) {
      idleHint.hidden = false;
      if (stallHint && idleSecs < 15) {
        idleHint.textContent = "lock/prompt!";
        idleHint.className = "job-idle-hint is-silent";
        idleHint.title = stallHint;
      } else if (idleSecs >= 15) {
        idleHint.textContent = `silent ${formatDurationCompact(idleSecs)}`;
        idleHint.className = "job-idle-hint is-silent";
        idleHint.title =
          stallHint ||
          "No new output lines yet — likely compiling or awaiting prompt.";
      } else if (job.line_count > 0) {
        idleHint.textContent = "active";
        idleHint.className = "job-idle-hint is-active";
        idleHint.title = `Last output ${idleSecs}s ago`;
      } else {
        idleHint.textContent = "starting";
        idleHint.className = "job-idle-hint";
        idleHint.title = "Process just started";
      }
    } else {
      idleHint.hidden = true;
      idleHint.textContent = "";
    }
  }

  const runtimeText = card.querySelector<HTMLElement>('[data-role="job-runtime-text"]');
  const progressTrack = card.querySelector<HTMLElement>('[data-role="job-progress-track"]');
  const progressFill = card.querySelector<HTMLElement>('[data-role="job-progress-fill"]');
  const timeoutSecs = job.timeout_secs ?? 0;
  if (runtimeText) {
    const elapsedPart =
      timeoutSecs > 0
        ? `${formatDurationCompact(job.elapsed_secs)} / ${formatDurationCompact(timeoutSecs)}`
        : formatDurationCompact(job.elapsed_secs);
    runtimeText.textContent = `${elapsedPart} · ${job.line_count} lines`;
  }
  if (progressTrack && progressFill) {
    const pct = isRunning
      ? timeoutSecs > 0
        ? Math.min(100, Math.max(2, Math.round((job.elapsed_secs / timeoutSecs) * 100)))
        : 0
      : 100;
    progressTrack.hidden = isRunning && timeoutSecs <= 0;
    progressTrack.title =
      timeoutSecs > 0
        ? `Duration: ${job.elapsed_secs}s of ${timeoutSecs}s timeout`
        : `Duration: ${job.elapsed_secs}s`;
    progressFill.style.width = `${pct}%`;
    progressFill.className = `job-progress-fill ${
      isRunning
        ? idleSecs >= 15
          ? "is-silent"
          : ""
        : job.status === "completed"
          ? "is-ok"
          : "is-err"
    }`.trim();
  }

  const logsBtn = card.querySelector<HTMLButtonElement>('[data-role="btn-job-logs"]');
  const stopBtn = card.querySelector<HTMLButtonElement>('[data-role="btn-job-stop"]');
  if (logsBtn) {
    logsBtn.textContent = isRunning ? "Live Logs" : "Logs";
  }
  if (stopBtn) {
    stopBtn.hidden = !isRunning;
  }
}

function buildJobCard(
  job: JobSummary,
  onSnapshot: (snap: DashboardSnapshot) => void
): HTMLElement {
  const card = document.createElement("article");
  card.className = "job-card";
  card.dataset.jobId = job.job_id;
  card.tabIndex = 0;
  card.setAttribute("role", "button");
  card.setAttribute("aria-label", `Open logs for ${job.job_id}`);

  const openLogs = (): void => {
    const latest = latestJobsById.get(job.job_id) ?? job;
    void openJobLogsModal(latest);
  };

  card.addEventListener("click", (e) => {
    if ((e.target as HTMLElement | null)?.closest("button")) return;
    openLogs();
  });
  card.addEventListener("keydown", (e) => {
    if (e.key === "Enter" || e.key === " ") {
      if ((e.target as HTMLElement | null)?.closest("button")) return;
      e.preventDefault();
      openLogs();
    }
  });

  // Row 1: Status + Workspace + Command Title (left) | Live Logs + Stop (right)
  const topRow = document.createElement("div");
  topRow.className = "job-card-top";

  const titleRow = document.createElement("div");
  titleRow.className = "job-card-title-row";

  const badge = document.createElement("span");
  badge.dataset.role = "job-status-badge";

  const cmdHeader = document.createElement("div");
  cmdHeader.className = "job-cmd-header";
  cmdHeader.dataset.role = "job-cmd-header";

  titleRow.append(badge, cmdHeader);

  const actWrap = document.createElement("div");
  actWrap.className = "job-card-actions";

  const logsBtn = document.createElement("button");
  logsBtn.type = "button";
  logsBtn.className = "btn btn-secondary btn-xs";
  logsBtn.dataset.role = "btn-job-logs";
  logsBtn.addEventListener("click", (e) => {
    e.stopPropagation();
    openLogs();
  });
  actWrap.appendChild(logsBtn);

  const stopBtn = document.createElement("button");
  stopBtn.type = "button";
  stopBtn.className = "btn btn-danger-subtle btn-xs";
  stopBtn.textContent = "Stop";
  stopBtn.dataset.role = "btn-job-stop";
  stopBtn.addEventListener("click", async (e) => {
    e.stopPropagation();
    try {
      await invoke("stop_background_job", { jobId: job.job_id });
      const next = await invoke<DashboardSnapshot>("get_dashboard_state");
      onSnapshot(next);
      setToast(`Job ${job.job_id} stopped.`);
    } catch (err) {
      setToast(`Failed to stop job: ${String(err)}`);
    }
  });
  actWrap.appendChild(stopBtn);

  topRow.append(titleRow, actWrap);

  // Row 2: Full-width timeout progress bar + runtime/idle telemetry
  const midRow = document.createElement("div");
  midRow.className = "job-card-mid";

  const progressTrack = document.createElement("div");
  progressTrack.className = "job-progress-track";
  progressTrack.dataset.role = "job-progress-track";
  progressTrack.setAttribute("aria-hidden", "true");
  const progressFill = document.createElement("div");
  progressFill.className = "job-progress-fill";
  progressFill.dataset.role = "job-progress-fill";
  progressTrack.appendChild(progressFill);

  const telemetryMeta = document.createElement("div");
  telemetryMeta.className = "job-telemetry-meta";
  const runtimeText = document.createElement("span");
  runtimeText.className = "job-runtime-text";
  runtimeText.dataset.role = "job-runtime-text";
  const idleHint = document.createElement("span");
  idleHint.className = "job-idle-hint";
  idleHint.dataset.role = "job-idle-hint";
  telemetryMeta.append(runtimeText, idleHint);

  midRow.append(progressTrack, telemetryMeta);

  // Row 3: Recessed last-line preview + secondary job ID
  const footRow = document.createElement("div");
  footRow.className = "job-card-foot";

  const lastLineEl = document.createElement("span");
  lastLineEl.className = "job-last-line";
  lastLineEl.dataset.role = "job-last-line";

  const idEl = document.createElement("span");
  idEl.className = "job-id-tag";
  idEl.dataset.role = "job-id";

  footRow.append(lastLineEl, idEl);

  card.append(topRow, midRow, footRow);
  patchJobCard(card, job);
  return card;
}

export function renderBackgroundJobs(
  jobs: JobSummary[],
  onSnapshot: (snap: DashboardSnapshot) => void
): void {
  latestJobsById.clear();
  for (const job of jobs) {
    latestJobsById.set(job.job_id, job);
  }
  renderStatusbarJobs(jobs);
  const monActiveJobs = document.getElementById("mon-kpi-active-jobs");
  if (monActiveJobs) {
    monActiveJobs.textContent = String(jobs.filter((j) => j.status === "running").length);
  }

  const host = $("jobs-body");
  if (jobs.length === 0) {
    const empty = document.createElement("div");
    empty.className = "traffic-empty";
    empty.textContent = "No background command jobs running yet.";
    host.replaceChildren(empty);
    return;
  }

  // Pin active/running jobs to the top while preserving relative order
  const ordered = [
    ...jobs.filter((j) => j.status === "running"),
    ...jobs.filter((j) => j.status !== "running"),
  ];

  const existingCards = Array.from(host.children).filter((el): el is HTMLElement =>
    el.classList.contains("job-card")
  );
  const sameOrder =
    existingCards.length === ordered.length &&
    existingCards.every((el, idx) => el.dataset.jobId === ordered[idx].job_id);

  if (sameOrder) {
    for (let i = 0; i < ordered.length; i++) {
      patchJobCard(existingCards[i], ordered[i]);
    }
    return;
  }

  const nextCards = ordered.map((job) => buildJobCard(job, onSnapshot));
  host.replaceChildren(...nextCards);
}

export function renderActiveLspServers(
  servers: LspServerSummary[],
  onSnapshot: (snap: DashboardSnapshot) => void
): void {
  const host = $("lsp-servers-list");
  host.replaceChildren();
  const stopAllBtn = $("btn-stop-all-lsp") as HTMLButtonElement;
  stopAllBtn.disabled = servers.length === 0;

  if (servers.length === 0) {
    const empty = document.createElement("div");
    empty.className = "traffic-empty";
    empty.textContent = "No active LSP servers (lazy spawned when lsp_* tools are called).";
    host.appendChild(empty);
    return;
  }

  for (const srv of servers) {
    const chip = document.createElement("div");
    chip.className = "lsp-chip-card";

    const main = document.createElement("div");
    main.className = "lsp-chip-main";

    const dot = document.createElement("span");
    const dotCls =
      srv.status === "indexing"
        ? "is-warn"
        : srv.status === "warm"
          ? "is-warm"
          : "is-running";
    dot.className = `lsp-status-dot ${dotCls}`;
    dot.setAttribute("aria-hidden", "true");

    const cmdEl = document.createElement("span");
    cmdEl.className = "lsp-server-cmd";
    cmdEl.textContent = srv.command;

    const statusLabel = srv.status.charAt(0).toUpperCase() + srv.status.slice(1);
    const subEl = document.createElement("span");
    subEl.className = "lsp-server-sub";
    subEl.textContent = `${srv.lang_id} · @${srv.workspace_alias} · ${statusLabel}`;

    main.append(dot, cmdEl, subEl);

    const meta = document.createElement("div");
    meta.className = "lsp-chip-meta mono-muted";
    meta.textContent = `idle ${srv.idle_secs}s · ${srv.open_docs_count} docs · ${srv.diagnostics_count} diags`;

    const stopBtn = document.createElement("button");
    stopBtn.type = "button";
    stopBtn.className = "btn btn-danger-subtle btn-xs";
    stopBtn.textContent = "Stop";
    stopBtn.addEventListener("click", async () => {
      stopBtn.disabled = true;
      try {
        const snap = await invoke<DashboardSnapshot>("stop_lsp_server", { key: srv.key });
        onSnapshot(snap);
        setToast(`LSP '${srv.lang_id}' (@${srv.workspace_alias}) stopped.`);
      } catch (err) {
        setToast(`Failed to stop LSP: ${String(err)}`);
        stopBtn.disabled = false;
      }
    });

    chip.append(main, meta, stopBtn);
    host.appendChild(chip);
  }
}

export function updateJobIncremental(
  snap: DashboardSnapshot | null,
  job: JobSummary,
  onSnapshot: (snap: DashboardSnapshot) => void
): void {
  if (!snap) return;
  const idx = snap.background_jobs.findIndex((j) => j.job_id === job.job_id);
  if (idx >= 0) {
    snap.background_jobs[idx] = job;
  } else {
    snap.background_jobs.unshift(job);
  }
  renderBackgroundJobs(snap.background_jobs, onSnapshot);
}

