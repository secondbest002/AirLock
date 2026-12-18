import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const REPO_ROOT = path.resolve(__dirname, "..");

const RPC_TIMEOUT_MS = 45_000;

function venvPythonPath(venvDir) {
  return process.platform === "win32"
    ? path.join(venvDir, "Scripts", "python.exe")
    : path.join(venvDir, "bin", "python");
}

function resolvePackRunner(slug, scriptRelPath, envOverrideName) {
  const pluginDir = path.join(REPO_ROOT, "plugins", slug);
  const scriptPath = path.join(pluginDir, scriptRelPath);
  assert.ok(fs.existsSync(scriptPath), `Missing MCP entrypoint: ${scriptPath}`);

  const envPy = process.env[envOverrideName];
  if (envPy && fs.existsSync(envPy)) {
    return {
      command: envPy,
      args: [scriptPath],
      pythonCommand: envPy,
      pythonBaseArgs: [],
      cwd: pluginDir,
      label: `env:${envOverrideName}`,
    };
  }

  const repoVenvPy = venvPythonPath(path.join(pluginDir, ".venv"));
  if (fs.existsSync(repoVenvPy)) {
    return {
      command: repoVenvPy,
      args: [scriptPath],
      pythonCommand: repoVenvPy,
      pythonBaseArgs: [],
      cwd: pluginDir,
      label: `repo:.venv`,
    };
  }

  const homeDir = process.env.USERPROFILE || process.env.HOME || os.homedir();
  const rtRoot = path.join(homeDir, ".smart-tauri-hub", "plugin-runtimes");
  const slugPrefix = `plg_${slug.replace(/-/g, "_")}_`;
  if (fs.existsSync(rtRoot)) {
    const candidates = fs
      .readdirSync(rtRoot, { withFileTypes: true })
      .filter((d) => d.isDirectory() && d.name.startsWith(slugPrefix))
      .map((d) => {
        const fullDir = path.join(rtRoot, d.name);
        const pyExe = venvPythonPath(path.join(fullDir, ".venv"));
        return {
          dir: fullDir,
          pyExe,
          mtimeMs: fs.statSync(fullDir).mtimeMs,
        };
      })
      .filter((c) => fs.existsSync(c.pyExe))
      .sort((a, b) => b.mtimeMs - a.mtimeMs);

    if (candidates.length > 0) {
      return {
        command: candidates[0].pyExe,
        args: [scriptPath],
        pythonCommand: candidates[0].pyExe,
        pythonBaseArgs: [],
        cwd: pluginDir,
        label: `installed:${path.basename(candidates[0].dir)}`,
      };
    }
  }

  return {
    command: "uv",
    args: ["run", "--frozen", "--no-sync", "--directory", pluginDir, "python", scriptPath],
    pythonCommand: "uv",
    pythonBaseArgs: ["run", "--frozen", "--no-sync", "--directory", pluginDir, "python"],
    cwd: pluginDir,
    label: "uv:frozen",
  };
}

function makeCleanPythonEnv() {
  const env = { ...process.env };
  // Deliberately strip PYTHONIOENCODING to prove Windows cp1252 stdio guards hold
  delete env.PYTHONIOENCODING;
  return env;
}

