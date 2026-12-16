/**
 * Global Quiet-Chrome Custom Dropdown (`popover="auto"`)
 * Progressively enhances native `<select>` elements across AirLock shell so
 * OS-rendered popups are replaced by monochrome top-layer listboxes with
 * CSS Anchor Positioning (`position-area` + `flip-block`) and JS fallback.
 */

let nextSelectSeq = 1;
const ENHANCED_MARK = "data-al-select-enhanced";

const CHEVRON_SVG =
  '<svg class="al-select-chevron" width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 6l4 4 4-4"/></svg>';

const CHECK_SVG =
  '<svg class="al-select-check" width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3.5 8.5L6.5 11.5L12.5 4.5"/></svg>';

function supportsAnchorPositioning(): boolean {
  try {
    return (
      typeof CSS !== "undefined" &&
      typeof CSS.supports === "function" &&
      CSS.supports("position-area", "block-end") &&
      CSS.supports("anchor-name", "--al-test")
    );
  } catch {
    return false;
  }
}

function getSelectedOptionLabel(select: HTMLSelectElement): string {
  const opt =
    select.selectedOptions?.[0] ??
    (select.selectedIndex >= 0 ? select.options[select.selectedIndex] : null) ??
    select.options[0];
  return opt ? opt.textContent?.trim() || opt.label || "" : "";
}

function positionPopoverFallback(
  trigger: HTMLButtonElement,
  popover: HTMLDivElement
): void {
  const rect = trigger.getBoundingClientRect();
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const margin = 8;
  const gap = 4;

  const minW = Math.max(rect.width, 140);
  popover.style.minWidth = `${Math.round(minW)}px`;
  popover.style.maxWidth = `${Math.max(220, vw - margin * 2)}px`;

  // Measure after open
  const popRect = popover.getBoundingClientRect();
  const popH = Math.min(popRect.height || 240, 280);
  const popW = Math.max(popRect.width || minW, minW);

  const spaceBelow = vh - rect.bottom - margin;
  const spaceAbove = rect.top - margin;
  const openAbove = spaceBelow < popH + gap && spaceAbove > spaceBelow;

  const top = openAbove
    ? Math.max(margin, rect.top - popH - gap)
    : Math.min(vh - popH - margin, rect.bottom + gap);
  const left = Math.max(margin, Math.min(rect.left, vw - popW - margin));

  popover.style.position = "fixed";
  popover.style.inset = "auto";
  popover.style.top = `${Math.round(top)}px`;
  popover.style.left = `${Math.round(left)}px`;
}

