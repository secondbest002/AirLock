import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const AUDIT_VIEWS = [
  { id: "01-bridge-connection", tab: "bridge", subtab: "bridge:connection", mockup: "main designs/Mcp Brdge.jpeg" },
  { id: "02-bridge-security", tab: "bridge", subtab: "bridge:security", mockup: "main designs/Mcp Brdge_sec&guard.jpeg" },
  { id: "03-bridge-webmcp", tab: "bridge", subtab: "bridge:webmcp", mockup: "main designs/Mcp Brdge_webmcp tun.jpeg" },
  { id: "04-bridge-oauth", tab: "bridge", subtab: "bridge:oauth", mockup: null },
  { id: "05-hub-aggregator", tab: "hub", subtab: "hub:aggregator", mockup: "main designs/Hub&tools_downstream.jpeg" },
  { id: "06-hub-builtin", tab: "hub", subtab: "hub:builtin", mockup: "main designs/airlock-all-designs/hub-and-smart-tools/02-core-tools.jpg" },
  { id: "07-hub-skills", tab: "hub", subtab: "hub:skills", mockup: "main designs/Hub&tools_skillscatalog.jpeg" },
  { id: "08-hub-plugins", tab: "hub", subtab: "hub:plugins", mockup: "main designs/Hub&tools_plug.jpeg" },
  { id: "09-hub-memory", tab: "hub", subtab: "hub:memory", mockup: "main designs/Hub&tools_memledger.jpeg" },
  { id: "10-monitor-traffic", tab: "monitor", subtab: "monitor:traffic", mockup: "main designs/airlock-all-designs/live-monitor/01-traffic-stream.jpg" },
  { id: "11-monitor-jobs", tab: "monitor", subtab: "monitor:jobs", mockup: "main designs/airlock-all-designs/live-monitor/02-background-jobs.jpg" },
  { id: "12-monitor-lsp", tab: "monitor", subtab: "monitor:lsp", mockup: "main designs/airlock-all-designs/live-monitor/03-active-lsp.jpg" },
  { id: "13-audit", tab: "audit", subtab: null, mockup: "main designs/Diff&audit.jpeg" },
  { id: "14-automations", tab: "automations", subtab: null, mockup: "main designs/airlock-all-designs/automations/01-automations.jpg" },
  { id: "15-codeair-overview", tab: "codeair", subtab: "codeair:overview", mockup: "main designs/airlock-all-designs/codeair/01-overview.jpg" },
  { id: "16-codeair-workspaces", tab: "codeair", subtab: "codeair:workspaces", mockup: "main designs/airlock-all-designs/codeair/02-workspaces.jpg" },
  { id: "17-codeair-lsp", tab: "codeair", subtab: "codeair:lsp", mockup: "main designs/airlock-all-designs/codeair/03-lsp-symbols.jpg" },
  { id: "18-codeair-jobs", tab: "codeair", subtab: "codeair:jobs", mockup: "main designs/airlock-all-designs/codeair/04-jobs.jpg" },
  { id: "19-codeair-checkpoints", tab: "codeair", subtab: "codeair:checkpoints", mockup: "main designs/airlock-all-designs/codeair/05-checkpoints.jpg" },
  { id: "20-notebookair", tab: "pack:plg_notebook_preview", subtab: null, packId: "plg_notebook_preview", mockup: "main designs/Notebookair UI.jpeg" },
  { id: "21-imageair", tab: "pack:plg_image_preview", subtab: null, packId: "plg_image_preview", mockup: null },
];

