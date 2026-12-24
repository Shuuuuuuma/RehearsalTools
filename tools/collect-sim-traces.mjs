#!/usr/bin/env node
/**
 * 自前シミュレータ構築向け ヘッドレス 1 ターントレース収集 ＆ 実機トレース候補評価値付与 CLI．
 *
 * モード 1（シード連続大量試行トレース収集）:
 *   固定編成・保存済み編成リスト・共有 URL を読み込み，シードを連続変化させながら
 *   1 ターンごとの詳細トレース（手札・候補評価値・選択カード・バフ/体力/元気・獲得スコア・シード）を
 *   `data/datasets/<dataset_id>/traces.jsonl` へストリーム追記する．
 *
 *   例:
 *     node tools/collect-sim-traces.mjs --loadout current --runs 5000 --seed 1
 *     node tools/collect-sim-traces.mjs --loadout all --runs 2000 --profile unoeins
 *     node tools/collect-sim-traces.mjs --url "https://gktools.unoeins.org/simulator?..." --runs 10000
 *     node tools/collect-sim-traces.mjs --loadout current --runs 0   # Ctrl+C まで無限収集
 *
 * モード 2（実機観戦トレースへの候補評価値シャドウ付与 ＆ 一致率集計）:
 *   GakumasDataCollector（または GUI 観戦トレース収集）で集めた実機データセットに対し，
 *   各ターンの観測手札・状態から既存シミュレータエンジンの候補評価値（candidate_evals）を算出して付与する．
 *
 *   例:
 *     node tools/collect-sim-traces.mjs --enrich 20261223_010000_real
 *     node tools/collect-sim-traces.mjs --enrich data/datasets/20261223_010000_real/traces.jsonl --loadout current
 */

import fs from "node:fs";
import path from "node:path";
import readline from "node:readline";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";

const require = createRequire(import.meta.url);
const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(__dirname, "..");

function printHelp() {
  console.log(`\
学マス 1 ターントレース連続収集 ＆ 実機評価値付与 CLI (collect-sim-traces.mjs)

使い方:
  node tools/collect-sim-traces.mjs [オプション]

シード連続収集オプション:
  -l, --loadout <指定>       対象編成: current / all / 保存済み編成の名前・番号 / JSON ファイルパス（既定: current）
      --url <共有URL>        gktools 共有 URL から直接編成を読み込む
  -p, --profile <版>         エンジン・データ版: unoeins / ris / koyoota（既定: unoeins または編成の設定）
  -n, --runs <N>             1 編成あたりの試行ラン数（0 = Ctrl+C まで無限収集，既定: 1000）
  -s, --seed <SEED>          開始シード値（既定: 1）
  -d, --dataset <ID>         出力先データセット ID（省略時は新規作成: YYYYmmdd_HHMMSS_sim）
      --name <ラベル>        データセット表示名
      --ai <名前/番号>       data/gkdata/ai_profiles.json のカスタム AI プロファイルを適用

実機トレース評価値付与オプション:
      --enrich <対象>        実機収集データセット ID または traces.jsonl パスを指定して candidate_evals を付与
      --inplace              --enrich 時に元ファイルを上書き更新する（省略時は traces_enriched.jsonl に出力）

確認オプション:
      --list-loadouts        連携済みの保存済み編成一覧を表示
      --list-datasets        データセット一覧を表示
  -h, --help                 このヘルプを表示`);
}

function normalizeProfile(prof) {
  const p = String(prof || "unoeins").trim().toLowerCase();
  if (p === "ris") return "ris";
  if (p === "koyoota" || p === "sim-patch" || p === "simpatch") return "koyoota";
  return "unoeins";
}

function detectProfileFromUrl(url) {
  if (/gakumas-sim-patch\.pages\.dev/i.test(url)) return "koyoota";
  if (/gktools\.ris\.moe/i.test(url)) return "ris";
  if (/gktools\.unoeins\.org/i.test(url)) return "unoeins";
  return null;
}

const RUNTIME_CACHE = new Map();

