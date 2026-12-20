import { defineConfig, type Plugin, type UserConfig } from "vite";
import { readFileSync, statSync } from "node:fs";
import { mkdir, readdir, writeFile } from "node:fs/promises";
import { execFileSync } from "node:child_process";
import { resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { createHash } from "node:crypto";
import type { ServerResponse } from "node:http";

/** Cloud console only (local web console retired; desktop app owns local UI). */
type ConsoleRole = "cloud";
const ROLE_ENV = "CONSOLE_ROLE";
const PRODUCTION_BUILD_ENV = "CONSOLE_PRODUCTION_BUILD";
const PRODUCTION_OUT_DIR = "dist-cloud";
const CANDIDATE_OUT_DIR = "release/candidate";
const CANDIDATE_CLOUD_OUT_DIR = `${CANDIDATE_OUT_DIR}/cloud`;
const CANDIDATE_MANIFEST = "candidate-build.json";

const CANDIDATE_SOURCE_FILES = [
  "index.html", "package.json", "tsconfig.json", "vite.config.ts",
];
const CANDIDATE_SOURCE_DIRS = ["src", "public"];

function isCloudCandidateMode(mode: string): boolean {
  return mode === "candidate-cloud";
}

function productionBuildDeclared(): boolean {
  return process.env[PRODUCTION_BUILD_ENV] === "1";
}

function resolveConsoleRole(mode: string, command: "build" | "serve"): ConsoleRole {
  const raw = process.env[ROLE_ENV];
  const declared = raw === undefined ? null : raw.toLowerCase();
  if (declared !== null && declared !== "cloud") {
    throw new Error(`${ROLE_ENV} 仅支持 cloud（本机 Web 控制台已退役，实际=${JSON.stringify(raw)}）。`);
  }
  if (command === "build" && productionBuildDeclared() && declared === null) {
    throw new Error(`生产构建必须显式声明 ${ROLE_ENV}=cloud。`);
  }
  return "cloud";
}

function buildOutputGuard(mode: string): Plugin {
  return {
    name: "console-build-output-guard",
    apply: "build",
    configResolved(config) {
      const outDir = resolve(config.root, config.build.outDir);
      const productionDir = resolve(config.root, PRODUCTION_OUT_DIR);
      const candidateRoot = resolve(config.root, CANDIDATE_OUT_DIR);
      const candidateDir = resolve(config.root, CANDIDATE_CLOUD_OUT_DIR);
      const production = productionBuildDeclared();
      const candidate = isCloudCandidateMode(mode);

      if (outDir === productionDir && !production) {
        throw new Error(
          `拒绝写 ${PRODUCTION_OUT_DIR}/：请显式声明 ${PRODUCTION_BUILD_ENV}=1 与 ${ROLE_ENV}=cloud，或使用 --mode candidate-cloud。`,
        );
      }
      if (production && !candidate && outDir !== productionDir) {
        throw new Error(
          `拒绝生产构建写 ${config.build.outDir}/：cloud 角色的生产输出固定为 ${PRODUCTION_OUT_DIR}/。`,
        );
      }
      if (candidate && outDir !== candidateDir) {
        throw new Error(
          `拒绝候选构建写 ${config.build.outDir}/：--mode ${mode} 的输出固定为 ${CANDIDATE_CLOUD_OUT_DIR}/。`,
        );
      }
      if (!candidate && outDir.startsWith(candidateRoot + sep)) {
        throw new Error(
          `拒绝写 ${config.build.outDir}/：${CANDIDATE_OUT_DIR}/ 下只允许 --mode candidate-cloud。`,
        );
      }
    },
  };
}

function sha256(bytes: Buffer): string {
  return createHash("sha256").update(bytes).digest("hex");
}

function gitHead(root: string): string | null {
  try {
    return execFileSync("git", ["rev-parse", "HEAD"], { cwd: root, encoding: "utf8" }).trim() || null;
  } catch {
    return null;
  }
}

async function listBuildInputs(root: string, dir: string): Promise<string[]> {
  const found = await readdir(resolve(root, dir), { recursive: true });
  return found
    .map((name: string) => `${dir}/${name.replaceAll("\\", "/")}`)
    .filter((path: string) => statSync(resolve(root, path)).isFile());
}

/** Write `candidate-build.json` so `um-cloud-deploy` and `um-console` can verify
 *  the built tree's role, line, and aggregate `sourceHash`. */
function consoleBuildIdentity(mode: string, role: ConsoleRole): Plugin {
  let root = "";
  let outDir = "";
  return {
    name: "console-build-identity",
    apply: "build",
    configResolved(config) {
      root = config.root;
      outDir = resolve(config.root, config.build.outDir);
    },
    async writeBundle(_options, bundle) {
      const candidate = outDir === resolve(root, CANDIDATE_CLOUD_OUT_DIR);
      const production = outDir === resolve(root, PRODUCTION_OUT_DIR);
      const paths = [...CANDIDATE_SOURCE_FILES];
      for (const dir of CANDIDATE_SOURCE_DIRS) paths.push(...await listBuildInputs(root, dir));
      const sources = paths.sort().map(path => {
        const bytes = readFileSync(resolve(root, path));
        return { path, sha256: sha256(bytes), bytes: bytes.length };
      });
      const sourceHash = sha256(Buffer.from(
        sources.map(file => `${file.path}\0${file.sha256}\n`).join(""), "utf8"));
      await mkdir(outDir, { recursive: true });
      await writeFile(resolve(outDir, CANDIDATE_MANIFEST), `${JSON.stringify({
        line: candidate ? "candidate-cloud" : production ? "production" : "build",
        ...(candidate ? { outDir: CANDIDATE_CLOUD_OUT_DIR }
          : production ? { outDir: PRODUCTION_OUT_DIR } : {}),
        mode,
        role,
        builtAt: new Date().toISOString(),
        gitHead: gitHead(root),
        sourceHash,
        entryAssets: Object.keys(bundle).filter(name => /\.(js|css)$/.test(name)).sort(),
        sources,
      }, null, 2)}\n`, "utf8");
    },
  };
}

function refuseCandidateRequest(res: ServerResponse, method: string, path: string,
                               code: string, detail: string) {
  res.statusCode = 403;
  res.setHeader("Content-Type", "application/json; charset=utf-8");
  res.setHeader("Cache-Control", "no-store");
  res.end(JSON.stringify({ error: code, detail, method, path }));
}

function candidateReadOnlyGuard(): Plugin {
  return {
    name: "candidate-read-only-preview",
    configurePreviewServer(server) {
      server.middlewares.use((req, res, next) => {
        const method = String(req.method ?? "GET").toUpperCase();
        if (method === "GET" || method === "HEAD") { next(); return; }
        refuseCandidateRequest(res, method, String(req.url ?? ""),
          "candidate_preview_read_only",
          "候选预览是只读的：一切非 GET/HEAD 都在本机 403。");
      });
    },
  };
}

const consoleConfig = (mode: string, role: ConsoleRole): UserConfig => ({
  base: "/",
  define: {
    __CONSOLE_ROLE__: JSON.stringify(role),
    __CONSOLE_CANDIDATE__: JSON.stringify(isCloudCandidateMode(mode)),
  },
  build: {
    ...(isCloudCandidateMode(mode)
      ? { outDir: CANDIDATE_CLOUD_OUT_DIR }
      : productionBuildDeclared() ? { outDir: PRODUCTION_OUT_DIR } : {}),
    rollupOptions: {
      input: {
        index: fileURLToPath(new URL("./index.html", import.meta.url)),
      },
    },
  },
  server: {
    host: "127.0.0.1",
  },
  preview: {
    host: "127.0.0.1",
    cors: false,
  },
  plugins: [candidateReadOnlyGuard(), buildOutputGuard(mode), consoleBuildIdentity(mode, role)],
});

export default defineConfig(({ mode, command }) => consoleConfig(mode, resolveConsoleRole(mode, command)));
