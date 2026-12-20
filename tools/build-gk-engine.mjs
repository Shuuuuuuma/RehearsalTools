/**
 * gakumas-tools (BSD-3-Clause) の gakumas-data / gakumas-engine / gakumas-loadout /
 * simulator / paramOptimizer を 1 ファイルのファクトリ関数 `createGkRuntime(rawCsvMap)` に
 * バンドルして static/gk-engine.js を生成するスクリプト．
 *
 * 使い方（エンジン本体を更新したい時だけ実行，通常ビルドには不要）:
 *   node tools/build-gk-engine.mjs <gakumas-tools リポジトリのパス> [esbuild のパス] [出力ファイル名] [ファクトリ関数名]
 */
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const repoDir = process.argv[2];
if (!repoDir) {
  console.error("Usage: node tools/build-gk-engine.mjs <gakumas-tools-dir> [esbuild-module-path] [out-file] [factory-name]");
  process.exit(1);
}

const esbuildArg = process.argv[3] || "esbuild";
const outFileName = process.argv[4] || "gk-engine.js";
const factoryName = process.argv[5] || "createGkRuntime";
const esbuild = await import(
  fs.existsSync(esbuildArg) ? pathToFileURL(path.resolve(esbuildArg)).href : esbuildArg
);

const root = path.resolve(path.dirname(new URL(import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1")), "..");
const gkRoot = path.resolve(repoDir);
const pkgDir = path.join(gkRoot, "packages");
const appDir = path.join(gkRoot, "gakumas-tools");

const entryCode = `
import * as data from "gakumas-data";
import * as engine from "gakumas-engine";
import WeightedHeuristicStrategy, { DEFAULT_WEIGHTS } from "gakumas-engine/strategies/WeightedHeuristicStrategy";
import * as loadout from "gakumas-loadout";
import * as simConstants from "@/simulator/constants";
import * as simCore from "@/simulator/index";
import * as simUtils from "@/utils/simulator";
import { findOptimalParams } from "@/utils/paramOptimizer";
import { parseCsvRecords } from "gakumas-data/utils/csv.js";

export {
  data,
  engine,
  WeightedHeuristicStrategy,
  DEFAULT_WEIGHTS,
  loadout,
  simConstants,
  simCore,
  simUtils,
  findOptimalParams,
  parseCsvRecords,
};
`;

const resolveWithExt = (base) => {
  for (const cand of [base, `${base}.js`, `${base}.mjs`, path.join(base, "index.js")]) {
    if (fs.existsSync(cand) && fs.statSync(cand).isFile()) return cand;
  }
  return null;
};

const gkPlugin = {
  name: "gk-dynamic-data",
  setup(build) {
    // 仮想エントリポイント
    build.onResolve({ filter: /^__gk_entry__$/ }, () => ({
      path: "__gk_entry__",
      namespace: "gk-entry",
    }));
    build.onLoad({ filter: /.*/, namespace: "gk-entry" }, () => ({
      contents: entryCode,
      resolveDir: gkRoot,
      loader: "js",
    }));

    // *.csv の import をランタイム注入 (rawCsvMap[filename]) へ差し替え
    build.onResolve({ filter: /\.csv$/ }, (args) => {
      const filename = path.basename(args.path);
      return { path: filename, namespace: "gk-csv" };
    });
    build.onLoad({ filter: /.*/, namespace: "gk-csv" }, (args) => ({
      contents: `
        import { parseCsvRecords } from "gakumas-data/utils/csv.js";
        const __raw = (typeof rawCsvMap === "object" && rawCsvMap) ? rawCsvMap[${JSON.stringify(args.path)}] : "";
        export default (__raw && __raw.trim()) ? parseCsvRecords(__raw) : [];
      `,
      resolveDir: path.join(pkgDir, "gakumas-data"),
      loader: "js",
    }));

    // workspace パッケージ解決（gakumas-data / gakumas-engine / gakumas-loadout）
    build.onResolve({ filter: /^gakumas-(data|engine|loadout)(\/.*)?$/ }, (args) => {
      const m = args.path.match(/^(gakumas-(?:data|engine|loadout))(\/.*)?$/);
      const pkg = m[1];
      const sub = m[2] ? m[2].slice(1) : "index.js";
      const resolved = resolveWithExt(path.join(pkgDir, pkg, sub));
      if (!resolved) throw new Error(`Cannot resolve ${args.path}`);
      return { path: resolved };
    });

    // gakumas-tools 内の @/ エイリアス解決
    build.onResolve({ filter: /^@\// }, (args) => {
      const sub = args.path.slice(2);
      const resolved = resolveWithExt(path.join(appDir, sub));
      if (!resolved) throw new Error(`Cannot resolve ${args.path}`);
      return { path: resolved };
    });

    // 相対パス解決（拡張子なし import 対応）
    build.onResolve({ filter: /^\./ }, (args) => {
      if (args.path.endsWith(".csv")) return null;
      const resolved = resolveWithExt(path.resolve(args.resolveDir, args.path));
      if (resolved) return { path: resolved };
      return null;
    });
  },
};

const outFile = path.join(root, "static", outFileName);
await esbuild.build({
  stdin: { contents: `export * from "__gk_entry__";`, resolveDir: gkRoot },
  bundle: true,
  minify: true,
  format: "iife",
  globalName: "__gkExports",
  target: ["es2022"],
  outfile: outFile,
  plugins: [gkPlugin],
  banner: {
    js: [
      "/* Gakumas Tools Engine Bundle — based on gakumas-tools (BSD-3-Clause, Copyright (c) 2024-2026 risりす) */",
      `globalThis.${factoryName} = function(rawCsvMap) {`,
    ].join("\n"),
  },
  footer: {
    js: "return __gkExports;\n};",
  },
});

const stat = fs.statSync(outFile);
console.log(`Built ${outFile} (${(stat.size / 1024).toFixed(1)} KB)`);