function loadGkRuntime(profile) {
  const prof = normalizeProfile(profile);
  if (RUNTIME_CACHE.has(prof)) return RUNTIME_CACHE.get(prof);

  const useUnoeins = prof === "unoeins";
  const engineFile = path.join(ROOT, "static", useUnoeins ? "gk-engine-unoeins.js" : "gk-engine-ris.js");
  require(engineFile);

  const baseDir = path.join(ROOT, "static", "gkdata");
  const risDir = path.join(ROOT, "static", "gkdata_ris");
  const patchDir = path.join(ROOT, "static", "gkdata_simpatch");
  const cacheDir = path.join(ROOT, "data", "gkdata", "profiles", prof, "csv");

  const csvMap = {};
  for (const f of fs.readdirSync(baseDir)) {
    if (f.endsWith(".csv")) csvMap[f] = fs.readFileSync(path.join(baseDir, f), "utf8");
  }
  if ((prof === "ris" || prof === "koyoota") && fs.existsSync(risDir)) {
    for (const f of fs.readdirSync(risDir)) {
      if (f.endsWith(".csv")) csvMap[f] = fs.readFileSync(path.join(risDir, f), "utf8");
    }
  }
  if (prof === "koyoota" && fs.existsSync(patchDir)) {
    for (const f of fs.readdirSync(patchDir)) {
      if (f.endsWith(".csv")) csvMap[f] = fs.readFileSync(path.join(patchDir, f), "utf8");
    }
  }
  if (fs.existsSync(cacheDir)) {
    for (const f of fs.readdirSync(cacheDir)) {
      if (f.endsWith(".csv")) {
        const content = fs.readFileSync(path.join(cacheDir, f), "utf8");
        if (content.trim()) csvMap[f] = content;
      }
    }
  }

  const factory = useUnoeins ? globalThis.createGkRuntimeUnoeins : globalThis.createGkRuntimeRis;
  const gk = factory(csvMap);
  const invS = Object.create(null);
  for (const [k, v] of Object.entries(gk.engine.S)) invS[v] = k;
  const bundle = { gk, invS, profile: prof };
  RUNTIME_CACHE.set(prof, bundle);
  return bundle;
}

function hasCustomAi(aiProfile) {
  if (!aiProfile) return false;
  const w = aiProfile.weights || {};
  const wMod = ["buff", "score", "stamina", "hand", "cardsUsed"].some(
    (k) => w[k] != null && Math.abs(Number(w[k]) - 1) > 1e-6
  );
  const cp = aiProfile.cardPriority || {};
  const cMod = Object.values(cp).some((v) => v != null && Math.abs(Number(v) - 100) > 1e-6);
  return wMod || cMod;
}

function createStrategy(gk, engine, aiProfile) {
  if (!hasCustomAi(aiProfile)) {
    return new gk.engine.STRATEGIES.HeuristicStrategy(engine);
  }
  const S = gk.engine.S;
  const weights = { ...gk.DEFAULT_WEIGHTS, ...(aiProfile.weights || {}) };
  const multMap = Object.create(null);
  for (const [k, pct] of Object.entries(aiProfile.cardPriority || {})) {
    const m = Math.max(0.05, Math.min(4.0, (Number(pct) || 100) / 100));
    if (Math.abs(m - 1) > 1e-6) multMap[Number(k)] = m;
  }
  class CalibratedStrategy extends gk.WeightedHeuristicStrategy {
    constructor(eng) {
      super(eng, weights);
    }
    getFuture(...args) {
      const f = super.getFuture(...args);
      if (!f || f.score <= 0) return f;
      const state = args[0];
      const card = args.length >= 3 ? args[2] : args[1];
      const cid = state[S.cardMap][card]?.id;
      const m = multMap[cid];
      return m != null ? { ...f, score: Math.round(f.score * m) } : f;
    }
  }
  return new CalibratedStrategy(engine);
}

const SKIP_BUFF_FIELDS = new Set([
  "logs",
  "graphData",
  "stamina",
  "genki",
  "score",
  "turnsElapsed",
  "turnsRemaining",
  "turnTypes",
  "cardMap",
  "deckCards",
  "handCards",
  "discardedCards",
  "removedCards",
  "heldCards",
  "pDrinks",
  "effects",
  "turn",
]);

