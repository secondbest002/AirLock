import fs from "node:fs";
import path from "node:path";
import type { Plugin, ViteDevServer } from "vite";
import { defineConfig } from "vite";

const PACK_UI_ALIASES: Record<string, string> = {
  plg_notebook_preview: "airlock-notebook",
  "airlock-notebook": "airlock-notebook",
  plg_image_preview: "airlock-image",
  "airlock-image": "airlock-image",
};

const MIME_TYPES: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".woff2": "font/woff2",
  ".woff": "font/woff",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".webp": "image/webp",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
};

function resolvePackFile(pluginsRoot: string, urlPath: string): string | null {
  const prefix = "/__airlock-pack/";
  if (!urlPath.startsWith(prefix)) return null;

  const rest = urlPath.slice(prefix.length);
  const slashIdx = rest.indexOf("/");
  if (slashIdx <= 0) return null;

  const rawPluginId = decodeURIComponent(rest.slice(0, slashIdx)).trim();
  const rawRelPath = decodeURIComponent(rest.slice(slashIdx + 1)).trim();
  if (!rawPluginId || !rawRelPath) return null;
  if (rawPluginId.includes("..") || rawPluginId.includes("/") || rawPluginId.includes("\\")) {
    return null;
  }
  if (rawRelPath.includes("..") || rawRelPath.includes(":") || rawRelPath.startsWith("/")) {
    return null;
  }

  const pluginFolder = PACK_UI_ALIASES[rawPluginId] ?? rawPluginId;
  const uiRoot = path.resolve(pluginsRoot, pluginFolder, "ui");
  if (!uiRoot.startsWith(pluginsRoot + path.sep)) {
    return null;
  }

  const targetFile = path.resolve(uiRoot, rawRelPath.replaceAll("\\", "/"));
  if (targetFile !== uiRoot && !targetFile.startsWith(uiRoot + path.sep)) {
    return null;
  }
  return targetFile;
}

function airlockPackPreviewPlugin(): Plugin {
  const pluginsRoot = path.resolve(__dirname, "plugins");
  const watchedDirs = [
    path.resolve(pluginsRoot, "airlock-notebook", "ui"),
    path.resolve(pluginsRoot, "airlock-image", "ui"),
  ];

  return {
    name: "airlock-pack-preview",
    configureServer(server: ViteDevServer) {
      for (const dir of watchedDirs) {
        if (fs.existsSync(dir)) {
          server.watcher.add(dir);
        }
      }

      server.watcher.on("change", (changedPath) => {
        const resolved = path.resolve(changedPath);
        if (watchedDirs.some((dir) => resolved.startsWith(dir + path.sep))) {
          server.ws.send({ type: "full-reload" });
        }
      });

      server.middlewares.use((req, res, next) => {
        const rawUrl = req.url ?? "";
        const cleanPath = rawUrl.split("?")[0].split("#")[0];
        if (!cleanPath.startsWith("/__airlock-pack/")) {
          next();
          return;
        }

        let targetFile: string | null = null;
        try {
          targetFile = resolvePackFile(pluginsRoot, cleanPath);
        } catch {
          targetFile = null;
        }

        if (!targetFile || !fs.existsSync(targetFile) || !fs.statSync(targetFile).isFile()) {
          res.statusCode = targetFile ? 404 : 403;
          res.setHeader("Content-Type", "text/plain; charset=utf-8");
          res.end(targetFile ? "Pack UI asset not found" : "Forbidden pack UI path");
          return;
        }

        const ext = path.extname(targetFile).toLowerCase();
        const contentType = MIME_TYPES[ext] ?? "application/octet-stream";
        res.statusCode = 200;
        res.setHeader("Content-Type", contentType);
        res.setHeader("Cache-Control", "no-store");
        res.setHeader("X-Content-Type-Options", "nosniff");
        res.setHeader("Access-Control-Allow-Origin", "*");
        fs.createReadStream(targetFile).pipe(res);
      });
    },
  };
}

export default defineConfig(({ command, mode }) => {
  const isPreviewServe = command === "serve" && mode === "preview";
  const shimPath = path.resolve(__dirname, "src/dev/tauri-shim.ts");

  return {
    clearScreen: false,
    server: {
      port: 1420,
      strictPort: true,
      watch: {
        ignored: ["**/src-tauri/**"],
      },
    },
    ...(isPreviewServe
      ? {
          resolve: {
            alias: {
              "@tauri-apps/api/core": shimPath,
              "@tauri-apps/api/event": shimPath,
              "@tauri-apps/api/window": shimPath,
              "@tauri-apps/plugin-dialog": shimPath,
              "@tauri-apps/plugin-clipboard-manager": shimPath,
            },
          },
          plugins: [airlockPackPreviewPlugin()],
        }
      : {}),
  };
});
