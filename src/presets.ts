import type { DashboardSnapshot } from "./types";

export type PresetCategory = "web" | "ide" | "cli";

export const PRESET_CATEGORY_LABELS: Record<PresetCategory, string> = {
  web: "Web / Remote OAuth",
  ide: "IDE & Desktop (JSON)",
  cli: "Local Bridge (CLI / ACP)",
};

export type PresetBadgeTone = "ok" | "info" | "warn" | "muted";

export interface PresetCopyItem {
  id: string;
  label: string;
  description: string;
  badge?: string;
  badgeTone?: PresetBadgeTone;
  copyValue: string;
  displayValue?: string;
  advanced?: boolean;
  sensitive?: boolean;
}

export interface McpPresetOption {
  id: string;
  label: string;
  shortLabel: string;
  category: PresetCategory;
  kind: "multi-url" | "json";
  supportsTunnel: boolean;
  geminiEcosystem?: boolean;
}

export interface GeneratedPreset {
  id: string;
  kind: "multi-url" | "json";
  supportsTunnel: boolean;
  requiresTunnel: boolean;
  tunnelMissing: boolean;
  warning?: string;
  setupHint: string;
  items: PresetCopyItem[];
  title: string;
  filename: string;
  instructions: string;
  content: string;
}

export const MCP_CLIENT_PRESETS: McpPresetOption[] = [
  {
    id: "gemini-web",
    label: "Gemini Web (Remote OAuth / URL)",
    shortLabel: "Gemini Web",
    category: "web",
    kind: "multi-url",
    supportsTunnel: false,
    geminiEcosystem: true,
  },
  {
    id: "chatgpt-dots",
    label: "ChatGPT Web & Dots (Remote OAuth / Custom MCP)",
    shortLabel: "ChatGPT & Dots",
    category: "web",
    kind: "multi-url",
    supportsTunnel: false,
  },
  {
    id: "cursor",
    label: "Cursor (.cursor/mcp.json)",
    shortLabel: "Cursor",
    category: "ide",
    kind: "json",
    supportsTunnel: true,
  },
  {
    id: "vscode",
    label: "VS Code Copilot (.vscode/mcp.json)",
    shortLabel: "VS Code Copilot",
    category: "ide",
    kind: "json",
    supportsTunnel: true,
  },
  {
    id: "claude-desktop",
    label: "Claude Desktop (mcpServers HTTP)",
    shortLabel: "Claude Desktop",
    category: "ide",
    kind: "json",
    supportsTunnel: true,
  },
  {
    id: "antigravity",
    label: "Antigravity (agy CLI & Desktop — ~/.gemini/config/mcp_config.json)",
    shortLabel: "Antigravity (agy)",
    category: "ide",
    kind: "json",
    supportsTunnel: true,
    geminiEcosystem: true,
  },
  {
    id: "windsurf",
    label: "Windsurf (mcp_config.json)",
    shortLabel: "Windsurf",
    category: "ide",
    kind: "json",
    supportsTunnel: true,
  },
  {
    id: "gemini-cli",
    label: "Gemini CLI (Legacy / Enterprise — ~/.gemini/settings.json)",
    shortLabel: "Gemini CLI (Legacy)",
    category: "ide",
    kind: "json",
    supportsTunnel: true,
  },
  {
    id: "acp-zed",
    label: "Zed / JetBrains (ACP Agent --acp)",
    shortLabel: "Zed / JetBrains ACP",
    category: "cli",
    kind: "json",
    supportsTunnel: false,
  },
  {
    id: "stdio-cli",
    label: "Local CLI Stdio Bridge (Claude / Cursor / Antigravity)",
    shortLabel: "Local Stdio CLI",
    category: "cli",
    kind: "json",
    supportsTunnel: false,
  },
];

export function getVisibleClientPresets(fullMode: boolean): McpPresetOption[] {
  if (fullMode) return MCP_CLIENT_PRESETS;
  return MCP_CLIENT_PRESETS.filter((p) => p.geminiEcosystem === true);
}

