/* Gakumas Local Simulator WebWorker (with CalibratedStrategy support) */
let gk = null;
let loadedEngineScript = null;
const simulations = new Map();
const canceledBatches = new Set();
let queue = Promise.resolve();

function buildConfig(stage, loadout) {
  return gk.loadout.stageConfigFor(stage, loadout);
}

function hasCustomAi(aiProfile) {
  if (!aiProfile) return false;
  const w = aiProfile.weights || {};
  const weightChanged = ["buff", "score", "stamina", "hand", "cardsUsed"].some(
    (k) => w[k] != null && Math.abs(Number(w[k]) - 1) > 1e-6
  );
  const cp = aiProfile.cardPriority || {};
  const cardChanged = Object.values(cp).some((v) => v != null && Math.abs(Number(v) - 100) > 1e-6);
  return weightChanged || cardChanged;
}

function createStrategy(engine, strategyName, aiProfile) {
  if (!hasCustomAi(aiProfile)) {
    return new gk.engine.STRATEGIES[strategyName || "HeuristicStrategy"](engine);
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
      if (m != null) {
        return { ...f, score: Math.round(f.score * m) };
      }
      return f;
    }
  }
  return new CalibratedStrategy(engine);
}

function createSimulationWithProfile(cfg, linkConfigs, strategyName, aiProfile) {
  if (!hasCustomAi(aiProfile)) {
    return gk.simCore.createSimulation(cfg, linkConfigs, strategyName);
  }
  const engine = new gk.engine.StageEngine(cfg, linkConfigs);
  const strategy = createStrategy(engine, strategyName, aiProfile);
  engine.strategy = strategy;
  const listenerData = engine.listenerManager?.registerListeners ? engine.listenerManager.registerListeners() : {};

  let totalScore = 0;
  let averageScore = 0;
  let minRun, averageRun, maxRun;
  const scores = [];
  const graph = gk.simUtils.createGraphAverage();
  const cardUsage = { numRuns: 0, turns: [] };
  const scoreStats = { numRuns: 0, turns: [] };

  async function run(numRuns) {
    for (let i = 0; i < numRuns; i++) {
      const result = await new gk.engine.StagePlayer(engine, strategy).play();
      if (!minRun || result.score < minRun.score) minRun = result;
      if (!maxRun || result.score > maxRun.score) maxRun = result;
      totalScore += result.score;
      averageScore = Math.round(totalScore / (scores.length + 1));
      if (!averageRun || Math.abs(result.score - averageScore) < Math.abs(averageRun.score - averageScore)) {
        averageRun = result;
      }
      scores.push(result.score);
      graph.add(result.graphData);
      gk.simUtils.accumulateCardUsage(result.logs, cardUsage, result.score);
      gk.simUtils.accumulateScoreStats(result.logs, scoreStats);
    }
  }

  function result() {
    return {
      ...graph.result(),
      minRun: gk.simUtils.formatRun(minRun),
      averageRun: gk.simUtils.formatRun(averageRun),
      maxRun: gk.simUtils.formatRun(maxRun),
      averageScore,
      scores,
      cardUsage,
      scoreStats,
      listenerData,
    };
  }

  return { run, result };
}

async function scoreWithSeed(cfg, linkConfigs, strategyName, aiProfile, seed, count) {
  const engine = new gk.engine.StageEngine(cfg, linkConfigs);
  const strategy = createStrategy(engine, strategyName, aiProfile);
  engine.strategy = strategy;
  try {
    const scores = [];
    for (let r = 0; r < count; r++) {
      gk.engine.resetRand((seed + r + 1) >>> 0);
      scores.push((await new gk.engine.StagePlayer(engine, strategy).play()).score);
    }
    return scores;
  } finally {
    gk.engine.resetRand(Math.floor(Math.random() * 2 ** 32));
  }
}

function summarize(scores) {
  const sorted = [...scores].sort((a, b) => a - b);
  const avg = Math.round(sorted.reduce((a, b) => a + b, 0) / sorted.length);
  const q = (p) => {
    const i = (sorted.length - 1) * p, lo = Math.floor(i), hi = Math.ceil(i);
    return Math.round(sorted[lo] + (sorted[hi] - sorted[lo]) * (i - lo));
  };
  return { avg, q1: q(0.25), median: q(0.5), q3: q(0.75), min: sorted[0], max: sorted[sorted.length - 1] };
}

