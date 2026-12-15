export type CommandPaletteGroup =
  | "Navigation"
  | "AirPacks"
  | "Cross-Pack Handoff"
  | "Performance"
  | (string & {});

export interface UnifiedPaletteAction {
  id: string;
  label: string;
  hint?: string;
  group?: CommandPaletteGroup;
  keywords?: string[];
  shortcut?: string;
  run: () => void | Promise<void>;
}

export type CommandPaletteActionSource =
  | UnifiedPaletteAction[]
  | (() => UnifiedPaletteAction[]);

const PREFERRED_GROUP_ORDER: readonly string[] = [
  "Navigation",
  "AirPacks",
  "Cross-Pack Handoff",
  "Performance",
];

const registeredSources = new Map<string, CommandPaletteActionSource>();

let initialized = false;
let globalKeydownListener: ((event: KeyboardEvent) => void) | null = null;
let dialogEl: HTMLDialogElement | null = null;
let inputEl: HTMLInputElement | null = null;
let listEl: HTMLDivElement | null = null;
let countEl: HTMLSpanElement | null = null;
let filteredActions: UnifiedPaletteAction[] = [];
let selectedIndex = 0;

function isDialogOpen(dialog: HTMLDialogElement | null): boolean {
  if (!dialog) return false;
  return Boolean(dialog.open || dialog.hasAttribute("open"));
}

function resolveAllActions(): UnifiedPaletteAction[] {
  const seen = new Set<string>();
  const collected: UnifiedPaletteAction[] = [];
  for (const source of registeredSources.values()) {
    const items = typeof source === "function" ? source() : source;
    for (const item of items) {
      if (!item || !item.id || seen.has(item.id)) continue;
      seen.add(item.id);
      collected.push(item);
    }
  }
  return collected;
}

function groupRank(group: string): number {
  const idx = PREFERRED_GROUP_ORDER.indexOf(group);
  return idx === -1 ? PREFERRED_GROUP_ORDER.length : idx;
}

function filterAndOrderActions(
  all: UnifiedPaletteAction[],
  rawQuery: string
): UnifiedPaletteAction[] {
  const tokens = rawQuery
    .trim()
    .toLowerCase()
    .split(/\s+/)
    .filter(Boolean);

  const matched =
    tokens.length === 0
      ? all.slice()
      : all.filter((act) => {
          const haystack = [
            act.label,
            act.hint ?? "",
            act.group ?? "Navigation",
            act.shortcut ?? "",
            act.id,
            ...(act.keywords ?? []),
          ]
            .join(" ")
            .toLowerCase();
          return tokens.every((tok) => haystack.includes(tok));
        });

  const buckets = new Map<string, UnifiedPaletteAction[]>();
  for (const act of matched) {
    const grp = act.group?.trim() || "Navigation";
    let list = buckets.get(grp);
    if (!list) {
      list = [];
      buckets.set(grp, list);
    }
    list.push(act);
  }

  const orderedGroups = Array.from(buckets.keys()).sort((a, b) => {
    const rankDiff = groupRank(a) - groupRank(b);
    return rankDiff !== 0 ? rankDiff : 0;
  });

  const ordered: UnifiedPaletteAction[] = [];
  for (const grp of orderedGroups) {
    ordered.push(...(buckets.get(grp) ?? []));
  }
  return ordered;
}

function executeAction(action: UnifiedPaletteAction): void {
  closeCommandPalette();
  void action.run();
}

function updateActiveSelection(): void {
  if (!listEl) return;
  const items = listEl.querySelectorAll<HTMLButtonElement>(".airlock-cmd-palette-item");
  let activeId = "";
  items.forEach((btn, idx) => {
    const isActive = idx === selectedIndex;
    btn.classList.toggle("active", isActive);
    btn.setAttribute("aria-selected", isActive ? "true" : "false");
    if (isActive) {
      activeId = btn.id;
      if (typeof btn.scrollIntoView === "function") {
        btn.scrollIntoView({ block: "nearest" });
      }
    }
  });
  if (inputEl) {
    if (activeId) {
      inputEl.setAttribute("aria-activedescendant", activeId);
    } else {
      inputEl.removeAttribute("aria-activedescendant");
    }
  }
}

