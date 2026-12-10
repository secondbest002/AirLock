import { describe, expect, it } from "vitest";
import { shouldDeferWorkspaceDropdownRender } from "../views/workspace";

describe("Blueprint 16 Batch 3 — Workspace focus guards", () => {
  it("defers workspace dropdown re-render when INPUT, SELECT, or TEXTAREA inside dropdown is focused", () => {
    const dropdown = document.createElement("div");
    const aliasInput = document.createElement("input");
    aliasInput.id = "ws-add-alias-input";
    const select = document.createElement("select");
    const textarea = document.createElement("textarea");
    const button = document.createElement("button");
    const outsideInput = document.createElement("input");
    dropdown.append(aliasInput, select, textarea, button);
    document.body.append(dropdown, outsideInput);

    expect(shouldDeferWorkspaceDropdownRender(dropdown, aliasInput)).toBe(true);
    expect(shouldDeferWorkspaceDropdownRender(dropdown, select)).toBe(true);
    expect(shouldDeferWorkspaceDropdownRender(dropdown, textarea)).toBe(true);
    expect(shouldDeferWorkspaceDropdownRender(dropdown, button)).toBe(false);
    expect(shouldDeferWorkspaceDropdownRender(dropdown, outsideInput)).toBe(false);
    expect(shouldDeferWorkspaceDropdownRender(dropdown, null)).toBe(false);

    dropdown.remove();
    outsideInput.remove();
  });
});