function extractBuffsFromStateMap(decoded) {
  const buffs = {};
  for (const [k, v] of Object.entries(decoded)) {
    if (SKIP_BUFF_FIELDS.has(k) || v == null) continue;
    if (typeof v === "number" && v === 0) continue;
    if (typeof v === "string" && (v === "none" || v === "")) continue;
    if (Array.isArray(v) && v.length === 0) continue;
    buffs[k] = v;
  }
  return buffs;
}

/**
 * 1 回のシミュレーション結果から 1 ターン（1 手札判断）ごとの統一トレースレコード配列を生成する．
 */
function extractTurnTraces({ gk, invS }, rawRun, metaCtx) {
  const fr = gk.simUtils.formatRun(rawRun);
  const S = gk.engine.S;
  const cardName = (id) => (id > 0 ? gk.data.SkillCards.getById(id)?.name || `Card#${id}` : "パス");
  const isUpgraded = (id) => !!gk.data.SkillCards.getById(id)?.upgraded;

  let runningScore = 0;
  const runningState = Object.create(null);
  let curTurn = 0;
  let curType = null;
  let curMult = null;
  let actionInTurn = 0;
  const rawDecisions = [];

  for (const entry of fr.logs || []) {
    if (entry.logType === "startTurn") {
      curTurn = entry.data.num;
      curType = entry.data.type;
      curMult = entry.data.multiplier;
      actionInTurn = 0;
    } else if (entry.logType === "diff") {
      const fname = invS[entry.data.field];
      if (fname) runningState[fname] = entry.data.next;
      if (entry.data.field === S.score) {
        runningScore = Number(entry.data.next) || 0;
      }
    } else if (entry.logType === "hand") {
      const d = entry.data;
      const decoded = { ...runningState };
      for (const [k, v] of Object.entries(d.state || {})) {
        if (k === "turn") continue;
        const fname = invS[Number(k)] || k;
        decoded[fname] = v;
      }
      const turnInfo = d.state?.turn || {};
      const handCards = d.handCards || [];
      const evalScores = d.scores || [];
      const selIdx = d.selectedIndex;

      const hand = handCards.map((hc, idx) => ({
        index: idx,
        card_id: hc.id,
        name: cardName(hc.id),
        upgraded: isUpgraded(hc.id),
        c11n: hc.c11n || null,
      }));
      const candidate_evals = handCards.map((hc, idx) => ({
        index: idx,
        card_id: hc.id,
        name: cardName(hc.id),
        eval_score: evalScores[idx] != null && Number.isFinite(evalScores[idx]) ? Math.round(evalScores[idx]) : null,
        selected: idx === selIdx,
      }));
      const chosen =
        selIdx != null && handCards[selIdx]
          ? {
              index: selIdx,
              card_id: handCards[selIdx].id,
              name: cardName(handCards[selIdx].id),
              eval_score:
                evalScores[selIdx] != null && Number.isFinite(evalScores[selIdx])
                  ? Math.round(evalScores[selIdx])
                  : null,
            }
          : { index: -1, card_id: 0, name: "パス（メンタル休憩）", eval_score: null };

      rawDecisions.push({
        turn: curTurn || (turnInfo.elapsed != null ? turnInfo.elapsed + 1 : rawDecisions.length + 1),
        action_in_turn: actionInTurn++,
        remaining_turns: turnInfo.remaining ?? null,
        turn_type: curType || (turnInfo.types ? turnInfo.types[turnInfo.elapsed || 0] : null),
        multiplier: curMult ?? turnInfo.multiplier ?? null,
        hand,
        candidate_evals,
        chosen_card: chosen,
        stamina: decoded.stamina ?? null,
        genki: decoded.genki ?? 0,
        buffs: extractBuffsFromStateMap(decoded),
        score_before: runningScore,
      });
    }
  }

  const finalScore = Number(fr.score) || runningScore;
  const traces = rawDecisions.map((dec, idx) => {
    const scoreAfter = idx + 1 < rawDecisions.length ? rawDecisions[idx + 1].score_before : finalScore;
    return {
      dataset_id: metaCtx.datasetId,
      source: "sim",
      profile: metaCtx.profile,
      iteration: metaCtx.iteration,
      timestamp: metaCtx.timestamp,
      stage: metaCtx.stageSlot || 1,
      slot: 1,
      seed: metaCtx.seed,
      run_uid: `${metaCtx.datasetId}-${String(metaCtx.iteration).padStart(6, "0")}`,
      loadout_name: metaCtx.loadoutName,
      turn: dec.turn,
      action_in_turn: dec.action_in_turn,
      remaining_turns: dec.remaining_turns,
      turn_type: dec.turn_type,
      multiplier: dec.multiplier != null ? Math.round(dec.multiplier * 1000) / 1000 : null,
      hand: dec.hand,
      candidate_evals: dec.candidate_evals,
      chosen_card: dec.chosen_card,
      state: {
        stamina: dec.stamina,
        genki: dec.genki,
        buffs: dec.buffs,
      },
      score_before: dec.score_before,
      score_delta: scoreAfter - dec.score_before,
      score_after: scoreAfter,
      final_score: finalScore,
    };
  });

  const chosenIds = rawDecisions.map((d) => d.chosen_card.card_id);
  const runRecord = {
    dataset_id: metaCtx.datasetId,
    source: "sim",
    profile: metaCtx.profile,
    iteration: metaCtx.iteration,
    timestamp: metaCtx.timestamp,
    loadout_name: metaCtx.loadoutName,
    seed: metaCtx.seed,
    final_score: finalScore,
    turns_recorded: traces.length,
    chosen_cards: chosenIds,
    chosen_card_names: rawDecisions.map((d) => d.chosen_card.name),
  };

  return { traces, runRecord };
}