function renderResults(): void {
  if (!listEl) return;
  const query = inputEl?.value ?? "";
  filteredActions = filterAndOrderActions(resolveAllActions(), query);
  if (selectedIndex >= filteredActions.length) {
    selectedIndex = 0;
  }

  listEl.replaceChildren();

  if (countEl) {
    countEl.textContent =
      filteredActions.length === 1
        ? "1 command"
        : `${filteredActions.length} commands`;
  }

  if (filteredActions.length === 0) {
    const empty = document.createElement("div");
    empty.className = "airlock-cmd-palette-empty";
    empty.setAttribute("role", "status");
    empty.textContent = "No matching commands found.";
    listEl.appendChild(empty);
    inputEl?.removeAttribute("aria-activedescendant");
    return;
  }

  let currentGroup = "";
  filteredActions.forEach((act, idx) => {
    const grp = act.group?.trim() || "Navigation";
    if (grp !== currentGroup) {
      currentGroup = grp;
      const heading = document.createElement("div");
      heading.className = "airlock-cmd-palette-group";
      heading.setAttribute("role", "presentation");
      heading.textContent = grp;
      listEl!.appendChild(heading);
    }

    const btn = document.createElement("button");
    btn.type = "button";
    btn.id = `airlock-cmd-opt-${idx}`;
    btn.className = `airlock-cmd-palette-item${idx === selectedIndex ? " active" : ""}`;
    btn.setAttribute("role", "option");
    btn.setAttribute("aria-selected", idx === selectedIndex ? "true" : "false");
    btn.dataset.actionId = act.id;

    const labelSpan = document.createElement("span");
    labelSpan.className = "airlock-cmd-palette-label";
    labelSpan.textContent = act.label;

    const metaSpan = document.createElement("span");
    metaSpan.className = "airlock-cmd-palette-meta";

    if (act.hint) {
      const hintSpan = document.createElement("span");
      hintSpan.className = "airlock-cmd-palette-hint";
      hintSpan.textContent = act.hint;
      metaSpan.appendChild(hintSpan);
    }

    if (act.shortcut) {
      const kbd = document.createElement("kbd");
      kbd.className = "airlock-cmd-palette-kbd";
      kbd.textContent = act.shortcut;
      metaSpan.appendChild(kbd);
    }

    btn.append(labelSpan, metaSpan);
    btn.addEventListener("mouseenter", () => {
      if (selectedIndex !== idx) {
        selectedIndex = idx;
        updateActiveSelection();
      }
    });
    btn.addEventListener("click", () => {
      executeAction(act);
    });

    listEl!.appendChild(btn);
  });

  if (inputEl && filteredActions.length > 0) {
    inputEl.setAttribute("aria-activedescendant", `airlock-cmd-opt-${selectedIndex}`);
  }
}

function attachLightDismissFallback(dialog: HTMLDialogElement): void {
  const supportsClosedBy =
    typeof HTMLDialogElement !== "undefined" &&
    "closedBy" in HTMLDialogElement.prototype;
  if (supportsClosedBy) return;

  dialog.addEventListener("click", (event) => {
    if (event.target !== dialog) return;
    const rect = dialog.getBoundingClientRect();
    if (rect.width > 0 && rect.height > 0) {
      const inside =
        rect.top <= event.clientY &&
        event.clientY <= rect.top + rect.height &&
        rect.left <= event.clientX &&
        event.clientX <= rect.left + rect.width;
      if (inside) return;
    }
    closeCommandPalette();
  });
}

