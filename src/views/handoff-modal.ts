import { invoke } from "@tauri-apps/api/core";
import { setToast } from "../dom";
import type {
  CreateHandoffRequest,
  DashboardSnapshot,
  HandoffEnvelope,
  HandoffPayloadType,
  HandoffPreview,
  HandoffTargetGroup,
} from "../types";

export interface OpenHandoffModalOptions {
  sourcePackId: string;
  sourceWorkspaceId?: string;
  sourceWorkspaceAlias?: string;
  defaultTitle?: string;
}

const MAX_INTENT_CHARS = 200;

let initialized = false;
let getSnapRef: (() => DashboardSnapshot | null) | null = null;
let onRefreshRef: (() => Promise<void>) | null = null;

let activeSourcePackId = "code";
let activeSourceWorkspaceId = "";
let activeSourceWorkspaceAlias = "";
let activePayloadType: HandoffPayloadType = "benchmark_data";
let targetGroups: HandoffTargetGroup[] = [];
let lastPreviewSensitiveOk = true;

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

function packLabel(packId: string): string {
  if (packId === "code") return "CodeAir";
  if (packId === "notebook") return "NotebookAir";
  if (packId === "image") return "ImageAir";
  return packId;
}

function getDialog(): HTMLDialogElement | null {
  return document.getElementById("cross-pack-handoff-dialog") as HTMLDialogElement | null;
}

function syncSubmitState(): void {
  const submitBtn = document.getElementById("btn-handoff-submit") as HTMLButtonElement | null;
  const targetPackSel = document.getElementById("handoff-target-pack") as HTMLSelectElement | null;
  const targetWsSel = document.getElementById("handoff-target-ws") as HTMLSelectElement | null;
  const noteInput = document.getElementById("handoff-intent-note") as HTMLInputElement | null;
  const relInput = document.getElementById("handoff-source-rel-path") as HTMLInputElement | null;
  const inlineInput = document.getElementById("handoff-inline-content") as HTMLTextAreaElement | null;

  if (!submitBtn) return;

  const hasTarget = Boolean(targetPackSel?.value && targetWsSel?.value);
  const hasNote = Boolean(noteInput?.value.trim());
  const isFileMode =
    activePayloadType === "artifact_file" || activePayloadType === "benchmark_data";
  const hasPayload = isFileMode
    ? Boolean(relInput?.value.trim())
    : Boolean(inlineInput?.value.trim());

  submitBtn.disabled = !(hasTarget && hasNote && hasPayload && lastPreviewSensitiveOk);
}

function renderTargetWorkspacesForPack(packId: string): void {
  const wsSel = document.getElementById("handoff-target-ws") as HTMLSelectElement | null;
  if (!wsSel) return;
  wsSel.replaceChildren();

  const group = targetGroups.find((g) => g.pack_id === packId);
  const list = group?.workspaces ?? [];
  if (list.length === 0) {
    const opt = document.createElement("option");
    opt.value = "";
    opt.textContent = "No active workspace in target pack";
    wsSel.appendChild(opt);
    wsSel.disabled = true;
  } else {
    wsSel.disabled = false;
    for (const ws of list) {
      const opt = document.createElement("option");
      opt.value = ws.id;
      opt.textContent = `@${ws.alias} (${ws.display_name})`;
      if (ws.is_default_for_pack) opt.selected = true;
      wsSel.appendChild(opt);
    }
  }
  syncSubmitState();
}

function applyPayloadModeUI(mode: HandoffPayloadType): void {
  activePayloadType = mode;
  document
    .querySelectorAll<HTMLButtonElement>('#handoff-payload-tabs [data-payload-type]')
    .forEach((btn) => {
      const active = btn.dataset.payloadType === mode;
      btn.classList.toggle("active", active);
      btn.setAttribute("aria-selected", active ? "true" : "false");
    });

  const fileWrap = document.getElementById("handoff-file-input-wrap");
  const inlineWrap = document.getElementById("handoff-inline-input-wrap");
  const isFileMode = mode === "artifact_file" || mode === "benchmark_data";
  if (fileWrap) fileWrap.hidden = !isFileMode;
  if (inlineWrap) inlineWrap.hidden = isFileMode;

  lastPreviewSensitiveOk = true;
  const previewMeta = document.getElementById("handoff-preview-meta");
  const previewCode = document.getElementById("handoff-preview-lines");
  if (previewMeta) {
    previewMeta.textContent = isFileMode
      ? "Enter a relative path inside the source workspace to preview."
      : "Inline text payload will be sanitized before staging.";
  }
  if (previewCode) {
    previewCode.textContent = "";
    previewCode.hidden = true;
  }
  syncSubmitState();
}