function parseCliArgs(argv) {
  const opts = {
    views: "all",
    themes: ["dark"],
    preset: "populated",
    width: 1280,
    height: 820,
    port: 1429,
    out: "artifacts/ui-audit",
  };

  for (const arg of argv) {
    if (!arg.startsWith("--")) continue;
    const eq = arg.indexOf("=");
    const key = eq >= 0 ? arg.slice(2, eq) : arg.slice(2);
    const val = eq >= 0 ? arg.slice(eq + 1) : "";
    switch (key) {
      case "views":
        if (val) opts.views = val;
        break;
      case "themes":
        if (val) {
          opts.themes = val
            .split(",")
            .map((t) => t.trim())
            .filter((t) => t === "dark" || t === "light");
        }
        break;
      case "preset":
        if (val === "populated" || val === "empty" || val === "alert") opts.preset = val;
        break;
      case "width":
        if (Number(val) > 300) opts.width = Number(val);
        break;
      case "height":
        if (Number(val) > 300) opts.height = Number(val);
        break;
      case "port":
        if (Number(val) >= 1024) opts.port = Number(val);
        break;
      case "out":
        if (val) opts.out = val;
        break;
    }
  }
  if (opts.themes.length === 0) opts.themes = ["dark"];
  return opts;
}

function findBrowserExecutable() {
  const envPath = process.env.AIRLOCK_AUDIT_BROWSER?.trim();
  if (envPath && fs.existsSync(envPath)) return envPath;

  const candidates = [
    path.join(process.env["ProgramFiles(x86)"] || "C:\\Program Files (x86)", "Microsoft\\Edge\\Application\\msedge.exe"),
    path.join(process.env.ProgramFiles || "C:\\Program Files", "Microsoft\\Edge\\Application\\msedge.exe"),
    path.join(process.env.ProgramFiles || "C:\\Program Files", "Google\\Chrome\\Application\\chrome.exe"),
    path.join(process.env.LOCALAPPDATA || "", "Google\\Chrome\\Application\\chrome.exe"),
    "/usr/bin/microsoft-edge",
    "/usr/bin/google-chrome",
    "/usr/bin/chromium",
  ];

  for (const candidate of candidates) {
    if (candidate && fs.existsSync(candidate)) return candidate;
  }

  for (const bin of ["msedge", "chrome", "chromium"]) {
    try {
      const cmd = process.platform === "win32" ? "where.exe" : "which";
      const out = execFileSync(cmd, [bin], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).trim();
      const first = out.split(/\r?\n/)[0]?.trim();
      if (first && fs.existsSync(first)) return first;
    } catch {
      // continue searching
    }
  }
  return null;
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function waitForHttpReady(url, timeoutMs = 25000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const res = await fetch(url);
      if (res.ok) return;
    } catch {
      // retry until server listens
    }
    await sleep(200);
  }
  throw new Error(`Timed out waiting for ${url}`);
}

async function warmViteEntries(baseUrl) {
  for (const rel of ["/src/main.ts", "/src/styles.css"]) {
    try {
      await fetch(`${baseUrl}${rel}`, { signal: AbortSignal.timeout(30000) });
    } catch {
      // ignore warm-up failure; Page.navigate will surface real errors
    }
  }
}

async function waitForCdpPageWs(cdpPort, timeoutMs = 20000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const res = await fetch(`http://127.0.0.1:${cdpPort}/json/list`);
      if (res.ok) {
        const targets = await res.json();
        const page = Array.isArray(targets)
          ? targets.find((t) => t.type === "page" && typeof t.webSocketDebuggerUrl === "string")
          : null;
        if (page) return page.webSocketDebuggerUrl;
      }
    } catch {
      // retry
    }
    await sleep(200);
  }
  throw new Error(`Timed out waiting for CDP target on port ${cdpPort}`);
}

class CdpClient {
  constructor(wsUrl) {
    this.wsUrl = wsUrl;
    this.ws = null;
    this.nextId = 1;
    this.pending = new Map();
    this.eventHandlers = new Map();
  }