function ensureDialogMounted(): HTMLDialogElement {
  if (dialogEl && dialogEl.isConnected) {
    return dialogEl;
  }

  const dialog = document.createElement("dialog");
  dialog.className = "airlock-cmd-palette";
  dialog.setAttribute("closedby", "any");
  dialog.setAttribute("aria-label", "AirLock Command Palette");

  const surface = document.createElement("div");
  surface.className = "airlock-cmd-palette-surface";

  const header = document.createElement("div");
  header.className = "airlock-cmd-palette-header";

  const input = document.createElement("input");
  input.type = "search";
  input.className = "airlock-cmd-palette-input";
  input.placeholder = "Type a command, AirPack, handoff, or performance tier...";
  input.autocomplete = "off";
  input.spellcheck = false;
  input.setAttribute("role", "combobox");
  input.setAttribute("aria-autocomplete", "list");
  input.setAttribute("aria-expanded", "true");
  input.setAttribute("aria-controls", "airlock-cmd-palette-list");
  input.setAttribute("aria-label", "Search commands");

  const closeBtn = document.createElement("button");
  closeBtn.type = "button";
  closeBtn.className = "airlock-cmd-palette-close";
  closeBtn.setAttribute("aria-label", "Close command palette");
  closeBtn.textContent = "Esc";
  closeBtn.addEventListener("click", () => closeCommandPalette());

  header.append(input, closeBtn);

  const list = document.createElement("div");
  list.id = "airlock-cmd-palette-list";
  list.className = "airlock-cmd-palette-list";
  list.setAttribute("role", "listbox");
  list.setAttribute("aria-label", "Available commands");

  const footer = document.createElement("div");
  footer.className = "airlock-cmd-palette-footer";

  const navHints = document.createElement("span");
  navHints.className = "airlock-cmd-palette-nav-hints";
  navHints.textContent = "Up/Down navigate · Enter run · Esc close";

  const count = document.createElement("span");
  count.className = "airlock-cmd-palette-count";
  count.textContent = "0 commands";

  footer.append(navHints, count);
  surface.append(header, list, footer);
  dialog.appendChild(surface);

  input.addEventListener("input", () => {
    selectedIndex = 0;
    renderResults();
  });

  dialog.addEventListener("keydown", (event) => {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      if (filteredActions.length > 0) {
        selectedIndex = (selectedIndex + 1) % filteredActions.length;
        updateActiveSelection();
      }
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      if (filteredActions.length > 0) {
        selectedIndex =
          (selectedIndex - 1 + filteredActions.length) % filteredActions.length;
        updateActiveSelection();
      }
      return;
    }
    if (event.key === "Enter") {
      const active = filteredActions[selectedIndex];
      if (active) {
        event.preventDefault();
        executeAction(active);
      }
      return;
    }
    if (event.key === "Escape") {
      event.preventDefault();
      closeCommandPalette();
    }
  });

  dialog.addEventListener("cancel", (event) => {
    event.preventDefault();
    closeCommandPalette();
  });

  attachLightDismissFallback(dialog);

  document.body.appendChild(dialog);
  dialogEl = dialog;
  inputEl = input;
  listEl = list;
  countEl = count;
  return dialog;
}

export function registerCommandPaletteActions(
  sourceId: string,
  actions: CommandPaletteActionSource
): () => void {
  registeredSources.set(sourceId, actions);
  if (isDialogOpen(dialogEl)) {
    renderResults();
  }
  return () => {
    if (registeredSources.get(sourceId) === actions) {
      registeredSources.delete(sourceId);
      if (isDialogOpen(dialogEl)) {
        renderResults();
      }
    }
  };
}

export function openCommandPalette(): void {
  const dialog = ensureDialogMounted();
  if (inputEl) {
    inputEl.value = "";
  }
  selectedIndex = 0;
  renderResults();

  if (!isDialogOpen(dialog)) {
    if (typeof dialog.showModal === "function") {
      dialog.showModal();
    } else {
      dialog.setAttribute("open", "");
    }
  }
  inputEl?.focus();
}

export function closeCommandPalette(): void {
  if (!dialogEl) return;
  if (typeof dialogEl.close === "function" && dialogEl.open) {
    dialogEl.close();
  }
  if (dialogEl.hasAttribute("open")) {
    dialogEl.removeAttribute("open");
  }
}

export function toggleCommandPalette(): void {
  if (isDialogOpen(dialogEl)) {
    closeCommandPalette();
  } else {
    openCommandPalette();
  }
}

export function initCommandPalette(): void {
  if (initialized) return;
  initialized = true;

  globalKeydownListener = (event: KeyboardEvent) => {
    if (
      (event.ctrlKey || event.metaKey) &&
      !event.altKey &&
      event.key.toLowerCase() === "k"
    ) {
      event.preventDefault();
      toggleCommandPalette();
    }
  };
  document.addEventListener("keydown", globalKeydownListener);
}

export function resetCommandPaletteForTests(): void {
  if (globalKeydownListener) {
    document.removeEventListener("keydown", globalKeydownListener);
    globalKeydownListener = null;
  }
  initialized = false;
  registeredSources.clear();
  filteredActions = [];
  selectedIndex = 0;
  if (dialogEl) {
    closeCommandPalette();
    dialogEl.remove();
    dialogEl = null;
  }
  inputEl = null;
  listEl = null;
  countEl = null;
}