function loadLoadoutStore() {
  const p = path.join(ROOT, "data", "collector_loadouts.json");
  if (!fs.existsSync(p)) return { current: null, saved: [], stage_bindings: {} };
  try {
    return JSON.parse(fs.readFileSync(p, "utf8"));
  } catch {
    return { current: null, saved: [], stage_bindings: {} };
  }
}

function loadAiProfile(spec) {
  if (!spec) return null;
  const p = path.join(ROOT, "data", "gkdata", "ai_profiles.json");
  if (!fs.existsSync(p)) throw new Error(`AI プロファイルファイルが見つかりません: ${p}`);
  const list = JSON.parse(fs.readFileSync(p, "utf8"));
  if (!Array.isArray(list) || !list.length) throw new Error("保存済みの AI プロファイルがありません");
  if (/^\d+$/.test(spec)) {
    const found = list[Number(spec)];
    if (found) return found;
  }
  const found = list.find((x) => x.name === spec || String(x.name || "").includes(spec));
  if (!found) throw new Error(`AI プロファイル「${spec}」が見つかりません`);
  return found;
}

function normalizeLoadoutEntry(item, fallbackName = "編成") {
  if (item?.loadout && typeof item.loadout === "object") {
    return {
      name: item.name || fallbackName,
      profile: item.profile || null,
      loadout: item.loadout,
    };
  }
  if (item?.stageId != null && item?.params) {
    return {
      name: item.name || fallbackName,
      profile: item.profile || null,
      loadout: item,
    };
  }
  throw new Error("編成データに stageId / params が含まれていません");
}