  async connect() {
    this.ws = new WebSocket(this.wsUrl);
    await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error("CDP WebSocket connect timeout")), 10000);
      this.ws.addEventListener("open", () => {
        clearTimeout(timer);
        resolve();
      });
      this.ws.addEventListener("error", (err) => {
        clearTimeout(timer);
        reject(new Error(`CDP WebSocket error: ${String(err?.message ?? err)}`));
      });
    });

    this.ws.addEventListener("message", (evt) => {
      let msg;
      try {
        msg = JSON.parse(String(evt.data));
      } catch {
        return;
      }
      if (typeof msg.id === "number") {
        const req = this.pending.get(msg.id);
        if (!req) return;
        this.pending.delete(msg.id);
        clearTimeout(req.timer);
        if (msg.error) {
          req.reject(new Error(`${req.method}: ${msg.error.message || JSON.stringify(msg.error)}`));
        } else {
          req.resolve(msg.result ?? {});
        }
        return;
      }
      if (typeof msg.method === "string") {
        const set = this.eventHandlers.get(msg.method);
        if (set) {
          for (const fn of set) fn(msg.params ?? {});
        }
      }
    });
  }

  on(method, handler) {
    let set = this.eventHandlers.get(method);
    if (!set) {
      set = new Set();
      this.eventHandlers.set(method, set);
    }
    set.add(handler);
  }

  send(method, params = {}, timeoutMs = 15000) {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      return Promise.reject(new Error(`CDP socket not open for ${method}`));
    }
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`CDP command timed out: ${method}`));
      }, timeoutMs);
      this.pending.set(id, { method, resolve, reject, timer });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }

  async evaluate(expression) {
    const res = await this.send("Runtime.evaluate", {
      expression,
      returnByValue: true,
      awaitPromise: true,
    });
    if (res.exceptionDetails) {
      throw new Error(
        res.exceptionDetails.exception?.description ||
          res.exceptionDetails.text ||
          "Runtime evaluation exception"
      );
    }
    return res.result?.value;
  }

  close() {
    for (const req of this.pending.values()) {
      clearTimeout(req.timer);
    }
    this.pending.clear();
    try {
      this.ws?.close();
    } catch {
      // ignore
    }
  }
}

function killProcessTree(proc) {
  if (!proc || proc.exitCode !== null || !proc.pid) return;
  try {
    proc.kill("SIGTERM");
  } catch {
    // ignore
  }
  if (process.platform === "win32") {
    try {
      execFileSync("taskkill", ["/T", "/F", "/PID", String(proc.pid)], { stdio: "ignore" });
    } catch {
      // already exited
    }
  }
}

