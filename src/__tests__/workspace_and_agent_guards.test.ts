import { describe, expect, it } from "vitest";
import { shouldDeferWorkspaceDropdownRender } from "../views/workspace";
import { shouldAcceptStreamEvent } from "../views/agent";

describe("Blueprint 16 Batch 3 — Workspace focus & Agent stream isolation guards", () => {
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

  it("ignores background stream events whose session_id does not match the active workspace view", () => {
    expect(shouldAcceptStreamEvent("sess-ws1", "sess-ws1", "sess-ws1")).toBe(true);
    expect(shouldAcceptStreamEvent("sess-ws1", "sess-ws2", "sess-ws2")).toBe(false);
    expect(shouldAcceptStreamEvent("sess-ws2", "sess-ws2", "sess-ws1")).toBe(false);
    expect(shouldAcceptStreamEvent("sess-ws2", "sess-ws2", null)).toBe(false);
  });
});