export function buildAntigravityCliCommand(
  snap: DashboardSnapshot,
  useTunnel = false
): string {
  const localBase = `http://127.0.0.1:${snap.server_port}`;
  const tunnelBase = snap.tunnel_url ? snap.tunnel_url.replace(/\/+$/, "") : "";
  const activeBase = useTunnel && tunnelBase ? tunnelBase : localBase;
  return `agy mcp add airlock ${activeBase}/mcp --header "Authorization: Bearer ${snap.auth_token}"`;
}

function maskSecret(token: string): string {
  if (!token) return "---";
  if (token.length <= 6) return "••••••";
  return `${"•".repeat(12)}${token.slice(-4)}`;
}

function buildJsonPreset(
  id: string,
  supportsTunnel: boolean,
  title: string,
  filename: string,
  instructions: string,
  payload: Record<string, unknown>
): GeneratedPreset {
  const content = JSON.stringify(payload, null, 2);
  return {
    id,
    kind: "json",
    supportsTunnel,
    requiresTunnel: false,
    tunnelMissing: false,
    setupHint: instructions,
    items: [
      {
        id: "json-config",
        label: title,
        description: filename,
        copyValue: content,
      },
    ],
    title,
    filename,
    instructions,
    content,
  };
}

export function generateClientPreset(
  presetId: string,
  snap: DashboardSnapshot,
  usePublicTunnel: boolean
): GeneratedPreset {
  const localBase = `http://127.0.0.1:${snap.server_port}`;
  const tunnelBase = snap.tunnel_url ? snap.tunnel_url.replace(/\/+$/, "") : null;
  const activeBase = usePublicTunnel && tunnelBase ? tunnelBase : localBase;

  if (presetId === "acp-zed") {
    return buildJsonPreset(
      presetId,
      false,
      "Zed / JetBrains — Agent Client Protocol (--acp)",
      "~/.config/zed/settings.json / ACP Agent Config",
      "Sesuaikan path 'command' ke binary tauri-mcp-hub.exe Anda. Mode --acp menjalankan Airlock Local Agent langsung di IDE dengan streaming session/update dan bridge HITL session/request_permission.",
      {
        agent_servers: {
          Airlock: {
            command: "D:\\tauri-mcp-hub\\src-tauri\\target\\release\\tauri-mcp-hub.exe",
            args: ["--acp"],
          },
        },
      }
    );
  }

  if (presetId === "stdio-cli") {
    return buildJsonPreset(
      presetId,
      false,
      "Local CLI Stdio Bridge Config",
      "claude_desktop_config.json / mcp_config.json",
      "Sesuaikan path 'command' ke lokasi tauri-mcp-hub.exe Anda. Mode --stdio otomatis mem-proxy ke Airlock GUI yang aktif, atau fallback embedded bila GUI tertutup.",
      {
        mcpServers: {
          airlock: {
            command: "D:\\tauri-mcp-hub\\src-tauri\\target\\release\\tauri-mcp-hub.exe",
            args: ["--stdio"],
          },
        },
      }
    );
  }

  if (presetId === "gemini-web") {
    const remoteBase = tunnelBase ?? "https://<TUNNEL-BELUM-AKTIF>";
    const isQuickTunnel = Boolean(
      tunnelBase && /\.trycloudflare\.com(?:\/|$)/i.test(tunnelBase)
    );
    const singleCompactUrl = `${remoteBase}/mcp?profile=compact`;
    const taskCompactUrl = `${remoteBase}/mcp?profile=compact&mode=task`;
    const chatCompactUrl = `${remoteBase}/mcp?profile=compact&mode=chat`;
    const oauthFullUrl = `${remoteBase}/mcp?profile=full`;
    const pathTokenCompactUrl = `${remoteBase}/mcp/${snap.auth_token}?profile=compact`;
    const taskAuditUrl = `${remoteBase}/mcp?profile=compact&mode=task&surface=audit`;
    const taskCoreUrl = `${remoteBase}/mcp?profile=compact&mode=task&surface=core`;
    const taskCodePackUrl = `${remoteBase}/mcp?profile=compact&mode=task&pack=code`;
    const taskNotebookPackUrl = `${remoteBase}/mcp?profile=compact&mode=task&pack=notebook`;
    const taskImagePackUrl = `${remoteBase}/mcp?profile=compact&mode=task&pack=image`;
    const maskedToken = maskSecret(snap.auth_token);

    const warning = !tunnelBase
      ? "Remote Tunnel belum aktif. Aktifkan Tailscale Funnel atau Cloudflare Named Tunnel terlebih dahulu untuk mendapatkan URL HTTPS permanen."
      : isQuickTunnel
        ? "Anda sedang memakai Cloudflare Quick Tunnel (*.trycloudflare.com). URL akan berubah setiap restart — gunakan Tailscale Funnel atau Cloudflare Named Tunnel untuk konektor permanen."
        : undefined;

    return {
      id: "gemini-web",
      kind: "multi-url",
      supportsTunnel: false,
      requiresTunnel: true,
      tunnelMissing: !tunnelBase,
      warning,
      setupHint:
        "Pasang 1 URL di gemini.google.com/customize/connectors -> App actions -> Always allow. Untuk Task Mode unattended, aktifkan Expose Skills, Guardrail Autonomous, dan Command Policy Strict Allowlist.",
      title: "Gemini Web — Custom MCP Connector (Dual-Mode)",
      filename: "Gemini Web Connected Apps (Tailscale Funnel)",
      instructions: tunnelBase
        ? "Rekomendasi Tailscale Funnel: pasang 1 URL permanen (?profile=compact) dan atur App actions -> Always allow di gemini.google.com/customize/connectors, lalu ubah Chat/Task langsung dari dropdown Airlock UI — ATAU daftarkan URL khusus &mode=task / &mode=chat secara terpisah. Untuk Task Mode unattended, aktifkan Expose Skills, Guardrail Autonomous, dan Command Policy Strict Allowlist."
        : "Aktifkan Remote Tunnel (Tailscale Funnel atau Cloudflare) terlebih dahulu untuk mendapatkan URL HTTPS permanen.",
      items: [
        {
          id: "single-compact",
          label: "Single Permanent Connector",
          description:
            "Mengikuti switch UI Chat/Task Airlock secara dinamis (terbaik untuk Tailscale Funnel).",
          badge: "Recommended",
          badgeTone: "ok",
          copyValue: singleCompactUrl,
        },
        {
          id: "task-compact",
          label: "Dedicated Task Mode",
          description: "Autonomous Milestone (30 calls / 10k floor, Auto-SSE) untuk task panjang.",
          badge: "Task",
          badgeTone: "info",
          copyValue: taskCompactUrl,
        },
        {
          id: "chat-compact",
          label: "Dedicated Chat Mode",
          description: "Multi-turn self-pacing untuk sesi chat interaktif.",
          badge: "Chat",
          badgeTone: "muted",
          copyValue: chatCompactUrl,
        },
        {
          id: "oauth-full",
          label: "Full Profile (OAuth 2.1)",
          description: "Semua tool granular diekspos langsung tanpa pemadatan profil.",
          badge: "Full",
          badgeTone: "muted",
          copyValue: oauthFullUrl,
          advanced: true,
        },
        {
          id: "task-audit",
          label: "Task Mode — Audit Surface",
          description: "Built-ins dan downstream read-only untuk audit aman.",
          badge: "Read-Only",
          badgeTone: "info",
          copyValue: taskAuditUrl,
          advanced: true,
        },
        {
          id: "task-core",
          label: "Task Mode — Core Surface",
          description: "Built-ins Airlock saja tanpa konteks downstream MCP tambahan.",
          badge: "Core",
          badgeTone: "muted",
          copyValue: taskCoreUrl,
          advanced: true,
        },
        {
          id: "task-code-pack",
          label: "Task Mode — Code Pack",
          description: "Domain pack coding & engineering untuk repositori aktif.",
          badge: "Pack",
          badgeTone: "info",
          copyValue: taskCodePackUrl,
          advanced: true,
        },
        {
          id: "task-notebook-pack",
          label: "Task Mode — NotebookAir Pack",
          description: "Domain pack NotebookAir untuk riset akademik & skripsi.",
          badge: "Pack",
          badgeTone: "info",
          copyValue: taskNotebookPackUrl,
          advanced: true,
        },
        {
          id: "task-image-pack",
          label: "Task Mode — ImageAir Pack",
          description: "Domain pack ImageAir untuk aset visual, character bible & prompt studio.",
          badge: "Pack",
          badgeTone: "info",
          copyValue: taskImagePackUrl,
          advanced: true,
        },
        {
          id: "path-token",
          label: "Bearer Path Token (Non-OAuth)",
          description: "Alternatif tanpa OAuth dengan token disematkan di path URL.",
          badge: "Token",
          badgeTone: "warn",
          copyValue: pathTokenCompactUrl,
          displayValue: `${remoteBase}/mcp/${maskedToken}?profile=compact`,
          advanced: true,
          sensitive: true,
        },
        {
          id: "bearer-header",
          label: "Authorization Header (Opsional)",
          description: "Header Bearer manual untuk klien HTTP kustom.",
          badge: "Header",
          badgeTone: "warn",
          copyValue: `Authorization: Bearer ${snap.auth_token}`,
          displayValue: `Authorization: Bearer ${maskedToken}`,
          advanced: true,
          sensitive: true,
        },
      ],
      content: [
        `# 1. Single Permanent Connector (Mengikuti switch UI Chat/Task Airlock — Direkomendasikan untuk Tailscale Funnel):`,
        singleCompactUrl,
        ``,
        `# 2. Dedicated Gemini Task Mode Connector (Autonomous Milestone, 30 calls / 10k floor, Auto-SSE):`,
        taskCompactUrl,
        ``,
        `# 3. Dedicated Gemini Chat Mode Connector (Multi-Turn Self-Pacing):`,
        chatCompactUrl,
        ``,
        `# 4. Alternatif OAuth 2.1 — Full Profile (Semua Tool Granular):`,
        oauthFullUrl,
        ``,
        `# 5. Alternatif Bearer Token di Path URL (Non-OAuth, Compact):`,
        pathTokenCompactUrl,
        ``,
        `# 6. Dedicated Task Mode — Audit Surface (Read-Only Built-ins & Read-Only Downstream):`,
        taskAuditUrl,
        ``,
        `# 7. Dedicated Task Mode — Core Surface (Built-ins Only, Zero Downstream Context Bloat):`,
        taskCoreUrl,
        ``,
        `# 8. Dedicated Task Mode — Code Pack (Domain Coding & Engineering):`,
        taskCodePackUrl,
        ``,
        `# 9. Dedicated Task Mode — NotebookAir Pack (Academic Research & Skripsi):`,
        taskNotebookPackUrl,
        ``,
        `# 10. Dedicated Task Mode — ImageAir Pack (Visual Asset & Multi-Generator Prompt Studio):`,
        taskImagePackUrl,
        ``,
        `# Bearer Header (opsional):`,
        `Authorization: Bearer ${snap.auth_token}`,
      ].join("\n"),
    };
  }

  if (presetId === "chatgpt-dots") {
    const remoteBase = tunnelBase ?? "https://<TUNNEL-BELUM-AKTIF>";
    const isQuickTunnel = Boolean(
      tunnelBase && /\.trycloudflare\.com(?:\/|$)/i.test(tunnelBase)
    );
    const compactUrl = `${remoteBase}/mcp?profile=compact`;
    const efficiencyUrl = `${remoteBase}/mcp?profile=compact&mode=efficiency`;
    const accuracyUrl = `${remoteBase}/mcp?profile=compact&mode=accuracy`;
    const hardcoreUrl = `${remoteBase}/mcp?profile=compact&mode=hardcore`;
    const fullUrl = `${remoteBase}/mcp?profile=full`;
    const notebookPackUrl = `${remoteBase}/mcp?profile=compact&mode=task&pack=notebook`;
    const imagePackUrl = `${remoteBase}/mcp?profile=compact&mode=task&pack=image`;

    const warning = !tunnelBase
      ? "Remote Tunnel belum aktif. Aktifkan Cloudflare Named Tunnel (TUNNEL_TOKEN) atau Tailscale Funnel terlebih dahulu untuk URL HTTPS permanen."
      : isQuickTunnel
        ? "PERINGATAN: Anda sedang memakai Cloudflare Quick Tunnel (*.trycloudflare.com). Hostname-nya berubah tiap restart, dibatasi 200 in-flight requests, dan kurang stabil untuk SSE. Gunakan Cloudflare Named Tunnel (TUNNEL_TOKEN) atau Tailscale Funnel."
        : undefined;

    const instructions = !tunnelBase
      ? "Aktifkan Remote Tunnel permanen terlebih dahulu (direkomendasikan Cloudflare Named Tunnel via TUNNEL_TOKEN atau Tailscale Funnel) untuk mendapatkan URL HTTPS stabil bagi ChatGPT Web & Dots."
      : isQuickTunnel
        ? "PERINGATAN: Anda sedang memakai Cloudflare Quick Tunnel (*.trycloudflare.com). Hostname-nya berubah tiap restart, dibatasi 200 in-flight requests, dan kurang stabil untuk SSE. Untuk koneksi permanen ChatGPT Web & Dots, beralih ke Cloudflare Named Tunnel (TUNNEL_TOKEN) atau Tailscale Funnel. Di chatgpt.com/plugins -> Add custom MCP server -> Connection: Server URL -> pilih OAuth -> klik Approve & Trust di popup AirLock."
        : "Buka chatgpt.com/plugins -> klik '+' -> Add custom MCP server -> Connection: Server URL -> tempel URL OAuth di bawah -> pilih autentikasi OAuth (DCR + PKCE S256) -> klik Approve & Trust di popup AirLock -> Create as a plugin & Install. Plugin aktif otomatis dibagikan ke ChatGPT Web & Dots.";

    return {
      id: "chatgpt-dots",
      kind: "multi-url",
      supportsTunnel: false,
      requiresTunnel: true,
      tunnelMissing: !tunnelBase,
      warning,
      setupHint:
        "Di chatgpt.com/plugins -> Add custom MCP server -> Connection: Server URL -> tempel URL -> pilih Authentication: OAuth (DCR + PKCE S256) -> Approve & Trust di popup AirLock.",
      title: "ChatGPT Web & Dots — Custom MCP Plugin (OAuth 2.1)",
      filename: "chatgpt.com/plugins (Jalur 1 — Remote OAuth)",
      instructions,
      items: [
        {
          id: "dynamic-compact",
          label: "Dynamic Compact Profile",
          description: "Mengikuti dropdown Mode di UI AirLock secara otomatis (OAuth 2.1).",
          badge: "Recommended",
          badgeTone: "ok",
          copyValue: compactUrl,
        },
        {
          id: "efficiency",
          label: "Efficiency Mode",
          description: "Hemat token untuk tugas rutin dan iterasi cepat.",
          badge: "Efficiency",
          badgeTone: "info",
          copyValue: efficiencyUrl,
        },
        {
          id: "accuracy",
          label: "Accuracy Mode",
          description: "Zero-assumption, wajib verifikasi LSP dan test.",
          badge: "Accuracy",
          badgeTone: "info",
          copyValue: accuracyUrl,
        },
        {
          id: "hardcore",
          label: "Hardcore Mode",
          description: "Arsitektural & multi-file dengan circuit-breaker dan hostile review.",
          badge: "Hardcore",
          badgeTone: "warn",
          copyValue: hardcoreUrl,
        },
        {
          id: "full",
          label: "Full Profile (OAuth 2.1)",
          description: "Semua tool granular diekspos langsung tanpa pemadatan profil.",
          badge: "Full",
          badgeTone: "muted",
          copyValue: fullUrl,
          advanced: true,
        },
        {
          id: "notebook-pack",
          label: "NotebookAir Pack",
          description: "Domain pack NotebookAir untuk riset akademik & skripsi.",
          badge: "Pack",
          badgeTone: "info",
          copyValue: notebookPackUrl,
          advanced: true,
        },
        {
          id: "image-pack",
          label: "ImageAir Pack",
          description: "Domain pack ImageAir untuk aset visual, character bible & prompt studio.",
          badge: "Pack",
          badgeTone: "info",
          copyValue: imagePackUrl,
          advanced: true,
        },
      ],
      content: [
        `# 1. Recommended — Dynamic Compact Profile (Mengikuti dropdown Mode UI AirLock):`,
        compactUrl,
        ``,
        `# 2. Dedicated Efficiency Mode (Hemat token, tugas rutin cepat):`,
        efficiencyUrl,
        ``,
        `# 3. Dedicated Accuracy Mode (Zero-assumption, wajib verifikasi LSP/test):`,
        accuracyUrl,
        ``,
        `# 4. Dedicated Hardcore Mode (Arsitektural/multi-file, circuit-breaker + hostile review):`,
        hardcoreUrl,
        ``,
        `# 5. Full Profile (Semua Tool Granular):`,
        fullUrl,
        ``,
        `# 6. Dedicated NotebookAir Pack (Academic Research & Skripsi):`,
        notebookPackUrl,
        ``,
        `# 7. Dedicated ImageAir Pack (Visual Asset & Multi-Generator Prompt Studio):`,
        imagePackUrl,
        ``,
        `# Catatan Penting ChatGPT Web & Dots:`,
        `# - Pilih Authentication: OAuth (ChatGPT Web tidak mendukung static Bearer token pada Custom MCP Server).`,
        `# - Redirect URI ChatGPT & RFC 9207 iss + RFC 8707 resource sudah didukung penuh oleh AirLock.`,
        `# - Untuk Dots always-on 24/7, gunakan Cloudflare Named Tunnel atau Tailscale Funnel (bukan Quick Tunnel).`,
      ].join("\n"),
    };
  }

  if (presetId === "vscode") {
    return buildJsonPreset(
      presetId,
      true,
      "VS Code Copilot MCP Config",
      ".vscode/mcp.json",
      "Simpan ke .vscode/mcp.json di proyek Anda atau User mcp.json.",
      {
        servers: {
          airlock: {
            type: "http",
            url: `${activeBase}/mcp`,
            headers: {
              Authorization: `Bearer ${snap.auth_token}`,
            },
          },
        },
      }
    );
  }

  if (presetId === "gemini-cli") {
    return buildJsonPreset(
      presetId,
      true,
      "Gemini CLI MCP Config",
      "~/.gemini/settings.json",
      "Gabungkan blok mcpServers ini ke ~/.gemini/settings.json.",
      {
        mcpServers: {
          airlock: {
            httpUrl: `${activeBase}/mcp`,
            headers: {
              Authorization: `Bearer ${snap.auth_token}`,
            },
          },
        },
      }
    );
  }

  const labelMap: Record<string, { title: string; filename: string; instructions: string }> = {
    "claude-desktop": {
      title: "Claude Desktop MCP Config",
      filename: "claude_desktop_config.json",
      instructions:
        "Buka Settings -> Developer -> Edit Config di Claude Desktop, lalu tambahkan blok mcpServers ini.",
    },
    cursor: {
      title: "Cursor MCP Config",
      filename: ".cursor/mcp.json",
      instructions: "Simpan ke .cursor/mcp.json (workspace) atau ~/.cursor/mcp.json (global).",
    },
    windsurf: {
      title: "Windsurf MCP Config",
      filename: "~/.codeium/windsurf/mcp_config.json",
      instructions: "Tempelkan ke mcp_config.json di Windsurf MCP settings.",
    },
    antigravity: {
      title: "Antigravity (agy CLI & Desktop) MCP Config",
      filename: "~/.gemini/config/mcp_config.json",
      instructions:
        "Antigravity Desktop dan Antigravity CLI (agy) berbagi ~/.gemini/config/mcp_config.json, atau jalankan perintah `agy mcp add` langsung dari terminal.",
    },
  };

  const meta = labelMap[presetId] ?? {
    title: "MCP Client Config",
    filename: "mcp.json",
    instructions: "Tempelkan ke file konfigurasi klien MCP Anda.",
  };

  return buildJsonPreset(
    presetId,
    true,
    meta.title,
    meta.filename,
    meta.instructions,
    {
      mcpServers: {
        airlock: {
          url: `${activeBase}/mcp`,
          headers: {
            Authorization: `Bearer ${snap.auth_token}`,
          },
        },
      },
    }
  );
}