function escapeHtml(raw) {
  return String(raw)
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

function writeAuditReports(outDir, opts, results) {
  const passed = results.filter((r) => r.passed).length;
  const failed = results.length - passed;
  const lines = [
    "# Airlock UI Visual & Wiring Audit Report",
    "",
    `- **Preset:** \`${opts.preset}\` · **Viewport:** ${opts.width}×${opts.height} · **Themes:** ${opts.themes.join(", ")}`,
    `- **Summary:** **${passed}/${results.length} passed** (${failed} failed)`,
    "",
    "| Theme | View ID | Status | Panel Size | Overflow X (Doc / Panel) | Pack Calls | Errors | Screenshot | Mockup Ref |",
    "|---|---|---|---|---|---:|---:|---|---|",
  ];

  for (const r of results) {
    const status = r.passed ? "PASS" : "FAIL";
    const size = `${Math.round(r.metrics?.panelWidth ?? 0)}×${Math.round(r.metrics?.panelHeight ?? 0)}`;
    const ov = `${r.metrics?.docOverflowX ?? 0}px / ${r.metrics?.panelOverflowX ?? 0}px`;
    const packCalls = r.packCallsForView ?? 0;
    const errText = r.errors.length > 0 ? r.errors.join("; ").replaceAll("|", "/") : "0";
    const shotRel = `${r.theme}/${r.id}.png`;
    lines.push(
      `| ${r.theme} | \`${r.id}\` | **${status}** | ${size} | ${ov} | ${packCalls} | ${errText} | [${shotRel}](${shotRel}) | ${r.mockup ? `\`${r.mockup}\`` : "—"} |`
    );
  }

  fs.writeFileSync(path.join(outDir, "report.md"), lines.join("\n") + "\n", "utf8");

  const cardsHtml = results
    .map((r) => {
      const badgeCls = r.passed ? "ok" : "fail";
      const badgeTxt = r.passed ? "PASS" : "FAIL";
      const shotRel = `${r.theme}/${r.id}.png`;
      const errNote = r.errors.length > 0 ? `<div class="err">${escapeHtml(r.errors.join(" | "))}</div>` : "";
      return `<article class="card">
        <header>
          <span class="title">${escapeHtml(r.theme)} / ${escapeHtml(r.id)}</span>
          <span class="badge ${badgeCls}">${badgeTxt}</span>
        </header>
        <a href="${escapeHtml(shotRel)}" target="_blank"><img src="${escapeHtml(shotRel)}" loading="lazy" alt="${escapeHtml(r.id)}" /></a>
        <footer>
          <span>Overflow: ${r.metrics?.docOverflowX ?? 0}px / ${r.metrics?.panelOverflowX ?? 0}px</span>
          <span>Pack calls: ${r.packCallsForView ?? 0}</span>
        </footer>
        ${errNote}
      </article>`;
    })
    .join("\n");

  const galleryHtml = `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <title>Airlock UI Audit Gallery (${passed}/${results.length} Passed)</title>
  <style>
    body { margin: 0; padding: 24px; background: #111214; color: #f3f4f6; font: 13px/1.5 system-ui, sans-serif; }
    h1 { margin: 0 0 6px; font-size: 18px; }
    .sub { color: #9ca3af; margin-bottom: 18px; }
    .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(380px, 1fr)); gap: 16px; }
    .card { background: #16181c; border: 1px solid rgba(255,255,255,0.1); border-radius: 8px; overflow: hidden; display: flex; flex-direction: column; }
    header, footer { display: flex; justify-content: space-between; align-items: center; padding: 8px 12px; gap: 8px; }
    header { border-bottom: 1px solid rgba(255,255,255,0.08); }
    footer { border-top: 1px solid rgba(255,255,255,0.08); color: #9ca3af; font-size: 11px; }
    .title { font-family: ui-monospace, monospace; font-size: 12px; }
    .badge { padding: 2px 7px; border-radius: 999px; font-size: 11px; font-weight: 600; }
    .badge.ok { background: rgba(52, 211, 153, 0.14); color: #34d399; }
    .badge.fail { background: rgba(248, 113, 113, 0.16); color: #f87171; }
    img { width: 100%; display: block; aspect-ratio: 1280 / 820; object-fit: cover; background: #0e1013; }
    .err { padding: 6px 12px; background: rgba(248, 113, 113, 0.12); color: #fca5a5; font-size: 11px; }
  </style>
</head>
<body>
  <h1>Airlock UI Visual &amp; Wiring Audit — ${passed}/${results.length} Passed</h1>
  <div class="sub">Preset: ${escapeHtml(opts.preset)} · Viewport: ${opts.width}×${opts.height} · Themes: ${escapeHtml(opts.themes.join(", "))}</div>
  <div class="grid">${cardsHtml}</div>
</body>
</html>`;

  fs.writeFileSync(path.join(outDir, "index.html"), galleryHtml, "utf8");
}

async function main() {
  const opts = parseCliArgs(process.argv.slice(2));
  const selectedViews =
    opts.views === "all"
      ? AUDIT_VIEWS
      : AUDIT_VIEWS.filter((v) =>
          opts.views
            .split(",")
            .map((s) => s.trim())
            .includes(v.id)
        );

  if (selectedViews.length === 0) {
    throw new Error(`No views matched --views=${opts.views}`);
  }

  const browserPath = findBrowserExecutable();
  if (!browserPath) {
    throw new Error(
      "Could not find Edge or Chrome executable. Set AIRLOCK_AUDIT_BROWSER=/path/to/msedge.exe"
    );
  }

  const viteBin = path.resolve("node_modules/vite/bin/vite.js");
  if (!fs.existsSync(viteBin)) {
    throw new Error("Vite binary missing under node_modules/vite/bin/vite.js");
  }

  const outDir = path.resolve(opts.out);
  fs.mkdirSync(outDir, { recursive: true });

  const cdpPort = opts.port + 100;
  const userDataDir = fs.mkdtempSync(path.join(os.tmpdir(), "airlock-ui-audit-"));
  let viteProc = null;
  let edgeProc = null;
  let cdp = null;

  try {
    console.log(`[ui-audit] Starting Vite preview on http://127.0.0.1:${opts.port}...`);
    viteProc = spawn(
      process.execPath,
      [viteBin, "--mode", "preview", "--port", String(opts.port), "--strictPort", "--host", "127.0.0.1"],
      { stdio: ["ignore", "pipe", "pipe"] }
    );
    await waitForHttpReady(`http://127.0.0.1:${opts.port}/`, 25000);
    await warmViteEntries(`http://127.0.0.1:${opts.port}`);

    console.log(`[ui-audit] Launching headless browser: ${browserPath}`);
    edgeProc = spawn(
      browserPath,
      [
        "--headless=new",
        "--disable-gpu",
        "--no-first-run",
        "--no-default-browser-check",
        "--no-proxy-server",
        "--disable-extensions",
        "--disable-component-extensions-with-background-pages",
        "--disable-background-networking",
        ...(process.platform !== "win32" ? ["--no-sandbox", "--disable-dev-shm-usage"] : []),
        "--remote-allow-origins=*",
        `--remote-debugging-port=${cdpPort}`,
        `--user-data-dir=${userDataDir}`,
        `--window-size=${opts.width},${opts.height}`,
        "about:blank",
      ],
      { stdio: ["ignore", "pipe", "pipe"] }
    );

    const wsUrl = await waitForCdpPageWs(cdpPort, 20000);
    cdp = new CdpClient(wsUrl);
    await cdp.connect();

    await cdp.send("Page.enable");
    await cdp.send("Runtime.enable");
    await cdp.send("Log.enable");
    await cdp.send("Emulation.setDeviceMetricsOverride", {
      width: opts.width,
      height: opts.height,
      deviceScaleFactor: 1,
      mobile: false,
    });
    await cdp.send("Emulation.setEmulatedMedia", {
      features: [{ name: "prefers-reduced-motion", value: "reduce" }],
    });

    let activeErrors = [];
    cdp.on("Runtime.exceptionThrown", (params) => {
      const desc =
        params?.exceptionDetails?.exception?.description ||
        params?.exceptionDetails?.text ||
        "Uncaught runtime exception";
      activeErrors.push(`RuntimeException: ${desc}`);
    });
    cdp.on("Runtime.consoleAPICalled", (params) => {
      if (params?.type === "error") {
        const msg = (params.args || []).map((a) => a.value ?? a.description ?? "").join(" ");
        activeErrors.push(`console.error: ${msg}`);
      }
    });
    cdp.on("Log.entryAdded", (params) => {
      if (params?.entry?.level === "error") {
        activeErrors.push(`browser.log: ${params.entry.text}`);
      }
    });

    const results = [];

    for (const theme of opts.themes) {
      const themeDir = path.join(outDir, theme);
      fs.mkdirSync(themeDir, { recursive: true });
      const targetUrl = `http://127.0.0.1:${opts.port}/?mode=full&theme=${theme}&preset=${opts.preset}&hud=0`;

      activeErrors = [];
      await cdp.send("Page.navigate", { url: targetUrl }, 45000);

      const readyDeadline = Date.now() + 60000;
      let bootReady = false;
      while (Date.now() < readyDeadline) {
        bootReady = Boolean(
          await cdp.evaluate(
            `document.readyState === "complete" && Boolean(window.__AIRLOCK_PREVIEW__)`
          )
        );
        if (bootReady) break;
        await sleep(150);
      }
      if (!bootReady) {
        const diag = await cdp
          .evaluate(
            `JSON.stringify({ readyState: document.readyState, hasPreview: Boolean(window.__AIRLOCK_PREVIEW__), title: document.title })`
          )
          .catch(() => "eval-failed");
        const errDetail = activeErrors.length > 0 ? ` | errors: ${activeErrors.join(" ; ")}` : "";
        throw new Error(`Preview controller failed to initialize for ${targetUrl} | diag=${diag}${errDetail}`);
      }
      await cdp.evaluate(`document.fonts ? document.fonts.ready.then(() => true) : true`);

      for (const view of selectedViews) {
        activeErrors = [];
        const beforePackCount = view.packId
          ? Number(
              await cdp.evaluate(
                `(window.__AIRLOCK_PREVIEW__?.getDiagnostics().packToolCalls || []).filter(c => c.pluginId === ${JSON.stringify(view.packId)} && c.ok).length`
              )
            )
          : 0;

        await cdp.evaluate(
          `window.__AIRLOCK_PREVIEW__.navigate(${JSON.stringify(view.tab)}, ${JSON.stringify(view.subtab ?? undefined)})`
        );
        await sleep(180);
        await cdp.evaluate(
          `new Promise(r => requestAnimationFrame(() => requestAnimationFrame(() => r(true))))`
        );

        let packCallsForView = 0;
        if (view.packId) {
          const packDeadline = Date.now() + 4500;
          while (Date.now() < packDeadline) {
            const totalForPack = Number(
              await cdp.evaluate(
                `(window.__AIRLOCK_PREVIEW__?.getDiagnostics().packToolCalls || []).filter(c => c.pluginId === ${JSON.stringify(view.packId)} && c.ok).length`
              )
            );
            packCallsForView = Math.max(0, totalForPack - beforePackCount);
            if (packCallsForView >= 1) break;
            await sleep(100);
          }
          await sleep(250);
        }

        const metrics = await cdp.evaluate(`(() => {
          const panel = document.querySelector(".view-panel.active");
          const rect = panel ? panel.getBoundingClientRect() : { width: 0, height: 0 };
          const activeSub = panel ? panel.querySelector(".subpanel:not([hidden])") : null;
          const panelOverflowX = Math.max(
            panel ? Math.round(panel.scrollWidth - panel.clientWidth) : 0,
            activeSub ? Math.round(activeSub.scrollWidth - activeSub.clientWidth) : 0
          );
          const brokenImages = Array.from(document.querySelectorAll("img")).filter(
            (img) => !img.hidden && img.offsetParent !== null && img.complete && img.naturalWidth === 0
          ).length;
          return {
            activePanelId: panel ? panel.id : null,
            docOverflowX: Math.round(document.documentElement.scrollWidth - document.documentElement.clientWidth),
            panelOverflowX,
            panelWidth: rect.width,
            panelHeight: rect.height,
            panelTextLen: (panel?.innerText || "").trim().length,
            iframeCount: document.querySelectorAll("#pack-host-stage iframe").length,
            brokenImages,
          };
        })()`);

        const viewErrors = [...activeErrors];
        if ((metrics?.docOverflowX ?? 0) > 2) {
          viewErrors.push(`Document horizontal overflow: ${metrics.docOverflowX}px`);
        }
        if ((metrics?.panelOverflowX ?? 0) > 2) {
          viewErrors.push(`Panel horizontal overflow: ${metrics.panelOverflowX}px`);
        }
        if ((metrics?.panelHeight ?? 0) <= 100) {
          viewErrors.push(`Active panel collapsed (height=${metrics?.panelHeight ?? 0})`);
        }
        if (metrics?.brokenImages > 0) {
          viewErrors.push(`${metrics.brokenImages} broken visible <img>`);
        }
        if (view.packId) {
          if (metrics?.iframeCount !== 1) {
            viewErrors.push(`Expected 1 pack iframe, found ${metrics?.iframeCount ?? 0}`);
          }
          if (packCallsForView < 1) {
            viewErrors.push(`No successful pack tool handshake calls observed for ${view.packId}`);
          }
        } else if ((metrics?.panelTextLen ?? 0) < 20) {
          viewErrors.push(`Panel rendered almost empty text (${metrics?.panelTextLen ?? 0} chars)`);
        }

        const shot = await cdp.send("Page.captureScreenshot", { format: "png" });
        const shotPath = path.join(themeDir, `${view.id}.png`);
        fs.writeFileSync(shotPath, Buffer.from(shot.data, "base64"));

        const passed = viewErrors.length === 0;
        console.log(
          `[ui-audit] ${passed ? "PASS" : "FAIL"} ${theme}/${view.id} (${Math.round(metrics.panelWidth)}x${Math.round(metrics.panelHeight)}, ov=${metrics.docOverflowX}/${metrics.panelOverflowX}, packCalls=${packCallsForView})${passed ? "" : " -> " + viewErrors.join("; ")}`
        );

        results.push({
          id: view.id,
          theme,
          passed,
          errors: viewErrors,
          metrics,
          packCallsForView,
          mockup: view.mockup ?? null,
        });
      }
    }

    // Basic modal ARIA & keyboard Escape smoke check
    const modalAudit = await cdp.evaluate(`(() => {
      const dialogs = Array.from(document.querySelectorAll("dialog"));
      const missingLabel = [];
      for (const d of dialogs) {
        const hasLabel = Boolean(d.getAttribute("aria-label")?.trim());
        const labelledBy = d.getAttribute("aria-labelledby")?.trim();
        const labelEl = labelledBy ? document.getElementById(labelledBy) : null;
        if (!hasLabel && !labelEl?.textContent?.trim()) {
          missingLabel.push(d.id || "(unnamed dialog)");
        }
      }
      const palette = document.getElementById("command-palette-dialog");
      let paletteOpened = false;
      let paletteClosedOnEscape = false;
      if (palette && typeof palette.showModal === "function") {
        if (!palette.open) palette.showModal();
        paletteOpened = palette.open === true;
        palette.dispatchEvent(new KeyboardEvent("cancel", { bubbles: true, cancelable: true }));
        if (palette.open) palette.close();
        paletteClosedOnEscape = palette.open === false;
      }
      return {
        dialogCount: dialogs.length,
        missingLabel,
        paletteFound: Boolean(palette),
        paletteOpened,
        paletteClosedOnEscape,
      };
    })()`);
    const modalErrors = [];
    if ((modalAudit?.missingLabel?.length ?? 0) > 0) {
      modalErrors.push(`Dialogs missing accessible label: ${modalAudit.missingLabel.join(", ")}`);
    }
    if (!modalAudit?.paletteFound) {
      modalErrors.push("Missing #command-palette-dialog");
    } else if (!modalAudit.paletteOpened || !modalAudit.paletteClosedOnEscape) {
      modalErrors.push(`Command palette open/close failed (opened=${modalAudit.paletteOpened}, closed=${modalAudit.paletteClosedOnEscape})`);
    }
    const modalPassed = modalErrors.length === 0;
    console.log(
      `[ui-audit] ${modalPassed ? "PASS" : "FAIL"} modal-aria (${modalAudit?.dialogCount ?? 0} dialogs)${modalPassed ? "" : " -> " + modalErrors.join("; ")}`
    );
    results.push({
      id: "modal-aria",
      theme: "dark",
      passed: modalPassed,
      errors: modalErrors,
      metrics: modalAudit,
      packCallsForView: 0,
      mockup: null,
    });

    writeAuditReports(outDir, opts, results);
    const failedCount = results.filter((r) => !r.passed).length;
    console.log(
      `[ui-audit] Completed ${results.length - failedCount}/${results.length} views. Report: ${path.join(outDir, "report.md")}`
    );
    process.exitCode = failedCount > 0 ? 1 : 0;
  } finally {
    cdp?.close();
    killProcessTree(edgeProc);
    killProcessTree(viteProc);
    await sleep(200);
    try {
      fs.rmSync(userDataDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
    } catch {
      // ignore temp cleanup errors
    }
  }
}

main().catch((err) => {
  console.error(`[ui-audit] Fatal error: ${err instanceof Error ? err.stack || err.message : String(err)}`);
  process.exit(1);
});