async function runPayloadPreview(): Promise<void> {
  const relInput = document.getElementById("handoff-source-rel-path") as HTMLInputElement | null;
  const inlineInput = document.getElementById("handoff-inline-content") as HTMLTextAreaElement | null;
  const previewMeta = document.getElementById("handoff-preview-meta");
  const previewCode = document.getElementById("handoff-preview-lines");
  const isFileMode =
    activePayloadType === "artifact_file" || activePayloadType === "benchmark_data";

  const relPath = isFileMode ? relInput?.value.trim() || null : null;
  const inlineContent = !isFileMode ? inlineInput?.value || null : null;

  if (!relPath && !inlineContent) {
    lastPreviewSensitiveOk = true;
    if (previewMeta) previewMeta.textContent = "Waiting for payload...";
    if (previewCode) {
      previewCode.textContent = "";
      previewCode.hidden = true;
    }
    syncSubmitState();
    return;
  }

  try {
    const preview = await invoke<HandoffPreview>("preview_handoff_payload", {
      sourcePackId: activeSourcePackId,
      sourceWorkspaceId: activeSourceWorkspaceId,
      payloadType: activePayloadType,
      sourceRelPath: relPath,
      inlineContent,
    });
    lastPreviewSensitiveOk = preview.sensitive_ok;
    if (previewMeta) {
      if (!preview.sensitive_ok) {
        previewMeta.textContent = `Blocked: ${preview.sensitive_reason ?? "Sensitive file detected"}`;
      } else {
        const cleanTag = preview.sanitized_invisible_unicode ? " · Unicode sanitized" : "";
        previewMeta.textContent = `${preview.file_name} (${formatBytes(preview.size_bytes)})${cleanTag}`;
      }
    }
    if (previewCode) {
      if (preview.preview_lines.length > 0) {
        previewCode.textContent = preview.preview_lines.join("\n");
        previewCode.hidden = false;
      } else {
        previewCode.textContent = "";
        previewCode.hidden = true;
      }
    }
  } catch (err) {
    lastPreviewSensitiveOk = false;
    if (previewMeta) {
      previewMeta.textContent = `Preview error: ${String(err)}`;
    }
    if (previewCode) {
      previewCode.textContent = "";
      previewCode.hidden = true;
    }
  }
  syncSubmitState();
}

export async function openCrossPackHandoffModal(
  options: OpenHandoffModalOptions
): Promise<void> {
  const dlg = getDialog();
  if (!dlg) return;

  const snap = getSnapRef?.() ?? null;
  activeSourcePackId = options.sourcePackId || "code";

  if (options.sourceWorkspaceId && options.sourceWorkspaceAlias) {
    activeSourceWorkspaceId = options.sourceWorkspaceId;
    activeSourceWorkspaceAlias = options.sourceWorkspaceAlias;
  } else if (activeSourcePackId === "code" && snap) {
    const activeWs =
      snap.workspaces.find((w) => w.is_default) ?? snap.workspaces[0] ?? null;
    activeSourceWorkspaceId = activeWs?.id ?? "";
    activeSourceWorkspaceAlias = activeWs?.alias ?? "workspace";
  } else {
    activeSourceWorkspaceId = options.sourceWorkspaceId ?? "";
    activeSourceWorkspaceAlias = options.sourceWorkspaceAlias ?? activeSourcePackId;
  }

  const srcPackEl = document.getElementById("handoff-source-pack-name");
  const srcWsEl = document.getElementById("handoff-source-ws-alias");
  if (srcPackEl) srcPackEl.textContent = packLabel(activeSourcePackId);
  if (srcWsEl) srcWsEl.textContent = `@${activeSourceWorkspaceAlias.replace(/^@/, "")}`;

  const titleInput = document.getElementById("handoff-title-input") as HTMLInputElement | null;
  const relInput = document.getElementById("handoff-source-rel-path") as HTMLInputElement | null;
  const inlineInput = document.getElementById("handoff-inline-content") as HTMLTextAreaElement | null;
  const noteInput = document.getElementById("handoff-intent-note") as HTMLInputElement | null;
  const counterEl = document.getElementById("handoff-note-counter");

  if (titleInput) titleInput.value = options.defaultTitle ?? "";
  if (relInput) relInput.value = "";
  if (inlineInput) inlineInput.value = "";
  if (noteInput) noteInput.value = "";
  if (counterEl) counterEl.textContent = `0 / ${MAX_INTENT_CHARS}`;

  applyPayloadModeUI("benchmark_data");

  const targetPackSel = document.getElementById("handoff-target-pack") as HTMLSelectElement | null;
  if (targetPackSel) {
    targetPackSel.replaceChildren();
    const loadingOpt = document.createElement("option");
    loadingOpt.value = "";
    loadingOpt.textContent = "Loading target packs...";
    targetPackSel.appendChild(loadingOpt);
  }

  if (!dlg.open) {
    dlg.showModal();
  }

  try {
    targetGroups = await invoke<HandoffTargetGroup[]>("list_handoff_targets", {
      sourcePackId: activeSourcePackId,
    });
  } catch (err) {
    targetGroups = [];
    setToast(`Failed to load handoff targets: ${String(err)}`, "warn");
  }

  if (targetPackSel) {
    targetPackSel.replaceChildren();
    if (targetGroups.length === 0) {
      const opt = document.createElement("option");
      opt.value = "";
      opt.textContent = "No other AirPacks available";
      targetPackSel.appendChild(opt);
      targetPackSel.disabled = true;
      renderTargetWorkspacesForPack("");
    } else {
      targetPackSel.disabled = false;
      for (const grp of targetGroups) {
        const opt = document.createElement("option");
        opt.value = grp.pack_id;
        opt.textContent = grp.display_name;
        targetPackSel.appendChild(opt);
      }
      renderTargetWorkspacesForPack(targetGroups[0].pack_id);
    }
  }
  syncSubmitState();
}