class StdioMcpClient {
  constructor(name, runner) {
    this.name = name;
    this.runner = runner;
    this.nextId = 1;
    this.pending = new Map();
    this.buffer = "";
    this.stderrChunks = [];
    this.exited = false;
    this.timings = [];

    this.proc = spawn(runner.command, runner.args, {
      cwd: runner.cwd,
      env: makeCleanPythonEnv(),
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true,
    });

    this.proc.stdout.setEncoding("utf8");
    this.proc.stdout.on("data", (chunk) => this.#onStdoutData(chunk));
    this.proc.stderr.setEncoding("utf8");
    this.proc.stderr.on("data", (chunk) => this.stderrChunks.push(chunk));
    this.proc.on("exit", (code, signal) => {
      this.exited = true;
      for (const [id, entry] of this.pending.entries()) {
        clearTimeout(entry.timer);
        this.pending.delete(id);
        entry.reject(
          new Error(
            `${this.name} exited prematurely (code=${code}, signal=${signal}) while awaiting id=${id}.\nSTDERR:\n${this.stderrChunks.join("")}`
          )
        );
      }
    });
    this.proc.on("error", (err) => {
      for (const [id, entry] of this.pending.entries()) {
        clearTimeout(entry.timer);
        this.pending.delete(id);
        entry.reject(err);
      }
    });
  }

  #onStdoutData(chunk) {
    this.buffer += chunk;
    while (true) {
      const nlIdx = this.buffer.indexOf("\n");
      if (nlIdx < 0) break;
      const line = this.buffer.slice(0, nlIdx).trim();
      this.buffer = this.buffer.slice(nlIdx + 1);
      if (!line) continue;

      let msg;
      try {
        msg = JSON.parse(line);
      } catch (err) {
        const preview = line.length > 300 ? `${line.slice(0, 150)} ... ${line.slice(-120)}` : line;
        for (const [id, entry] of this.pending.entries()) {
          clearTimeout(entry.timer);
          this.pending.delete(id);
          entry.reject(new Error(`${this.name} emitted invalid JSON line: ${err.message}\nLine: ${preview}`));
        }
        return;
      }

      if (msg && msg.id !== undefined && msg.id !== null) {
        const entry = this.pending.get(msg.id);
        if (entry) {
          clearTimeout(entry.timer);
          this.pending.delete(msg.id);
          const elapsedMs = Math.round(performance.now() - entry.startedAt);
          this.timings.push({ label: entry.label, elapsedMs });
          if (msg.error) {
            entry.reject(
              new Error(`${this.name} RPC error on ${entry.label}: ${JSON.stringify(msg.error)}`)
            );
          } else {
            entry.resolve({ elapsedMs, result: msg.result });
          }
        }
      }
    }
  }

  notify(method, params = {}) {
    if (this.exited || !this.proc.stdin.writable) return;
    this.proc.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", method, params })}\n`, "utf8");
  }

  request(method, params = {}, label = method, timeoutMs = RPC_TIMEOUT_MS) {
    if (this.exited) {
      return Promise.reject(new Error(`${this.name} already exited before ${label}`));
    }
    const id = this.nextId++;
    const startedAt = performance.now();
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(
          new Error(
            `${this.name} timed out after ${timeoutMs}ms waiting for ${label}.\nSTDERR:\n${this.stderrChunks.join("")}`
          )
        );
      }, timeoutMs);

      this.pending.set(id, { resolve, reject, timer, startedAt, label });
      const payload = JSON.stringify({ jsonrpc: "2.0", id, method, params });
      this.proc.stdin.write(`${payload}\n`, "utf8");
    });
  }

  async callTool(toolName, args, label = `${toolName}`, timeoutMs = RPC_TIMEOUT_MS) {
    const { elapsedMs, result } = await this.request(
      "tools/call",
      { name: toolName, arguments: args },
      label,
      timeoutMs
    );
    assert.ok(result && Array.isArray(result.content), `${label}: missing content array`);
    const rawText = result.content[0]?.text ?? "";
    assert.equal(
      result.isError,
      false,
      `${label} returned isError=true: ${rawText}`
    );
    let parsed;
    try {
      parsed = JSON.parse(rawText);
    } catch (err) {
      const tail = rawText.length > 200 ? rawText.slice(-200) : rawText;
      assert.fail(`${label} returned unparseable JSON (${rawText.length} chars): ${err.message}\nTail: ${tail}`);
    }
    return { elapsedMs, payload: parsed, rawText };
  }

  async close() {
    if (this.exited) return;
    const exitPromise = new Promise((resolve) => {
      this.proc.once("close", resolve);
    });
    try {
      this.proc.stdin.end();
    } catch {
      // ignore closed pipe
    }
    const timeout = setTimeout(() => {
      if (!this.exited) {
        try {
          this.proc.kill();
        } catch {
          // ignore kill race
        }
      }
    }, 1500);
    await exitPromise;
    clearTimeout(timeout);
  }
}

function runPythonInline(runner, code, args = []) {
  const res = spawnSync(runner.pythonCommand, [...runner.pythonBaseArgs, "-c", code, ...args], {
    cwd: runner.cwd,
    env: makeCleanPythonEnv(),
    encoding: "utf8",
  });
  if (res.status !== 0) {
    throw new Error(
      `Inline Python helper failed (${runner.label}): exit=${res.status}\nSTDOUT:\n${res.stdout}\nSTDERR:\n${res.stderr}`
    );
  }
}