export function enhanceSelect(select: HTMLSelectElement): void {
  if (
    select.getAttribute(ENHANCED_MARK) === "1" ||
    select.dataset.nativeSelect === "true" ||
    select.multiple ||
    select.size > 1 ||
    !select.parentElement
  ) {
    return;
  }

  // Skip if Popover API is unavailable (e.g. minimal test DOM without popover)
  const hasPopoverApi =
    typeof HTMLElement !== "undefined" &&
    "showPopover" in HTMLElement.prototype &&
    "hidePopover" in HTMLElement.prototype;
  if (!hasPopoverApi) {
    return;
  }

  select.setAttribute(ENHANCED_MARK, "1");
  const seq = nextSelectSeq++;
  const popoverId = `al-select-pop-${seq}`;
  const anchorName = `--al-sel-${seq}`;
  const useCssAnchor = supportsAnchorPositioning();

  const wrap = document.createElement("div");
  wrap.className = "al-select-wrap";
  if (select.id) {
    wrap.dataset.forSelect = select.id;
  }

  const trigger = document.createElement("button");
  trigger.type = "button";
  trigger.className = "al-select-trigger";
  trigger.setAttribute("role", "combobox");
  trigger.setAttribute("aria-haspopup", "listbox");
  trigger.setAttribute("aria-expanded", "false");
  trigger.setAttribute("aria-controls", popoverId);
  if (useCssAnchor) {
    trigger.style.setProperty("anchor-name", anchorName);
  }

  const valueSpan = document.createElement("span");
  valueSpan.className = "al-select-value";
  trigger.appendChild(valueSpan);
  trigger.insertAdjacentHTML("beforeend", CHEVRON_SVG);

  const popover = document.createElement("div");
  popover.id = popoverId;
  popover.className = "al-select-popover";
  popover.setAttribute("popover", "auto");
  popover.setAttribute("role", "listbox");
  popover.tabIndex = -1;
  if (useCssAnchor) {
    popover.classList.add("is-anchored");
    popover.style.setProperty("position-anchor", anchorName);
  }

  // Insert wrapper around the native select without moving sibling order
  const parent = select.parentElement;
  parent.insertBefore(wrap, select);
  wrap.appendChild(select);
  wrap.appendChild(trigger);
  wrap.appendChild(popover);

  select.classList.add("al-select-native");
  select.tabIndex = -1;
  select.setAttribute("aria-hidden", "true");

  let activeIndex = -1;
  let typeaheadBuf = "";
  let typeaheadTimer: number | null = null;
  let optionButtons: HTMLButtonElement[] = [];

  const syncAriaAndVisibility = (): void => {
    wrap.hidden = select.hidden;
    trigger.disabled = select.disabled;
    trigger.setAttribute("aria-disabled", select.disabled ? "true" : "false");

    const explicitLabel = select.getAttribute("aria-label");
    if (explicitLabel) {
      trigger.setAttribute("aria-label", explicitLabel);
      popover.setAttribute("aria-label", explicitLabel);
    } else if (select.id) {
      const assocLabel = document.querySelector<HTMLLabelElement>(
        `label[for="${CSS.escape(select.id)}"]`
      );
      if (assocLabel) {
        if (!assocLabel.id) {
          assocLabel.id = `al-lbl-${seq}`;
        }
        trigger.setAttribute("aria-labelledby", `${assocLabel.id} ${popoverId}-val`);
        valueSpan.id = `${popoverId}-val`;
      }
    }
  };

  const syncValueDisplay = (): void => {
    const label = getSelectedOptionLabel(select);
    valueSpan.textContent = label || "Select…";
    valueSpan.classList.toggle("is-placeholder", !label);
    const currentVal = select.value;
    optionButtons.forEach((btn) => {
      const isSelected = btn.dataset.value === currentVal;
      btn.setAttribute("aria-selected", isSelected ? "true" : "false");
      btn.classList.toggle("is-selected", isSelected);
    });
  };

  const setActiveOption = (idx: number, scroll = true): void => {
    if (optionButtons.length === 0) {
      activeIndex = -1;
      return;
    }
    const clamped = Math.max(0, Math.min(idx, optionButtons.length - 1));
    activeIndex = clamped;
    optionButtons.forEach((btn, i) => {
      const isActive = i === clamped;
      btn.classList.toggle("is-active", isActive);
      if (isActive) {
        popover.setAttribute("aria-activedescendant", btn.id);
        if (scroll) {
          btn.scrollIntoView({ block: "nearest" });
        }
      }
    });
  };

  const moveActive = (delta: number): void => {
    if (optionButtons.length === 0) return;
    let next = activeIndex;
    for (let step = 0; step < optionButtons.length; step++) {
      next = (next + delta + optionButtons.length) % optionButtons.length;
      if (!optionButtons[next].disabled) {
        setActiveOption(next);
        return;
      }
    }
  };

  const commitOption = (value: string): void => {
    const changed = select.value !== value;
    select.value = value;
    syncValueDisplay();
    try {
      popover.hidePopover();
    } catch {
      // already closed
    }
    trigger.focus();
    if (changed) {
      select.dispatchEvent(new Event("input", { bubbles: true }));
      select.dispatchEvent(new Event("change", { bubbles: true }));
    }
  };

  const rebuildOptions = (): void => {
    const frag = document.createDocumentFragment();
    optionButtons = [];
    let optIdx = 0;

    const appendOption = (opt: HTMLOptionElement): void => {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.id = `${popoverId}-opt-${optIdx++}`;
      btn.className = "al-select-option";
      btn.setAttribute("role", "option");
      btn.dataset.value = opt.value;
      btn.disabled = opt.disabled;
      if (opt.disabled) {
        btn.setAttribute("aria-disabled", "true");
      }
      const isSelected = opt.value === select.value && opt.selected;
      btn.setAttribute("aria-selected", isSelected ? "true" : "false");
      btn.classList.toggle("is-selected", isSelected);

      const labelEl = document.createElement("span");
      labelEl.className = "al-select-option-label";
      labelEl.textContent = opt.textContent?.trim() || opt.label || "";
      btn.appendChild(labelEl);
      btn.insertAdjacentHTML("beforeend", CHECK_SVG);

      const currentIdx = optionButtons.length;
      btn.addEventListener("pointerenter", () => {
        if (!btn.disabled) {
          setActiveOption(currentIdx, false);
        }
      });
      btn.addEventListener("click", (e) => {
        e.preventDefault();
        if (!btn.disabled) {
          commitOption(opt.value);
        }
      });

      optionButtons.push(btn);
      frag.appendChild(btn);
    };

    Array.from(select.children).forEach((child) => {
      if (child instanceof HTMLOptGroupElement) {
        if (child.label) {
          const grp = document.createElement("div");
          grp.className = "al-select-group-label";
          grp.setAttribute("role", "presentation");
          grp.textContent = child.label;
          frag.appendChild(grp);
        }
        Array.from(child.children).forEach((sub) => {
          if (sub instanceof HTMLOptionElement) {
            appendOption(sub);
          }
        });
      } else if (child instanceof HTMLOptionElement) {
        appendOption(child);
      }
    });

    popover.replaceChildren(frag);
    syncValueDisplay();
    syncAriaAndVisibility();
  };

  const openPopover = (initialMove?: "first" | "last"): void => {
    if (select.disabled) return;
    rebuildOptions();
    try {
      popover.showPopover();
    } catch {
      return;
    }
    if (!useCssAnchor) {
      positionPopoverFallback(trigger, popover);
    } else {
      // Ensure minimum width matches trigger even when anchor-size() isn't supported
      const rect = trigger.getBoundingClientRect();
      popover.style.minWidth = `${Math.max(Math.round(rect.width), 140)}px`;
    }
    let idx = optionButtons.findIndex(
      (b) => b.dataset.value === select.value && !b.disabled
    );
    if (initialMove === "first") {
      idx = optionButtons.findIndex((b) => !b.disabled);
    } else if (initialMove === "last") {
      for (let i = optionButtons.length - 1; i >= 0; i--) {
        if (!optionButtons[i].disabled) {
          idx = i;
          break;
        }
      }
    } else if (idx < 0) {
      idx = optionButtons.findIndex((b) => !b.disabled);
    }
    setActiveOption(idx);
    popover.focus({ preventScroll: true });
  };

  trigger.addEventListener("click", (e) => {
    e.preventDefault();
    if (popover.matches(":popover-open")) {
      try {
        popover.hidePopover();
      } catch {
        // ignore
      }
    } else {
      openPopover();
    }
  });

  trigger.addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      openPopover();
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      openPopover();
    } else if (e.key === "Home") {
      e.preventDefault();
      openPopover("first");
    } else if (e.key === "End") {
      e.preventDefault();
      openPopover("last");
    } else if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      openPopover();
    }
  });

  popover.addEventListener("toggle", (e) => {
    const te = e as ToggleEvent;
    const isOpen = te.newState === "open";
    trigger.setAttribute("aria-expanded", isOpen ? "true" : "false");
    wrap.classList.toggle("is-open", isOpen);
    if (isOpen && !useCssAnchor) {
      positionPopoverFallback(trigger, popover);
    }
  });

  popover.addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      moveActive(1);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      moveActive(-1);
    } else if (e.key === "Home") {
      e.preventDefault();
      const first = optionButtons.findIndex((b) => !b.disabled);
      if (first >= 0) setActiveOption(first);
    } else if (e.key === "End") {
      e.preventDefault();
      for (let i = optionButtons.length - 1; i >= 0; i--) {
        if (!optionButtons[i].disabled) {
          setActiveOption(i);
          break;
        }
      }
    } else if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      const btn = optionButtons[activeIndex];
      if (btn && !btn.disabled) {
        commitOption(btn.dataset.value ?? "");
      }
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      try {
        popover.hidePopover();
      } catch {
        // ignore
      }
      trigger.focus();
    } else if (e.key === "Tab") {
      try {
        popover.hidePopover();
      } catch {
        // ignore
      }
    } else if (e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) {
      typeaheadBuf += e.key.toLowerCase();
      if (typeaheadTimer !== null) window.clearTimeout(typeaheadTimer);
      typeaheadTimer = window.setTimeout(() => {
        typeaheadBuf = "";
      }, 500);
      const matchIdx = optionButtons.findIndex(
        (b) =>
          !b.disabled &&
          (b.textContent?.trim().toLowerCase() ?? "").startsWith(typeaheadBuf)
      );
      if (matchIdx >= 0) {
        setActiveOption(matchIdx);
      }
    }
  });

  // Forward clicks on associated <label for="..."> to trigger button
  if (select.id) {
    const assocLabel = document.querySelector<HTMLLabelElement>(
      `label[for="${CSS.escape(select.id)}"]`
    );
    assocLabel?.addEventListener("click", (e) => {
      e.preventDefault();
      trigger.focus();
    });
  }

  // Sync on native change event
  select.addEventListener("change", syncValueDisplay);

  // Intercept programmatic `select.value = ...` and `select.selectedIndex = ...`
  const valueDesc = Object.getOwnPropertyDescriptor(
    HTMLSelectElement.prototype,
    "value"
  );
  if (valueDesc?.get && valueDesc?.set) {
    Object.defineProperty(select, "value", {
      configurable: true,
      get() {
        return valueDesc.get!.call(this);
      },
      set(v: string) {
        valueDesc.set!.call(this, v);
        syncValueDisplay();
      },
    });
  }

  const idxDesc = Object.getOwnPropertyDescriptor(
    HTMLSelectElement.prototype,
    "selectedIndex"
  );
  if (idxDesc?.get && idxDesc?.set) {
    Object.defineProperty(select, "selectedIndex", {
      configurable: true,
      get() {
        return idxDesc.get!.call(this);
      },
      set(v: number) {
        idxDesc.set!.call(this, v);
        syncValueDisplay();
      },
    });
  }

  // Observe dynamic option changes & attribute toggles (disabled, hidden)
  const mo = new MutationObserver(() => {
    rebuildOptions();
  });
  mo.observe(select, {
    childList: true,
    subtree: true,
    characterData: true,
    attributes: true,
    attributeFilter: ["disabled", "hidden", "aria-label"],
  });

  rebuildOptions();
}

let globalObserverStarted = false;

export function initGlobalCustomSelects(root: ParentNode = document): void {
  root.querySelectorAll<HTMLSelectElement>("select").forEach(enhanceSelect);

  if (!globalObserverStarted && typeof MutationObserver !== "undefined" && document.body) {
    globalObserverStarted = true;
    const bodyObserver = new MutationObserver((mutations) => {
      for (const m of mutations) {
        m.addedNodes.forEach((node) => {
          if (!(node instanceof Element)) return;
          if (node instanceof HTMLSelectElement) {
            enhanceSelect(node);
          } else {
            node.querySelectorAll<HTMLSelectElement>("select").forEach(enhanceSelect);
          }
        });
      }
    });
    bodyObserver.observe(document.body, { childList: true, subtree: true });
  }
}