async function handle(msg) {
  const { type } = msg;
  if (type === "init") {
    const useUnoeins = msg.profile !== "ris" && msg.profile !== "koyoota" && msg.profile !== "sim-patch";
    const scriptPath = useUnoeins ? "/gk-engine-unoeins.js" : "/gk-engine-ris.js";
    if (loadedEngineScript !== scriptPath) {
      importScripts(scriptPath);
      loadedEngineScript = scriptPath;
    }
    simulations.clear();
    const factory = useUnoeins ? self.createGkRuntimeUnoeins : self.createGkRuntimeRis;
    gk = factory(msg.csvMap || {});
    postMessage({ type: "ready", id: msg.id });
    return;
  }
  if (!gk) throw new Error("エンジンが初期化されていません");

  if (type === "sim_start") {
    const { runId, stage, loadout, linkLoadouts, strategyName = "HeuristicStrategy", aiProfile = null } = msg;
    const cfg = buildConfig(stage, loadout);
    const linkConfigs = Array.isArray(linkLoadouts) && linkLoadouts.length
      ? linkLoadouts.map((lo) => buildConfig(stage, lo))
      : null;
    simulations.set(runId, createSimulationWithProfile(cfg, linkConfigs, strategyName, aiProfile));
    return;
  }

  if (type === "sim_cancel") {
    simulations.delete(msg.runId);
    canceledBatches.add(msg.runId);
    return;
  }

  if (type === "sim_chunk") {
    const sim = simulations.get(msg.runId);
    if (!sim) return;
    await sim.run(msg.numRuns);
    postMessage({ type: "sim_chunk_done", runId: msg.runId, numRuns: msg.numRuns });
    return;
  }

  if (type === "sim_finish") {
    const sim = simulations.get(msg.runId);
    if (!sim) return;
    const result = sim.result();
    simulations.delete(msg.runId);
    postMessage({ type: "sim_result", runId: msg.runId, result });
    return;
  }

  if (type === "score_batch") {
    const { runId, stage, items, seed, runsPerCandidate, strategyName = "HeuristicStrategy", aiProfile = null } = msg;
    canceledBatches.delete(runId);
    const out = [];
    for (let i = 0; i < items.length; i++) {
      if (canceledBatches.has(runId)) break;
      const item = items[i];
      const cfg = buildConfig(stage, item.loadout);
      const scores = await scoreWithSeed(cfg, null, strategyName, item.aiProfile ?? aiProfile, seed, runsPerCandidate);
      const st = summarize(scores);
      out.push({ key: item.key, id: item.id, ...st });
      postMessage({ type: "batch_progress", runId, done: i + 1, total: items.length });
    }
    postMessage({ type: "batch_result", runId, results: out, canceled: canceledBatches.has(runId) });
    canceledBatches.delete(runId);
    return;
  }

  // 実測スコア分布に近づく AI プロファイル候補を並列評価
  if (type === "calibrate_batch") {
    const { runId, stage, loadout, candidates, seed, runsPerCandidate, strategyName = "HeuristicStrategy" } = msg;
    canceledBatches.delete(runId);
    const cfg = buildConfig(stage, loadout);
    const out = [];
    for (let i = 0; i < candidates.length; i++) {
      if (canceledBatches.has(runId)) break;
      const cand = candidates[i];
      const scores = await scoreWithSeed(cfg, null, strategyName, cand.aiProfile, seed, runsPerCandidate);
      const st = summarize(scores);
      out.push({ key: cand.key, aiProfile: cand.aiProfile, ...st });
      postMessage({ type: "batch_progress", runId, done: i + 1, total: candidates.length });
    }
    postMessage({ type: "batch_result", runId, results: out, canceled: canceledBatches.has(runId) });
    canceledBatches.delete(runId);
  }
}

self.addEventListener("message", ({ data }) => {
  if (data?.type === "sim_cancel") {
    simulations.delete(data.runId);
    canceledBatches.add(data.runId);
    return;
  }
  queue = queue.then(() =>
    handle(data).catch((err) => {
      simulations.delete(data?.runId);
      postMessage({ type: "error", runId: data?.runId, id: data?.id, message: err?.message || String(err) });
    })
  );
});
