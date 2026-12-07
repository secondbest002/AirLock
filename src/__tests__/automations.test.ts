import { describe, expect, it } from "vitest";
import {
  buildAutomationWebhookUrl,
  formatActionLabel,
  formatTriggerSummary,
  validateCronExprClient,
} from "../views/automations";

describe("Automations helpers", () => {
  it("validates 5-field cron expressions accurately", () => {
    expect(validateCronExprClient("*/15 * * * *")).toBeNull();
    expect(validateCronExprClient("0 9 * * 1-5")).toBeNull();
    expect(validateCronExprClient("30 14 1,15 * 0,7")).toBeNull();

    expect(validateCronExprClient("* * *")).not.toBeNull();
    expect(validateCronExprClient("60 * * * *")).not.toBeNull();
    expect(validateCronExprClient("*/0 * * * *")).not.toBeNull();
    expect(validateCronExprClient("0 9 * 13 *")).not.toBeNull();
  });

  it("formats trigger and action labels", () => {
    expect(
      formatTriggerSummary({ trigger_kind: "cron", cron_expr: "0 9 * * 1-5", interval_mins: 60 })
    ).toBe("cron (0 9 * * 1-5)");
    expect(
      formatTriggerSummary({ trigger_kind: "interval", cron_expr: "", interval_mins: 30 })
    ).toBe("every 30m");
    expect(
      formatTriggerSummary({ trigger_kind: "webhook", cron_expr: "", interval_mins: 60 })
    ).toBe("webhook");
    expect(formatActionLabel("preflight_then_agent")).toBe("Preflight -> agy -p");
    expect(formatActionLabel("agent_agy")).toBe("Antigravity (agy -p)");
    expect(formatActionLabel("shell")).toBe("Shell (0 token)");
  });

  it("builds safely encoded automation webhook URLs", () => {
    const url = buildAutomationWebhookUrl("https://hub.example.com/", "auto_1", "sec+1/2");
    expect(url).toBe("https://hub.example.com/api/automations/auto_1/trigger?secret=sec%2B1%2F2");
  });
});
