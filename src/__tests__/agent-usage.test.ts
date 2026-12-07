import { describe, expect, it } from "vitest";
import { parseAgyUsageQuota } from "../views/agent";
import { formatDownstreamDisplayName } from "../views/bridge/downstream";

describe("Phase 2 UI formatters & parsers", () => {
  it("parses agy CLI usage lines into structured quota rows", () => {
    const sample = [
      "Antigravity Usage Quota",
      "----------------------------------------",
      "Gemini Models   Weekly Limit Remaining   66%   2026-12-13T12:26:44Z",
      "Gemini Models   Five Hour Limit Remaining  71%  2026-12-07T09:40:45Z",
      "Claude Models   Remaining                 9%   2026-12-07T18:00:00Z",
    ].join("\n");

    const rows = parseAgyUsageQuota(sample);
    expect(rows).toEqual([
      {
        label: "Gemini Models · Weekly Limit Remaining",
        percent: 66,
        resetAt: "2026-12-13T12:26:44Z",
      },
      {
        label: "Gemini Models · Five Hour Limit Remaining",
        percent: 71,
        resetAt: "2026-12-07T09:40:45Z",
      },
      {
        label: "Claude Models · Remaining",
        percent: 9,
        resetAt: "2026-12-07T18:00:00Z",
      },
    ]);
  });

  it("returns empty array when usage output is plain error text", () => {
    expect(parseAgyUsageQuota("Error: not logged in to agy")).toEqual([]);
  });

  it("deduplicates redundant downstream server namespace suffix", () => {
    expect(formatDownstreamDisplayName("scrapling (scrapling)", "scrapling")).toBe("scrapling");
    expect(formatDownstreamDisplayName("greenci (greenci)", "greenci")).toBe("greenci");
    expect(formatDownstreamDisplayName("GitHub (github)", "github")).toBe("GitHub");
    expect(formatDownstreamDisplayName("Context7 Docs", "context7")).toBe("Context7 Docs");
  });
});