function resolveLoadouts(spec, urlArg, defaultProfile) {
  if (urlArg) {
    const prof = detectProfileFromUrl(urlArg) || defaultProfile;
    const { gk } = loadGkRuntime(prof);
    const qStr = urlArg.includes("?") ? urlArg.slice(urlArg.indexOf("?") + 1) : urlArg;
    const sp = new URLSearchParams(qStr);
    const parsed = gk.loadout.loadoutFromSearchParams(sp);
    if (!parsed.stageId) throw new Error("共有 URL からステージ情報を読み取れませんでした");
    return [
      {
        name: `URL編成(stage=${parsed.stageId})`,
        profile: prof,
        loadout: {
          stageId: parsed.stageId,
          customStage: parsed.customStage || null,
          enterPercents: !!parsed.enterPercents,
          supportBonus: parsed.supportBonus ?? 0.1,
          params: parsed.params,
          pItemIds: Array.from({ length: 4 }, (_, i) => parsed.pItemIds[i] || 0),
          skillCardIdGroups: parsed.skillCardIdGroups?.length
            ? parsed.skillCardIdGroups
            : [[0, 0, 0, 0, 0, 0]],
          customizationGroups: parsed.customizationGroups || [[{}, {}, {}, {}, {}, {}]],
        },
      },
    ];
  }

  const target = (spec || "current").trim();
  if (fs.existsSync(target) && fs.statSync(target).isFile()) {
    const raw = JSON.parse(fs.readFileSync(target, "utf8"));
    if (Array.isArray(raw)) return raw.map((x, idx) => normalizeLoadoutEntry(x, `編成#${idx + 1}`));
    if (Array.isArray(raw?.saved) && target.endsWith("collector_loadouts.json")) {
      return raw.saved.map((x, idx) => normalizeLoadoutEntry(x, `保存編成#${idx + 1}`));
    }
    return [normalizeLoadoutEntry(raw, path.basename(target, ".json"))];
  }

  const store = loadLoadoutStore();
  if (target.toLowerCase() === "current") {
    if (!store.current) {
      throw new Error(
        "現在編成（current）が未保存です．シミュレーター画面を開くか --url / --loadout で編成を指定してください"
      );
    }
    return [normalizeLoadoutEntry(store.current, "現在編成")];
  }
  if (target.toLowerCase() === "all") {
    const list = (store.saved || []).map((x, i) => normalizeLoadoutEntry(x, `保存編成#${i + 1}`));
    if (!list.length && store.current) list.push(normalizeLoadoutEntry(store.current, "現在編成"));
    if (!list.length) throw new Error("連携済みの保存済み編成がありません");
    return list;
  }
  const saved = store.saved || [];
  if (/^\d+$/.test(target) && saved[Number(target)]) {
    return [normalizeLoadoutEntry(saved[Number(target)], `保存編成#${target}`)];
  }
  const matched = saved.filter((x) => x.name === target || String(x.name || "").includes(target));
  if (matched.length) return matched.map((x) => normalizeLoadoutEntry(x));
  throw new Error(`編成「${target}」が見つかりません（--list-loadouts で確認してください）`);
}

function nowStamp() {
  const d = new Date();
  const pad = (n) => String(n).padStart(2, "0");
  return `${d.getFullYear()}${pad(d.getMonth() + 1)}${pad(d.getDate())}_${pad(d.getHours())}${pad(
    d.getMinutes()
  )}${pad(d.getSeconds())}`;
}

