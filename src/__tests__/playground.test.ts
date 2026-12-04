import { describe, expect, it } from "vitest";
import {
  formatBenchmarkSummary,
  formatPlaygroundMetrics,
} from "../views/bridge/playground";
import type { PlaygroundRunResult, WebMcpBenchmarkUiResponse } from "../types";

describe("WebMCP Playground & Benchmark formatters", () => {
  it("formats playground metrics with token saving delta", () => {
    const res: PlaygroundRunResult = {
      tool_name: "batch_inspect",
      workspace: "tauri-mcp-hub",
      schema_profile: "compact",
      is_error: false,
      raw_bytes: 1000,
      guarded_bytes: 600,
      tokens_saved_est: 100,
      duration_ms: 42,
      output: "ok",
    };
    const summary = formatPlaygroundMetrics(res);
    expect(summary).toContain("OK");
    expect(summary).toContain("@tauri-mcp-hub");
    expect(summary).toContain("40% saved");
    expect(summary).toContain("~100 tok");
  });

  it("formats benchmark summary with PASS verdict", () => {
    const resp: WebMcpBenchmarkUiResponse = {
      report: {
        total_passed: 4,
        total_failed: 0,
        schema_tools_count: 10,
        schema_bytes: 12400,
        total_round_trips: 11,
        harness_nudges_observed: 2,
        elapsed_ms: 350,
        scenarios: [
          {
            id: "s1",
            name: "Compact Inspect",
            passed: true,
            round_trips: 3,
            duration_ms: 80,
            notes: "ok",
          },
        ],
      },
      markdown: "# Report",
    };
    const summary = formatBenchmarkSummary(resp);
    expect(summary).toContain("PASS");
    expect(summary).toContain("10 tools (12400B)");
    expect(summary).toContain("350ms");
  });
});
