import { describe, expect, it } from "vitest";
import { renderMarkdownInto } from "../markdown";

describe("renderMarkdownInto", () => {
  it("renders safe http/https links with noopener noreferrer", () => {
    const container = document.createElement("div");
    renderMarkdownInto(container, "Visit [AirLock](https://github.com/secondbest002/AirLock) now.");

    const anchor = container.querySelector("a.md-link") as HTMLAnchorElement | null;
    expect(anchor).not.toBeNull();
    expect(anchor?.href).toBe("https://github.com/secondbest002/AirLock");
    expect(anchor?.target).toBe("_blank");
    expect(anchor?.rel).toBe("noopener noreferrer");
    expect(anchor?.textContent).toBe("AirLock");
  });

  it("neutralizes unsafe javascript: and data: links to plain text", () => {
    const container = document.createElement("div");
    renderMarkdownInto(
      container,
      "Bad [click](javascript:alert(1)) and [payload](data:text/html,<script>alert(1)</script>)"
    );

    expect(container.querySelectorAll("a").length).toBe(0);
    expect(container.textContent).toContain("[click]");
    expect(container.textContent).toContain("[payload]");
  });

  it("never injects raw HTML script tags", () => {
    const container = document.createElement("div");
    renderMarkdownInto(container, "Hello <script>window.__xss=true</script> **world**");

    expect(container.querySelector("script")).toBeNull();
    expect(container.querySelector("strong")?.textContent).toBe("world");
    expect(container.textContent).toContain("<script>");
  });

  it("renders inline code, fenced code blocks, and tables", () => {
    const container = document.createElement("div");
    const md = [
      "Use `cargo test` before pushing.",
      "",
      "```rust",
      "fn main() {}",
      "```",
      "",
      "| Col A | Col B |",
      "| :--- | ---: |",
      "| one | 2 |",
    ].join("\n");

    renderMarkdownInto(container, md);

    expect(container.querySelector("code.md-inline-code")?.textContent).toBe("cargo test");
    const codeBlock = container.querySelector("pre code");
    expect(codeBlock?.textContent).toContain("fn main() {}");

    const rows = container.querySelectorAll("table tbody tr");
    expect(rows.length).toBe(1);
    const cells = rows[0].querySelectorAll("td");
    expect(cells[0].textContent).toBe("one");
    expect(cells[1].textContent).toBe("2");
  });
});