async function runSeedSweep(opts) {
  const entries = resolveLoadouts(opts.loadoutSpec, opts.url, opts.profile);
  const aiProfile = loadAiProfile(opts.aiSpec);
  const dsId = opts.datasetId || `${nowStamp()}_sim`;
  const dsDir = path.join(ROOT, "data", "datasets", dsId);
  fs.mkdirSync(dsDir, { recursive: true });

  const metaPath = path.join(dsDir, "meta.json");
  const tracesPath = path.join(dsDir, "traces.jsonl");
  const runsPath = path.join(dsDir, "runs.jsonl");

  let meta = fs.existsSync(metaPath)
    ? JSON.parse(fs.readFileSync(metaPath, "utf8"))
    : {
        id: dsId,
        source: "sim",
        name: opts.name || `シミュ連続トレース (${entries.map((e) => e.name).join(", ")})`,
        created_at: new Date().toISOString(),
        completed_runs: 0,
        total_turns: 0,
        loadouts: entries,
      };

  const prepared = entries.map((entry) => {
    const prof = normalizeProfile(opts.profileExplicit ? opts.profile : entry.profile || opts.profile);
    const rt = loadGkRuntime(prof);
    const stage = rt.gk.loadout.getStage(entry.loadout.stageId, entry.loadout.customStage);
    const cfg = rt.gk.loadout.stageConfigFor(stage, entry.loadout);
    const engine = new rt.gk.engine.StageEngine(cfg, null);
    const strategy = createStrategy(rt.gk, engine, aiProfile);
    engine.strategy = strategy;
    return { entry, prof, rt, stage, engine, strategy };
  });

  let stopRequested = false;
  process.on("SIGINT", () => {
    if (stopRequested) process.exit(130);
    stopRequested = true;
    console.log("\n中断要求を受け取りました．現在のチャンクを書き出して安全終了します...");
  });

  const tracesStream = fs.createWriteStream(tracesPath, { flags: "a", encoding: "utf8" });
  const runsStream = fs.createWriteStream(runsPath, { flags: "a", encoding: "utf8" });

  const flushMeta = () => {
    meta.updated_at = new Date().toISOString();
    fs.writeFileSync(metaPath, JSON.stringify(meta, null, 2), "utf8");
  };
  flushMeta();

  const infinite = opts.runs === 0;
  const totalTarget = infinite ? Infinity : opts.runs * prepared.length;
  let sessionRuns = 0;
  let sessionTurns = 0;
  let globalIter = Number(meta.completed_runs) || 0;
  let seedCursor = opts.seed >>> 0;
  const t0 = Date.now();

  console.log(
    `データ収集開始: dataset=${dsId} / 編成数=${prepared.length} / 試行=${
      infinite ? "無制限(Ctrl+Cで停止)" : `${opts.runs}×${prepared.length}=${totalTarget}`
    } / 開始seed=${seedCursor}`
  );

  outer: while (!stopRequested) {
    for (const item of prepared) {
      if (stopRequested) break outer;
      const batchLimit = infinite ? 100 : Math.min(100, opts.runs - Math.floor(sessionRuns / prepared.length));
      if (!infinite && sessionRuns >= totalTarget) break outer;
      const countThisSlice = infinite ? 50 : Math.min(50, totalTarget - sessionRuns);
      let traceBuf = "";
      let runBuf = "";

      for (let r = 0; r < countThisSlice && !stopRequested; r++) {
        const seed = seedCursor >>> 0;
        seedCursor = (seedCursor + 1) >>> 0;
        globalIter += 1;
        sessionRuns += 1;

        item.rt.gk.engine.resetRand(seed);
        const rawRun = await new item.rt.gk.engine.StagePlayer(item.engine, item.strategy).play();
        const { traces, runRecord } = extractTurnTraces(item.rt, rawRun, {
          datasetId: dsId,
          profile: item.prof,
          iteration: globalIter,
          timestamp: new Date().toISOString(),
          seed,
          loadoutName: item.entry.name,
          stageSlot: 1,
        });
        for (const tr of traces) traceBuf += JSON.stringify(tr) + "\n";
        runBuf += JSON.stringify(runRecord) + "\n";
        sessionTurns += traces.length;
        meta.completed_runs = globalIter;
        meta.total_turns = (Number(meta.total_turns) || 0) + traces.length;
      }

      if (traceBuf) tracesStream.write(traceBuf);
      if (runBuf) runsStream.write(runBuf);
      flushMeta();

      const elapsedSec = Math.max(0.001, (Date.now() - t0) / 1000);
      const rps = Math.round(sessionRuns / elapsedSec);
      process.stdout.write(
        `\r進行中: ${sessionRuns}${infinite ? "" : `/${totalTarget}`} ラン完了（累計 ${meta.total_turns} ターン / ${rps} runs/s）   `
      );

      if (!infinite && batchLimit <= 0 && sessionRuns >= totalTarget) break outer;
    }
    if (!infinite && sessionRuns >= totalTarget) break;
  }

  await new Promise((res) => tracesStream.end(res));
  await new Promise((res) => runsStream.end(res));
  flushMeta();

  console.log(`\n完了: ${sessionRuns} ラン（${sessionTurns} ターン）を追記しました．`);
  console.log(`出力ファイル: ${tracesPath}`);
}

/**
 * 実機観戦トレース 1 行に対して既存シミュレータの Strategy をシャドウ実行し，candidate_evals を算出する．
 */