function extractUiInvokedTools(appJsPath) {
  const src = fs.readFileSync(appJsPath, "utf8");
  const tools = new Set();
  const re = /invokeTool\(\s*["']([^"']+)["']/g;
  let match;
  while ((match = re.exec(src)) !== null) {
    tools.add(match[1]);
  }
  return Array.from(tools);
}

function assertUiContractMatchesServer(packName, appJsPath, serverToolNames) {
  const uiTools = extractUiInvokedTools(appJsPath);
  assert.ok(uiTools.length > 0, `${packName}: expected at least 1 invokeTool() call in ${appJsPath}`);
  for (const t of uiTools) {
    assert.ok(
      serverToolNames.has(t),
      `${packName} UI contract mismatch: ui/app.js invokes "${t}" which is missing from tools/list`
    );
  }
  return uiTools;
}

function removeDirRobust(dirPath) {
  if (!dirPath || !fs.existsSync(dirPath)) return;
  fs.rmSync(dirPath, { recursive: true, force: true, maxRetries: 8, retryDelay: 200 });
}

async function runNotebookAirE2E() {
  const runner = resolvePackRunner("airlock-notebook", path.join("server", "notebook_mcp.py"), "AIRLOCK_NOTEBOOK_PYTHON");
  const wsDir = fs.mkdtempSync(path.join(os.tmpdir(), "airlock-nb-e2e-"));
  let client = null;

  try {
    const pdfPath = path.join(wsDir, "dense_research_2025.pdf");
    runPythonInline(
      runner,
      `
import io, random, sys
import fitz
from PIL import Image

out_pdf = sys.argv[1]
rng = random.Random(2025)
raw = bytes(rng.randrange(0, 256) for _ in range(180 * 180 * 3))
img = Image.frombytes("RGB", (180, 180), raw)
buf = io.BytesIO()
img.save(buf, format="PNG")

doc = fitz.open()
p1 = doc.new_page(width=595, height=842)
p1.insert_text((50, 60), "BAB I Pendahuluan\\nDigital transformation strongly improves operational resilience across rural networks.")
p1.insert_image(fitz.Rect(50, 100, 510, 560), stream=buf.getvalue())
p2 = doc.new_page(width=595, height=842)
p2.insert_text((50, 60), "BAB III Metodologi\\nMethodology uses mixed-methods evaluation on N = 320 participants.")
doc.set_toc([[1, "BAB I Pendahuluan", 1], [1, "BAB III Metodologi", 2]])
doc.save(out_pdf)
doc.close()
      `,
      [pdfPath]
    );

    client = new StdioMcpClient("NotebookAir", runner);

    const init = await client.request(
      "initialize",
      { protocolVersion: "2024-11-05", capabilities: {} },
      "initialize"
    );
    assert.equal(init.result.serverInfo.name, "airlock-notebook");
    client.notify("notifications/initialized");

    const listResp = await client.request("tools/list", {}, "tools/list");
    const toolNames = new Set((listResp.result.tools || []).map((t) => t.name));
    assert.equal(toolNames.size, 8, `NotebookAir expected 8 tools, got ${toolNames.size}`);
    const uiTools = assertUiContractMatchesServer(
      "NotebookAir",
      path.join(REPO_ROOT, "plugins", "airlock-notebook", "ui", "app.js"),
      toolNames
    );

    const syncRes = await client.callTool(
      "notebook_sync",
      { workspace: wsDir, mode: "local_pdf" },
      "notebook_sync(local_pdf)"
    );
    assert.ok(syncRes.payload.indexed >= 1, "expected indexed >= 1");

    const docsRes = await client.callTool(
      "notebook_sync",
      { workspace: wsDir, mode: "list_docs" },
      "notebook_sync(list_docs)"
    );
    const docs = docsRes.payload.documents;
    assert.ok(Array.isArray(docs) && docs.length >= 1, "expected indexed document");
    const doc = docs[0];
    assert.ok(doc.id && doc.filename && doc.title && doc.citekey, "missing UI corpus row fields");
    assert.equal(doc.page_count, 2);
    assert.ok(doc.parser_tier && doc.retraction_status);

    const stateRes = await client.callTool(
      "notebook_job",
      { workspace: wsDir, action: "state" },
      "notebook_job(state)"
    );
    assert.ok(stateRes.payload.docs >= 1);
    assert.equal(typeof stateRes.payload.verified, "number");
    assert.equal(typeof stateRes.payload.unverified, "number");
    assert.equal(typeof stateRes.payload.matrix_fill_pct, "number");

    const searchRes = await client.callTool(
      "notebook_search",
      { workspace: wsDir, query: "operational resilience", scope: "local" },
      "notebook_search(local)"
    );
    assert.ok(searchRes.payload.count >= 1, "expected local FTS hit");

    const pagesRes = await client.callTool(
      "notebook_read",
      { workspace: wsDir, doc_id: doc.id, view: "pages", start_page: 1, end_page: 2 },
      "notebook_read(pages)"
    );
    assert.equal(pagesRes.payload.pages.length, 2);
    assert.ok(pagesRes.payload.pages[1].text.includes("320 participants"));

    // Omit max_chars deliberately to confirm large base64 render_page stays un-truncated
    const renderRes = await client.callTool(
      "notebook_read",
      { workspace: wsDir, doc_id: doc.id, view: "render_page", page_num: 1, dpi: 120, include_base64: true },
      "notebook_read(render_page+base64)"
    );
    assert.ok(
      typeof renderRes.payload.image_data_url === "string" &&
        renderRes.payload.image_data_url.startsWith("data:image/"),
      "expected inline image_data_url"
    );
    assert.ok(
      renderRes.payload.image_data_url.length > 12_000,
      `expected rendered page >12KB base64 to exercise cap override, got ${renderRes.payload.image_data_url.length}`
    );

    const unicodeStatement = "Transformasi digital — α = 0.05, threshold ≤ 0.90 “terbukti”.";
    const recRes = await client.callTool(
      "notebook_ledger",
      {
        workspace: wsDir,
        action: "record",
        statement: unicodeStatement,
        citekey: doc.citekey,
        doc_id: doc.id,
        page_no: 1,
        verbatim_quote: "Digital transformation strongly improves operational resilience across rural networks.",
        stance: "supports",
      },
      "notebook_ledger(record)"
    );
    assert.equal(recRes.payload.status, "verified");

    const qRes = await client.callTool(
      "notebook_ledger",
      { workspace: wsDir, action: "query", limit: 30 },
      "notebook_ledger(query)"
    );
    assert.equal(qRes.payload.claims.length, 1);
    const claim = qRes.payload.claims[0];
    assert.ok(claim.claim_id);
    assert.equal(String(claim.status).toUpperCase(), "VERIFIED");
    assert.equal(claim.statement, unicodeStatement);
    assert.equal(claim.doc_id, doc.id);
    assert.equal(claim.page_no, 1);

    await client.callTool(
      "notebook_matrix",
      { workspace: wsDir, action: "extract" },
      "notebook_matrix(extract)"
    );
    const gapsRes = await client.callTool(
      "notebook_matrix",
      { workspace: wsDir, action: "query_gaps" },
      "notebook_matrix(query_gaps)"
    );
    assert.equal(gapsRes.payload.exists, true);
    assert.ok(gapsRes.payload.rows_count >= 1);
    assert.equal(typeof gapsRes.payload.column_gaps, "object");

    return {
      runnerLabel: runner.label,
      uiToolsCount: uiTools.length,
      timings: client.timings,
    };
  } finally {
    if (client) await client.close();
    removeDirRobust(wsDir);
  }
}

async function runImageAirE2E() {
  const runner = resolvePackRunner("airlock-image", path.join("server", "image_mcp.py"), "AIRLOCK_IMAGE_PYTHON");
  const wsDir = fs.mkdtempSync(path.join(os.tmpdir(), "airlock-img-e2e-"));
  const dlDir = fs.mkdtempSync(path.join(os.tmpdir(), "airlock-img-dl-"));
  let client = null;

  try {
    const img1Path = path.join(wsDir, "scout_front.png");
    const img2Path = path.join(wsDir, "scout_angle.png");
    const stagedPng = path.join(dlDir, "gemini_staged.png");

    runPythonInline(
      runner,
      `
import random, sys
from PIL import Image, PngImagePlugin

def make_noisy_png(path, seed, size=(384, 384), software=None):
    rng = random.Random(seed)
    raw = bytes(rng.randrange(0, 256) for _ in range(size[0] * size[1] * 3))
    im = Image.frombytes("RGB", size, raw)
    info = PngImagePlugin.PngInfo()
    if software:
        info.add_text("Software", software)
    im.save(path, format="PNG", pnginfo=info)

make_noisy_png(sys.argv[1], 101)
make_noisy_png(sys.argv[2], 202)
make_noisy_png(sys.argv[3], 303, size=(256, 256), software="Google DeepMind Nano Banana 3 c2pa")
      `,
      [img1Path, img2Path, stagedPng]
    );

    client = new StdioMcpClient("ImageAir", runner);

    const init = await client.request(
      "initialize",
      { protocolVersion: "2024-11-05", capabilities: {} },
      "initialize"
    );
    assert.equal(init.result.serverInfo.name, "airlock-image");
    client.notify("notifications/initialized");

    const listResp = await client.request("tools/list", {}, "tools/list");
    const toolNames = new Set((listResp.result.tools || []).map((t) => t.name));
    assert.equal(toolNames.size, 7, `ImageAir expected 7 tools, got ${toolNames.size}`);
    const uiTools = assertUiContractMatchesServer(
      "ImageAir",
      path.join(REPO_ROOT, "plugins", "airlock-image", "ui", "app.js"),
      toolNames
    );

    // Deliberately pass `workspace` WITHOUT `library_root` to verify Host workspace injection
    const statusRes = await client.callTool(
      "image_ingest",
      { op: "status", workspace: wsDir },
      "image_ingest(status)"
    );
    assert.equal(statusRes.payload.running, false);
    assert.equal(statusRes.payload.watching_downloads, false);

    const scanRes = await client.callTool(
      "image_library",
      { op: "scan", workspace: wsDir },
      "image_library(scan)"
    );
    assert.equal(scanRes.payload.indexed_count, 2);

    const libListRes = await client.callTool(
      "image_library",
      { op: "list", workspace: wsDir },
      "image_library(list)"
    );
    assert.equal(libListRes.payload.assets.length, 2);
    const [a1, a2] = libListRes.payload.assets;
    assert.ok(a1.asset_id && a1.title && a1.format && a1.c2pa_status);

    const inspectRes = await client.callTool(
      "image_library",
      { op: "inspect", workspace: wsDir, asset_id: a1.asset_id },
      "image_library(inspect)"
    );
    assert.ok(inspectRes.payload.asset?.current_version?.sha256, "missing inspect current_version.sha256");

    // Omit max_chars deliberately to confirm large base64 preview stays un-truncated
    const previewRes = await client.callTool(
      "image_library",
      { op: "preview", workspace: wsDir, asset_id: a1.asset_id, max_px: 384, include_base64: true },
      "image_library(preview+base64)"
    );
    assert.ok(previewRes.payload.thumbnail?.format, "missing thumbnail.format");
    assert.ok(
      typeof previewRes.payload.thumbnail?.base64 === "string" &&
        previewRes.payload.thumbnail.base64.length > 12_000,
      `expected >12KB preview base64, got ${previewRes.payload.thumbnail?.base64?.length ?? 0}`
    );

    const versRes = await client.callTool(
      "image_versions",
      { op: "list", workspace: wsDir, asset_id: a1.asset_id },
      "image_versions(list)"
    );
    assert.equal(versRes.payload.versions[0]?.is_current, true);
    assert.equal(versRes.payload.versions[0]?.label, "Original");

    const bibUpsert = await client.callTool(
      "image_bible",
      {
        op: "upsert",
        workspace: wsDir,
        name: "Scout",
        kind: "character",
        locked_tokens: { face: "sharp jawline", hair: "silver bob" },
      },
      "image_bible(upsert)"
    );
    const bibleId = bibUpsert.payload.bible?.bible_id;
    assert.ok(bibleId, "missing bible_id");

    const bibList = await client.callTool(
      "image_bible",
      { op: "list", workspace: wsDir },
      "image_bible(list)"
    );
    assert.equal(bibList.payload.bibles.length, 1);

    const promptRes = await client.callTool(
      "image_prompt",
      {
        op: "craft",
        workspace: wsDir,
        target_generator: "nano-banana-3",
        job_mode: "edit",
        bible_id: bibleId,
        blocks: {
          purpose: "Hero turnaround",
          subject: "cyberpunk scout",
          change: "swap visor to amber",
          preserve: "keep face and silver hair",
        },
        set_active: true,
        auto_bind_next: true,
      },
      "image_prompt(craft)"
    );
    const crafted = promptRes.payload.prompt;
    assert.ok(crafted?.prompt_id, "missing prompt_id");
    assert.ok(crafted.compiled_text.includes("cyberpunk scout"));
    assert.ok(crafted.compiled_text.includes("swap visor to amber"));
    assert.ok(crafted.compiled_text.includes("—"), "expected em-dash UTF-8 output over stdio");

    const stageRes = await client.callTool(
      "image_ingest",
      { op: "stage_file", workspace: wsDir, path: stagedPng },
      "image_ingest(stage_file)"
    );
    assert.equal(stageRes.payload.item?.status, "bound");

    const inboxRes = await client.callTool(
      "image_ingest",
      { op: "inbox_list", workspace: wsDir },
      "image_ingest(inbox_list)"
    );
    assert.ok(inboxRes.payload.items.length >= 1, "expected auto-bound item in inbox_list");
    assert.equal(inboxRes.payload.items[0].status, "bound");
    assert.ok(typeof inboxRes.payload.items[0].staging_path === "string" && inboxRes.payload.items[0].staging_path.length > 0);

    const gridRes = await client.callTool(
      "image_contact_sheet",
      {
        op: "create_grid",
        workspace: wsDir,
        asset_ids: [a1.asset_id, a2.asset_id],
        roles: ["SUBJECT", "ANGLE"],
        grid: "2x2",
        title: "E2E Sheet",
      },
      "image_contact_sheet(create_grid)"
    );
    assert.ok(gridRes.payload.sheet_path, "missing sheet_path");
    assert.ok(gridRes.payload.asset?.asset_id, "missing sheet asset.asset_id");
    assert.ok(fs.existsSync(path.join(wsDir, gridRes.payload.sheet_path)), "contact sheet file not created");

    const mkRes = await client.callTool(
      "image_contact_sheet",
      {
        op: "add_markup",
        workspace: wsDir,
        asset_id: gridRes.payload.asset.asset_id,
        annotations: [
          { type: "circle", x: 0.5, y: 0.5, r: 0.2, label: "Fix" },
          { kind: "callout", x1: 0.1, y1: 0.1, label: "Check" },
        ],
      },
      "image_contact_sheet(add_markup)"
    );
    assert.ok(mkRes.payload.markup_path, "missing markup_path");
    assert.ok(fs.existsSync(path.join(wsDir, mkRes.payload.markup_path)), "markup file not created");

    const procRes = await client.callTool(
      "image_process",
      {
        op: "export_preset",
        workspace: wsDir,
        preset: "web-social-clean",
        asset_ids: [a1.asset_id],
        width: 256,
        height: 256,
        target_format: "PNG",
        strip_metadata: true,
      },
      "image_process(export_preset)"
    );
    const out0 = procRes.payload.outputs?.[0];
    assert.ok(out0, "missing export_preset output");
    assert.equal(out0.width, 256);
    assert.equal(out0.height, 256);
    assert.equal(out0.format, "PNG");
    assert.ok(fs.existsSync(out0.output_path), `exported file missing: ${out0.output_path}`);

    const handoffRes = await client.callTool(
      "image_versions",
      { op: "prepare_handoff", workspace: wsDir, asset_ids: [a1.asset_id], target_pack: "code" },
      "image_versions(prepare_handoff)"
    );
    assert.equal(handoffRes.payload.count, 1);
    assert.ok(fs.existsSync(handoffRes.payload.manifest_path), "handoff manifest missing");

    return {
      runnerLabel: runner.label,
      uiToolsCount: uiTools.length,
      timings: client.timings,
    };
  } finally {
    if (client) await client.close();
    removeDirRobust(wsDir);
    removeDirRobust(dlDir);
  }
}

function verifyBundledResourcesManifest() {
  const confPath = path.join(REPO_ROOT, "src-tauri", "tauri.conf.json");
  const conf = JSON.parse(fs.readFileSync(confPath, "utf8"));
  const resources = conf.bundle?.resources;
  assert.ok(resources && typeof resources === "object" && !Array.isArray(resources), "bundle.resources must be an object map");

  const forbiddenSegmentRe = /(?:^|[\\/])(\.venv|venv|__pycache__|\.pytest_cache|node_modules)(?:[\\/]|$)|\.pyc$/i;
  const entries = Object.entries(resources);
  const isStagedDirOnly =
    entries.length === 1 &&
    entries[0][0].replace(/\\/g, "/").replace(/\/+$/, "") === "target/staged-plugins" &&
    String(entries[0][1]).replace(/\\/g, "/").replace(/\/+$/, "") === "plugins";
  if (isStagedDirOnly) {
    const stagedAbs = path.resolve(REPO_ROOT, "src-tauri", entries[0][0]);
    if (fs.existsSync(stagedAbs)) {
      let verifiedFiles = 0;
      const walk = (dir) => {
        for (const dirent of fs.readdirSync(dir, { withFileTypes: true })) {
          const full = path.join(dir, dirent.name);
          const rel = path.relative(stagedAbs, full);
          assert.ok(!forbiddenSegmentRe.test(rel), `Forbidden artifact in staged plugins: ${rel}`);
          if (dirent.isDirectory()) walk(full);
          else verifiedFiles += 1;
        }
      };
      walk(stagedAbs);
      return { entries: 1, verifiedFiles };
    }
    return { entries: 1, verifiedFiles: 0 };
  }
  assert.ok(entries.length >= 20, "expected bundled plugin entries in bundle.resources");

  let verifiedFiles = 0;
  for (const [srcSpec, dstTarget] of entries) {
    assert.ok(!forbiddenSegmentRe.test(srcSpec), `Forbidden artifact in bundle.resources source: ${srcSpec}`);
    assert.ok(String(dstTarget).startsWith("plugins/"), `bundle.resources target must live under plugins/: ${dstTarget}`);

    const tauriDir = path.join(REPO_ROOT, "src-tauri");
    if (srcSpec.includes("*")) {
      const parentRel = srcSpec.slice(0, srcSpec.lastIndexOf("/"));
      const extMatch = path.basename(srcSpec).replace("*", "");
      const parentAbs = path.resolve(tauriDir, parentRel);
      assert.ok(fs.existsSync(parentAbs), `Missing resource glob parent dir: ${parentAbs}`);
      const hits = fs.readdirSync(parentAbs).filter((f) => f.endsWith(extMatch));
      assert.ok(hits.length > 0, `Glob ${srcSpec} matched 0 files`);
      verifiedFiles += hits.length;
    } else {
      const absPath = path.resolve(tauriDir, srcSpec);
      assert.ok(fs.existsSync(absPath), `Missing bundled resource source: ${srcSpec} -> ${absPath}`);
      verifiedFiles += 1;
    }
  }
  return { entries: entries.length, verifiedFiles };
}

function formatSummary(title, summary) {
  const initTime = summary.timings.find((t) => t.label === "initialize")?.elapsedMs ?? 0;
  const totalTools = summary.timings.filter((t) => t.label !== "initialize" && t.label !== "tools/list");
  const avgMs =
    totalTools.length > 0
      ? Math.round(totalTools.reduce((s, t) => s + t.elapsedMs, 0) / totalTools.length)
      : 0;
  console.log(
    `[PASS] ${title} | runtime=${summary.runnerLabel} | cold_start=${initTime}ms | ui_tools=${summary.uiToolsCount} | tool_calls=${totalTools.length} (avg=${avgMs}ms)`
  );
  for (const t of summary.timings) {
    console.log(`       - ${t.label.padEnd(36)} ${String(t.elapsedMs).padStart(5)}ms`);
  }
}

async function runMockPackE2E() {
  const packDir = path.join(REPO_ROOT, "tests", "fixtures", "mock-pack");
  const manifestPath = path.join(packDir, "plugin.json");
  const scriptPath = path.join(packDir, "server", "mock_mcp.mjs");
  const uiHtmlPath = path.join(packDir, "ui", "index.html");
  const uiAppPath = path.join(packDir, "ui", "app.js");

  assert.ok(fs.existsSync(manifestPath), "Missing mock-pack plugin.json");
  assert.ok(fs.existsSync(scriptPath), "Missing mock-pack MCP server");
  assert.ok(fs.existsSync(uiHtmlPath), "Missing mock-pack ui/index.html");

  const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
  assert.equal(manifest.compatibility?.pack_api_version, 1, "mock-pack must declare pack_api_version=1");
  const html = fs.readFileSync(uiHtmlPath, "utf8");
  assert.ok(html.includes("Content-Security-Policy"), "mock-pack ui/index.html must include CSP meta tag");

  const runner = {
    command: process.execPath,
    args: [scriptPath],
    cwd: packDir,
    label: "fixture:mock-pack",
  };
  const client = new StdioMcpClient("MockPack", runner);
  try {
    const init = await client.request(
      "initialize",
      { protocolVersion: "2024-11-05", capabilities: {} },
      "initialize"
    );
    assert.equal(init.result.serverInfo.name, "mock-pack");
    client.notify("notifications/initialized");

    const listResp = await client.request("tools/list", {}, "tools/list");
    const toolNames = new Set((listResp.result.tools || []).map((t) => t.name));
    assert.ok(toolNames.has("mock_echo"), "mock-pack must expose mock_echo");
    const uiTools = assertUiContractMatchesServer("MockPack", uiAppPath, toolNames);

    const echoRes = await client.callTool(
      "mock_echo",
      { message: "decoupled-ci-ok" },
      "mock_echo"
    );
    assert.equal(echoRes.payload.echoed, "decoupled-ci-ok");
    assert.equal(echoRes.payload.pack, "mock-pack");

    return {
      runnerLabel: runner.label,
      uiToolsCount: uiTools.length,
      timings: client.timings,
    };
  } finally {
    await client.close();
  }
}

async function main() {
  const startedAt = performance.now();
  const mockOnly = process.argv.includes("--mock-only");

  const mockSummary = await runMockPackE2E();
  formatSummary("MockPack", mockSummary);

  if (mockOnly) {
    const totalSec = ((performance.now() - startedAt) / 1000).toFixed(1);
    console.log(`\nMOCK PACK E2E CHECKS PASSED in ${totalSec}s.`);
    return;
  }

  const pkgCheck = verifyBundledResourcesManifest();
  console.log(
    `[PASS] Bundled tauri.conf.json resources | mappings=${pkgCheck.entries} | matched_sources=${pkgCheck.verifiedFiles}`
  );

  if (fs.existsSync(path.join(REPO_ROOT, "plugins", "airlock-notebook", "server", "notebook_mcp.py"))) {
    const nbSummary = await runNotebookAirE2E();
    formatSummary("NotebookAir", nbSummary);
  } else {
    console.log("[SKIP] NotebookAir decoupled from core repository");
  }

  if (fs.existsSync(path.join(REPO_ROOT, "plugins", "airlock-image", "server", "image_mcp.py"))) {
    const imgSummary = await runImageAirE2E();
    formatSummary("ImageAir", imgSummary);
  } else {
    console.log("[SKIP] ImageAir decoupled from core repository");
  }

  const declarativePacks = ["agent-reach", "scrapling", "greenci"];
  for (const packId of declarativePacks) {
    const manifestPath = path.join(REPO_ROOT, "plugins", packId, "plugin.json");
    if (fs.existsSync(manifestPath)) {
      const parsed = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
      assert.ok(parsed.id || parsed.name, `Declarative plugin '${packId}' missing id/name in plugin.json`);
      console.log(`[PASS] Declarative manifest | id=${parsed.id ?? parsed.name} | file=plugins/${packId}/plugin.json`);
    } else {
      console.log(`[SKIP] Declarative plugin '${packId}' not present in core repository`);
    }
  }

  const totalSec = ((performance.now() - startedAt) / 1000).toFixed(1);
  console.log(`\nALL PACK E2E CHECKS PASSED in ${totalSec}s.`);
}

main().catch((err) => {
  console.error("\n[FAIL] Pack E2E suite failed:\n", err);
  process.exit(1);
});
