import { describe, expect, it } from "vitest";
import { formatDownstreamDisplayName } from "../views/bridge/downstream";

describe("Phase 2 UI formatters & parsers", () => {
  it("deduplicates redundant downstream server namespace suffix", () => {
    expect(formatDownstreamDisplayName("scrapling (scrapling)", "scrapling")).toBe("scrapling");
    expect(formatDownstreamDisplayName("greenci (greenci)", "greenci")).toBe("greenci");
    expect(formatDownstreamDisplayName("GitHub (github)", "github")).toBe("GitHub");
    expect(formatDownstreamDisplayName("Context7 Docs", "context7")).toBe("Context7 Docs");
  });
});