async function evaluateRealTurnRecord(record, fallbackEntry, aiProfile, defaultProfile) {
  const loSource = record.loadout || fallbackEntry;
  if (!loSource) return record;
  let entry;
  try {
    entry = normalizeLoadoutEntry(loSource, "実機紐付け編成");
  } catch {
    return record;
  }
  const prof = normalizeProfile(entry.profile || defaultProfile);
  const { gk } = loadGkRuntime(prof);
  const S = gk.engine.S;

  const stage = gk.loadout.getStage(entry.loadout.stageId, entry.loadout.customStage);
  const cfg = gk.loadout.stageConfigFor(stage, entry.loadout);
  const engine = new gk.engine.StageEngine(cfg, null);
  const strategy = createStrategy(gk, engine, aiProfile);
  engine.strategy = strategy;

  engine.logger.reset();
  let st = engine.getInitialState();
  st = engine.startStage(st);

  // ターン位置・残りターン・スコア・体力・元気・バフを観測値で上書き
  const totalTurns = (st[S.turnTypes] || []).length || 12;
  if (record.remaining_turns != null) {
    const rem = Math.max(1, Math.min(totalTurns, Number(record.remaining_turns)));
    st[S.turnsRemaining] = rem;
    st[S.turnsElapsed] = Math.max(0, totalTurns - rem);
  } else if (record.turn != null) {
    const el = Math.max(0, Math.min(totalTurns - 1, Number(record.turn) - 1));
    st[S.turnsElapsed] = el;
    st[S.turnsRemaining] = Math.max(1, totalTurns - el);
  }
  if (record.turn_type && Array.isArray(st[S.turnTypes])) {
    st[S.turnTypes] = [...st[S.turnTypes]];
    st[S.turnTypes][st[S.turnsElapsed]] = record.turn_type;
  }
  if (record.state?.stamina != null) st[S.stamina] = Number(record.state.stamina);
  if (record.state?.genki != null) st[S.genki] = Number(record.state.genki);
  if (record.score_before != null) st[S.score] = Number(record.score_before);
  st[S.cardUsesRemaining] = 1;

  const buffs = record.state?.buffs || {};
  for (const [bk, bv] of Object.entries(buffs)) {
    if (S[bk] != null && bv != null) {
      st[S[bk]] = bv;
    }
  }

  // 観測された手札カードを cardMap インスタンスへ割り当て
  const usedRefs = new Set();
  const handRefs = [];
  st[S.cardMap] = [...st[S.cardMap]];
  for (const hc of record.hand || []) {
    const cid = Number(hc.card_id);
    let ref = st[S.cardMap].findIndex((c, idx) => c && c.id === cid && !usedRefs.has(idx));
    if (ref < 0) {
      ref = st[S.cardMap].length;
      st[S.cardMap].push({ id: cid, baseId: cid, c11n: {} });
    }
    usedRefs.add(ref);
    handRefs.push(ref);
  }
  st[S.handCards] = handRefs;

  await strategy.evaluate(st);
  const rawLogs = engine.logger.getLogs(st);
  const handLogs = (rawLogs || []).filter((l) => l.logType === "hand");
  const lastHand = handLogs[handLogs.length - 1]?.data;
  if (!lastHand) return record;

  const evals = (record.hand || []).map((hc, idx) => {
    const sc = lastHand.scores?.[idx];
    return {
      index: idx,
      card_id: hc.card_id,
      name: hc.name || gk.data.SkillCards.getById(hc.card_id)?.name || `Card#${hc.card_id}`,
      eval_score: sc != null && Number.isFinite(sc) ? Math.round(sc) : null,
      sim_selected: idx === lastHand.selectedIndex,
    };
  });
  const simPick =
    lastHand.selectedIndex != null && evals[lastHand.selectedIndex]
      ? evals[lastHand.selectedIndex].card_id
      : 0;
  const realPick = record.chosen_card?.card_id ?? null;

  return {
    ...record,
    candidate_evals: evals,
    sim_recommended_card_id: simPick,
    sim_match_real: realPick != null ? simPick === realPick : null,
  };
}

