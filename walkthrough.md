# Airlock (`tauri-mcp-hub`) — Walkthrough & Verification Guide (v0.15.5)

Panduan ringkas untuk menjalankan, memverifikasi fitur utama **Airlock v0.15.5**, dan mengecek status CI lintas platform.

---

## 1. Menjalankan Aplikasi

### Mode Desktop GUI + HTTP MCP Server
Dari root repository (`D:\tauri-mcp-hub`):

```powershell
.\run-dev.ps1
```

Saat aplikasi terbuka:
1. Server HTTP MCP aktif secara lokal (port default dikonfigurasi di bar status & **MCP Bridge** `Ctrl+1`).
2. Gunakan command bar atas atau shortcut `Ctrl+1..5` untuk berpindah antar view inti: **MCP Bridge**, **Hub & Tools**, **Live Monitor**, **Diff & Audit**, dan **Task Automations**, serta **CodeAir** / app pack di sidebar kiri.

### Mode Headless, `--stdio`, dan WebMCP Benchmark CLI
- **Stdio Bridge** (otomatis proxy ke GUI aktif atau fallback embedded):
  ```powershell
  tauri-mcp-hub.exe --stdio
  ```
- **Headless Daemon** (`airlock-headless` Linux/CLI):
  ```bash
  airlock-headless --port 4000 --guardrail autonomous --workspace @repo=/path/to/repo
  ```
- **Benchmark Runner CLI**:
  ```powershell
  tauri-mcp-hub.exe --benchmark-webmcp --json
  ```

---

## 2. Checklist Uji Fitur Utama

1. **MCP Bridge & OAuth Scope Policy (`Ctrl+1`)**
   - Salin endpoint `/mcp/<token>` atau buka **Client Presets** untuk konfigurasi Claude Desktop, Cursor, VS Code, Gemini CLI/Web, Antigravity, dll.
   - Setelah client OAuth terdaftar, klik **Policy** pada baris client untuk membatasi `Force Read-Only`, `Allowed Workspaces`, `Tool Allowlist`, atau `Tool Denylist` (`update_oauth_client_policy`), atau **Revoke** untuk mencabut token.
   - Uji endpoint lokal lewat PowerShell:
     ```powershell
     Invoke-RestMethod "http://127.0.0.1:9494/health"
     ```
2. **Hub & Tools: Built-in Tools, Downstream MCP, Plugins & Skills (`Ctrl+2`)**
   - Gunakan **Tool Simulator** dan **WebMCP Benchmark Runner** di subtab Downstream & Simulator, atau jelajahi katalog dinamis di **Built-in Tools**.
   - Pada subtab **Installed Plugins**:
     - Klik **+ Install Plugin** -> tahap Preview Step 2 menampilkan **Security Review Gate** (`security_scan`), checkbox **Selective Install** untuk skill/MCP, serta gate konfirmasi/override sebelum `Trust & Install`.
     - Klik **Plugin Doctor** untuk memeriksa hash drift manifest, binary `PATH`, missing secrets, tabrakan nama/namespace, dan security re-scan; klik **Security Scan** untuk memindai seluruh plugin + skills + staged drafts; klik menu `⋯` -> **Check Updates** pada plugin Git.
   - Pada subtab **Skills Catalog**:
     - Filter berdasarkan scope (`Workspace` / `Plugin` / `Global`), klik **Inspect SKILL.md**, dan tinjau bagian **Staged Skill Drafts** (bila ada kandidat dari memory) untuk **Approve (Workspace)**, **Approve (Global)**, atau **Reject**.
3. **Live Monitor (`Ctrl+3`)**
   - Inspeksi payload JSON-RPC HTTP secara real-time, pantau **Background Command Jobs** (live log modal + `get_background_job_logs_delta`), dan hentikan server **LSP** on-demand per bahasa/workspace.
4. **Diff & Audit (`Ctrl+4`)**
   - Tinjau jejak audit per workspace/pack, buat/pulihkan **Restore Points**, dan lakukan revert perubahan file atau turn-group dengan verifikasi konflik SHA-256.
5. **Task Automations (`Ctrl+5`)**
   - Cek strip **Antigravity CLI status** di bagian atas untuk memverifikasi deteksi `agy` (`get_agy_status`) dan klik **Register Airlock MCP** bila belum terdaftar (`register_airlock_mcp_in_agy`).
   - Buat automation cron/interval/webhook (0-token shell/MCP atau `preflight_then_agent` -> `agy -p`), lalu jalankan manual (`Run Now`) dan inspeksi output pada pane **Run History & Output**.
6. **Domain Packs (`CodeAir` + Pack Micro-UIs)**
   - Buka **CodeAir** untuk mengelola workspace code, simbol AST/LSP, jobs, checkpoints, dan **Cross-Pack Handoff**.
   - Untuk `airlock-notebook` (**NotebookAir**) atau `airlock-image` (**ImageAir**), setup runtime `uv` terisolasi lalu buka UI sandboxed dari section **Apps** di sidebar kiri.

---

## 3. Verifikasi Otomatis & CI Pipeline

Untuk menghindari beban kompilasi Rust berulang pada perangkat ringan, jalankan verifikasi frontend ringan secara lokal dan andalkan GitHub Actions (`gh run watch`) untuk suite penuh Rust + Python + Linux headless:

```powershell
# Lokal (cepat)
npm run typecheck
npm run build
npx vitest run src/__tests__/plugin-security.test.ts src/__tests__/wave2-rewired.test.ts

# Pantau seluruh 6 job CI setelah push
gh run watch --exit-status
```

Job aktif di [`.github/workflows/ci.yml`](.github/workflows/ci.yml):
1. `Frontend (Typecheck, Vitest, Build)`
2. `Rust Backend (Check, Test, Clippy)` (`windows-latest`, termasuk `--features semantic-ast,tier3-all` & `clippy -D warnings`)
3. `Agent Reach Plugin (Python Unit Tests)`
4. `Airlock Notebook Plugin (Python Unit Tests)`
5. `Airlock Image Plugin (Python Unit Tests)`
6. `Airlock Headless (Linux x86_64 Build & Artifact)`