export function initHandoffModal(
  getSnap: () => DashboardSnapshot | null,
  onRefresh: () => Promise<void>
): void {
  getSnapRef = getSnap;
  onRefreshRef = onRefresh;
  if (initialized) return;
  initialized = true;

  const dlg = getDialog();
  if (!dlg) return;

  const closeModal = (): void => {
    if (dlg.open) dlg.close();
  };

  document.getElementById("btn-close-handoff-modal")?.addEventListener("click", closeModal);
  document.getElementById("btn-cancel-handoff-modal")?.addEventListener("click", closeModal);

  const targetPackSel = document.getElementById("handoff-target-pack") as HTMLSelectElement | null;
  targetPackSel?.addEventListener("change", () => {
    renderTargetWorkspacesForPack(targetPackSel.value);
  });

  document.getElementById("handoff-target-ws")?.addEventListener("change", syncSubmitState);

  document
    .querySelectorAll<HTMLButtonElement>("#handoff-payload-tabs [data-payload-type]")
    .forEach((btn) => {
      btn.addEventListener("click", () => {
        const nextType = btn.dataset.payloadType as HandoffPayloadType | undefined;
        if (nextType) applyPayloadModeUI(nextType);
      });
    });

  document.getElementById("btn-handoff-preview")?.addEventListener("click", () => {
    void runPayloadPreview();
  });

  const relInput = document.getElementById("handoff-source-rel-path") as HTMLInputElement | null;
  relInput?.addEventListener("input", () => {
    lastPreviewSensitiveOk = true;
    syncSubmitState();
  });

  const inlineInput = document.getElementById("handoff-inline-content") as HTMLTextAreaElement | null;
  inlineInput?.addEventListener("input", () => {
    lastPreviewSensitiveOk = true;
    syncSubmitState();
  });

  const noteInput = document.getElementById("handoff-intent-note") as HTMLInputElement | null;
  const counterEl = document.getElementById("handoff-note-counter");
  noteInput?.addEventListener("input", () => {
    const len = noteInput.value.length;
    if (counterEl) {
      counterEl.textContent = `${len} / ${MAX_INTENT_CHARS}`;
    }
    syncSubmitState();
  });

  const form = document.getElementById("cross-pack-handoff-form") as HTMLFormElement | null;
  form?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const targetPackId = targetPackSel?.value ?? "";
    const targetWsSel = document.getElementById("handoff-target-ws") as HTMLSelectElement | null;
    const targetWorkspaceId = targetWsSel?.value ?? "";
    const titleInput = document.getElementById("handoff-title-input") as HTMLInputElement | null;
    const intentNote = noteInput?.value.trim() ?? "";
    const isFileMode =
      activePayloadType === "artifact_file" || activePayloadType === "benchmark_data";
    const sourceRelPath = isFileMode ? relInput?.value.trim() || null : null;
    const inlineContent = !isFileMode ? inlineInput?.value || null : null;
    const derivedTitle =
      titleInput?.value.trim() ||
      (sourceRelPath ? sourceRelPath.split(/[\\/]/).pop() ?? "artifact" : "handoff_note.md");

    const submitBtn = document.getElementById("btn-handoff-submit") as HTMLButtonElement | null;
    if (submitBtn) submitBtn.disabled = true;

    try {
      const request: CreateHandoffRequest = {
        source_pack_id: activeSourcePackId,
        source_workspace_id: activeSourceWorkspaceId,
        target_pack_id: targetPackId,
        target_workspace_id: targetWorkspaceId,
        payload_type: activePayloadType,
        title: derivedTitle,
        intent_note: intentNote.slice(0, MAX_INTENT_CHARS),
        source_rel_path: sourceRelPath,
        inline_content: inlineContent,
        initiated_by: "user_ui",
      };
      const env = await invoke<HandoffEnvelope>("execute_cross_pack_handoff", { request });
      setToast(
        `Handoff ${env.id} delivered to ${packLabel(env.target_pack_id)} (@${env.target_workspace_alias}).`
      );
      closeModal();
      if (onRefreshRef) await onRefreshRef();
    } catch (err) {
      setToast(`Handoff failed: ${String(err)}`, "warn");
      syncSubmitState();
    }
  });
}

export function resetHandoffModalStateForTest(): void {
  initialized = false;
  getSnapRef = null;
  onRefreshRef = null;
  targetGroups = [];
  lastPreviewSensitiveOk = true;
}