async function runEnrich(opts) {
  let tracesPath = opts.enrichTarget;
  if (!fs.existsSync(tracesPath)) {
    const candidate = path.join(ROOT, "data", "datasets", opts.enrichTarget, "traces.jsonl");
    if (fs.existsSync(candidate)) tracesPath = candidate;
  }
  if (!fs.existsSync(tracesPath)) {
    throw new Error(`対象ファイルが見つかりません: ${opts.enrichTarget}`);
  }

  let fallbackEntry = null;
  if (opts.loadoutSpec || opts.url) {
    fallbackEntry = resolveLoadouts(opts.loadoutSpec, opts.url, opts.profile)[0];
  }
  const aiProfile = loadAiProfile(opts.aiSpec);

  const outPath = opts.inplace
    ? `${tracesPath}.tmp`
    : tracesPath.replace(/\.jsonl$/i, "") + "_enriched.jsonl";
  const outStream = fs.createWriteStream(outPath, { encoding: "utf8" });
  const rl = readline.createInterface({
    input: fs.createReadStream(tracesPath, { encoding: "utf8" }),
    crlfDelay: Infinity,
  });

  let total = 0;
  let compared = 0;
  let matched = 0;

  for await (const line of rl) {
    if (!line.trim()) continue;
    total += 1;
    const rec = JSON.parse(line);
    const enriched = await evaluateRealTurnRecord(rec, fallbackEntry, aiProfile, opts.profile);
    if (enriched.sim_match_real != null) {
      compared += 1;
      if (enriched.sim_match_real) matched += 1;
    }
    outStream.write(JSON.stringify(enriched) + "\n");
  }
  await new Promise((res) => outStream.end(res));

  if (opts.inplace) {
    fs.renameSync(outPath, tracesPath);
  }
  const rate = compared > 0 ? ((matched / compared) * 100).toFixed(1) : "-";
  console.log(
    `評価値付与完了: 全 ${total} ターン（比較可能 ${compared} ターン中 実機一致 ${matched} ターン = ${rate}%）`
  );
  console.log(`出力ファイル: ${opts.inplace ? tracesPath : outPath}`);
}

async function main() {
  const args = process.argv.slice(2);
  const opts = {
    loadoutSpec: null,
    url: null,
    profile: "unoeins",
    profileExplicit: false,
    runs: 1000,
    seed: 1,
    datasetId: null,
    name: null,
    aiSpec: null,
    enrichTarget: null,
    inplace: false,
    listLoadouts: false,
    listDatasets: false,
  };

  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    if (a === "-h" || a === "--help") {
      printHelp();
      return;
    } else if (a === "--list-loadouts") {
      opts.listLoadouts = true;
    } else if (a === "--list-datasets") {
      opts.listDatasets = true;
    } else if (a === "--inplace") {
      opts.inplace = true;
    } else if (a === "-l" || a === "--loadout") {
      opts.loadoutSpec = args[++i];
    } else if (a === "--url") {
      opts.url = args[++i];
    } else if (a === "-p" || a === "--profile") {
      opts.profile = normalizeProfile(args[++i]);
      opts.profileExplicit = true;
    } else if (a === "-n" || a === "--runs") {
      opts.runs = Math.max(0, Number(args[++i] ?? 1000));
    } else if (a === "-s" || a === "--seed") {
      opts.seed = Number(args[++i] ?? 1) >>> 0;
    } else if (a === "-d" || a === "--dataset") {
      opts.datasetId = args[++i];
    } else if (a === "--name") {
      opts.name = args[++i];
    } else if (a === "--ai") {
      opts.aiSpec = args[++i];
    } else if (a === "--enrich") {
      opts.enrichTarget = args[++i];
    } else {
      throw new Error(`不明なオプション: ${a}（--help を参照してください）`);
    }
  }

  if (opts.listLoadouts) {
    const store = loadLoadoutStore();
    console.log("=== 連携済み編成一覧 ===");
    console.log(
      `  [current] ${store.current ? store.current.name || "現在編成" : "（未保存）"}`
    );
    (store.saved || []).forEach((s, idx) => {
      console.log(`  [${idx}] ${s.name || "(無題)"} (profile=${s.profile || "unoeins"})`);
    });
    return;
  }

  if (opts.listDatasets) {
    const root = path.join(ROOT, "data", "datasets");
    const dirs = fs.existsSync(root) ? fs.readdirSync(root).sort().reverse() : [];
    console.log(`=== データセット一覧（${dirs.length} 件） ===`);
    for (const id of dirs) {
      const mp = path.join(root, id, "meta.json");
      if (!fs.existsSync(mp)) continue;
      const m = JSON.parse(fs.readFileSync(mp, "utf8"));
      console.log(
        `  ${id} [${m.source || "?"}] runs=${m.completed_runs || 0} / turns=${m.total_turns || 0} / ${m.name || ""}`
      );
    }
    return;
  }

  if (opts.enrichTarget) {
    await runEnrich(opts);
  } else {
    await runSeedSweep(opts);
  }
}

main().catch((err) => {
  console.error("エラー:", err?.message || err);
  process.exit(1);
});
