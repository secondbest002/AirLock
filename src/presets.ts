import type { DashboardSnapshot } from "./types";

export interface McpPresetOption {
  id: string;
  label: string;
}

export interface GeneratedPreset {
  title: string;
  filename: string;
  instructions: string;
  content: string;
}

export const MCP_CLIENT_PRESETS: McpPresetOption[] = [
  { id: "acp-zed", label: "Zed / JetBrains (ACP Agent --acp)" },
  { id: "gemini-web", label: "Gemini Web (Remote OAuth / URL)" },
  { id: "chatgpt-dots", label: "ChatGPT Web & Dots (Remote OAuth / Custom MCP)" },
  { id: "stdio-cli", label: "Local CLI Stdio Bridge (Claude / Cursor / Antigravity)" },
  { id: "claude-desktop", label: "Claude Desktop (mcpServers HTTP)" },
  { id: "cursor", label: "Cursor (.cursor/mcp.json)" },
  { id: "vscode", label: "VS Code Copilot (.vscode/mcp.json)" },
  { id: "windsurf", label: "Windsurf (mcp_config.json)" },
  { id: "gemini-cli", label: "Gemini CLI (~/.gemini/settings.json)" },
  { id: "antigravity", label: "Antigravity (mcp_config.json)" },
];

export function generateClientPreset(
  presetId: string,
  snap: DashboardSnapshot,
  usePublicTunnel: boolean
): GeneratedPreset {
  const localBase = `http://127.0.0.1:${snap.server_port}`;
  const tunnelBase = snap.tunnel_url ? snap.tunnel_url.replace(/\/+$/, "") : null;
  const activeBase = usePublicTunnel && tunnelBase ? tunnelBase : localBase;

  if (presetId === "acp-zed") {
    const payload = {
      agent_servers: {
        Airlock: {
          command: "D:\\tauri-mcp-hub\\src-tauri\\target\\release\\tauri-mcp-hub.exe",
          args: ["--acp"],
        },
      },
    };
    return {
      title: "Zed / JetBrains — Agent Client Protocol (--acp)",
      filename: "~/.config/zed/settings.json / ACP Agent Config",
      instructions:
        "Sesuaikan path 'command' ke binary tauri-mcp-hub.exe Anda. Mode --acp menjalankan Airlock Local Agent langsung di IDE dengan streaming session/update dan bridge HITL session/request_permission.",
      content: JSON.stringify(payload, null, 2),
    };
  }

  if (presetId === "stdio-cli") {
    const payload = {
      mcpServers: {
        airlock: {
          command: "D:\\tauri-mcp-hub\\src-tauri\\target\\release\\tauri-mcp-hub.exe",
          args: ["--stdio"],
        },
      },
    };
    return {
      title: "Local CLI Stdio Bridge Config",
      filename: "claude_desktop_config.json / mcp_config.json",
      instructions:
        "Sesuaikan path 'command' ke lokasi tauri-mcp-hub.exe Anda. Mode --stdio otomatis mem-proxy ke Airlock GUI yang aktif, atau fallback embedded bila GUI tertutup.",
      content: JSON.stringify(payload, null, 2),
    };
  }

  if (presetId === "gemini-web") {
    const remoteBase = tunnelBase ?? "https://<TUNNEL-BELUM-AKTIF>";
    const singleCompactUrl = `${remoteBase}/mcp?profile=compact`;
    const taskCompactUrl = `${remoteBase}/mcp?profile=compact&mode=task`;
    const chatCompactUrl = `${remoteBase}/mcp?profile=compact&mode=chat`;
    const oauthFullUrl = `${remoteBase}/mcp?profile=full`;
    const pathTokenCompactUrl = `${remoteBase}/mcp/${snap.auth_token}?profile=compact`;
    const taskAuditUrl = `${remoteBase}/mcp?profile=compact&mode=task&surface=audit`;
    const taskCoreUrl = `${remoteBase}/mcp?profile=compact&mode=task&surface=core`;
    const taskCodePackUrl = `${remoteBase}/mcp?profile=compact&mode=task&pack=code`;
    const taskNotebookPackUrl = `${remoteBase}/mcp?profile=compact&mode=task&pack=notebook`;
    return {
      title: "Gemini Web — Custom MCP Connector (Dual-Mode)",
      filename: "Gemini Web Connected Apps (Tailscale Funnel)",
      instructions: tunnelBase
        ? "Rekomendasi Tailscale Funnel: pasang 1 URL permanen (?profile=compact) dan atur App actions -> Always allow di gemini.google.com/customize/connectors, lalu ubah Chat/Task langsung dari dropdown Airlock UI — ATAU daftarkan URL khusus &mode=task / &mode=chat secara terpisah. Untuk Task Mode unattended, aktifkan Expose Skills, Guardrail Autonomous, dan Command Policy Strict Allowlist."
        : "Aktifkan Remote Tunnel (Tailscale Funnel atau Cloudflare) terlebih dahulu untuk mendapatkan URL HTTPS permanen.",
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

    const instructions = !tunnelBase
      ? "Aktifkan Remote Tunnel permanen terlebih dahulu (direkomendasikan Cloudflare Named Tunnel via TUNNEL_TOKEN atau Tailscale Funnel) untuk mendapatkan URL HTTPS stabil bagi ChatGPT Web & Dots."
      : isQuickTunnel
        ? "PERINGATAN: Anda sedang memakai Cloudflare Quick Tunnel (*.trycloudflare.com). Hostname-nya berubah tiap restart, dibatasi 200 in-flight requests, dan kurang stabil untuk SSE. Untuk koneksi permanen ChatGPT Web & Dots, beralih ke Cloudflare Named Tunnel (TUNNEL_TOKEN) atau Tailscale Funnel. Di chatgpt.com/plugins -> Add custom MCP server -> Connection: Server URL -> pilih OAuth -> klik Approve & Trust di popup AirLock."
        : "Buka chatgpt.com/plugins -> klik '+' -> Add custom MCP server -> Connection: Server URL -> tempel URL OAuth di bawah -> pilih autentikasi OAuth (DCR + PKCE S256) -> klik Approve & Trust di popup AirLock -> Create as a plugin & Install. Plugin aktif otomatis dibagikan ke ChatGPT Web & Dots.";

    return {
      title: "ChatGPT Web & Dots — Custom MCP Plugin (OAuth 2.1)",
      filename: "chatgpt.com/plugins (Jalur 1 — Remote OAuth)",
      instructions,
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
        `# Catatan Penting ChatGPT Web & Dots:`,
        `# - Pilih Authentication: OAuth (ChatGPT Web tidak mendukung static Bearer token pada Custom MCP Server).`,
        `# - Redirect URI ChatGPT & RFC 9207 iss + RFC 8707 resource sudah didukung penuh oleh AirLock.`,
        `# - Untuk Dots always-on 24/7, gunakan Cloudflare Named Tunnel atau Tailscale Funnel (bukan Quick Tunnel).`,
      ].join("\n"),
    };
  }

  if (presetId === "vscode") {
    const payload = {
      servers: {
        airlock: {
          type: "http",
          url: `${activeBase}/mcp`,
          headers: {
            Authorization: `Bearer ${snap.auth_token}`,
          },
        },
      },
    };
    return {
      title: "VS Code Copilot MCP Config",
      filename: ".vscode/mcp.json",
      instructions: "Simpan ke .vscode/mcp.json di proyek Anda atau User mcp.json.",
      content: JSON.stringify(payload, null, 2),
    };
  }

  if (presetId === "gemini-cli") {
    const payload = {
      mcpServers: {
        airlock: {
          httpUrl: `${activeBase}/mcp`,
          headers: {
            Authorization: `Bearer ${snap.auth_token}`,
          },
        },
      },
    };
    return {
      title: "Gemini CLI MCP Config",
      filename: "~/.gemini/settings.json",
      instructions: "Gabungkan blok mcpServers ini ke ~/.gemini/settings.json.",
      content: JSON.stringify(payload, null, 2),
    };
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
      title: "Antigravity MCP Config",
      filename: "mcp_config.json",
      instructions: "Tambahkan ke konfigurasi MCP server Antigravity.",
    },
  };

  const meta = labelMap[presetId] ?? {
    title: "MCP Client Config",
    filename: "mcp.json",
    instructions: "Tempelkan ke file konfigurasi klien MCP Anda.",
  };

  const payload = {
    mcpServers: {
      airlock: {
        url: `${activeBase}/mcp`,
        headers: {
          Authorization: `Bearer ${snap.auth_token}`,
        },
      },
    },
  };

  return {
    title: meta.title,
    filename: meta.filename,
    instructions: meta.instructions,
    content: JSON.stringify(payload, null, 2),
  };
}
