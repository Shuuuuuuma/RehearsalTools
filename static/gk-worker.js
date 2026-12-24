/* Gakumas Local Simulator WebWorker (with CalibratedStrategy support) */
let gk = null;
let invS = Object.create(null);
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
    invS = Object.create(null);
    for (const [k, v] of Object.entries(gk.engine.S)) invS[v] = k;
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
    return;
  }

  // 1 ターンごとの詳細トレース収集バッチ（シード連続大量試行）
  if (type === "trace_batch") {
    const {
      runId,
      datasetId,
      profile = "unoeins",
      stage,
      loadout,
      loadoutName = "現在編成",
      startSeed = 1,
      startIteration = 1,
      count = 25,
      strategyName = "HeuristicStrategy",
      aiProfile = null,
    } = msg;
    canceledBatches.delete(runId);
    const cfg = buildConfig(stage, loadout);
    const engine = new gk.engine.StageEngine(cfg, null);
    const strategy = createStrategy(engine, strategyName, aiProfile);
    engine.strategy = strategy;
    const S = gk.engine.S;
    const skipBuffs = new Set([
      "logs", "graphData", "stamina", "genki", "score", "turnsElapsed", "turnsRemaining",
      "turnTypes", "cardMap", "deckCards", "handCards", "discardedCards", "removedCards",
      "heldCards", "pDrinks", "effects", "turn",
    ]);
    const cname = (id) => (id > 0 ? gk.data.SkillCards.getById(id)?.name || `Card#${id}` : "パス");
    const isUpg = (id) => !!gk.data.SkillCards.getById(id)?.upgraded;

    const traces = [];
    const runs = [];
    try {
      for (let r = 0; r < count; r++) {
        if (canceledBatches.has(runId)) break;
        const seed = (startSeed + r) >>> 0;
        const iteration = startIteration + r;
        const ts = new Date().toISOString();
        gk.engine.resetRand(seed);
        const rawRun = await new gk.engine.StagePlayer(engine, strategy).play();
        const fr = gk.simUtils.formatRun(rawRun);

        let runningScore = 0;
        const runningState = Object.create(null);
        let curTurn = 0, curType = null, curMult = null, actionInTurn = 0;
        const decs = [];

        for (const entry of fr.logs || []) {
          if (entry.logType === "startTurn") {
            curTurn = entry.data.num;
            curType = entry.data.type;
            curMult = entry.data.multiplier;
            actionInTurn = 0;
          } else if (entry.logType === "diff") {
            const fn = invS[entry.data.field];
            if (fn) runningState[fn] = entry.data.next;
            if (entry.data.field === S.score) runningScore = Number(entry.data.next) || 0;
          } else if (entry.logType === "hand") {
            const d = entry.data;
            const decoded = { ...runningState };
            for (const [k, v] of Object.entries(d.state || {})) {
              if (k !== "turn") decoded[invS[Number(k)] || k] = v;
            }
            const tInfo = d.state?.turn || {};
            const hcs = d.handCards || [];
            const evs = d.scores || [];
            const sel = d.selectedIndex;
            const buffs = {};
            for (const [bk, bv] of Object.entries(decoded)) {
              if (skipBuffs.has(bk) || bv == null) continue;
              if (typeof bv === "number" && bv === 0) continue;
              if (typeof bv === "string" && (bv === "none" || bv === "")) continue;
              if (Array.isArray(bv) && bv.length === 0) continue;
              buffs[bk] = bv;
            }
            decs.push({
              turn: curTurn || (tInfo.elapsed != null ? tInfo.elapsed + 1 : decs.length + 1),
              action_in_turn: actionInTurn++,
              remaining_turns: tInfo.remaining ?? null,
              turn_type: curType || (tInfo.types ? tInfo.types[tInfo.elapsed || 0] : null),
              multiplier: curMult ?? tInfo.multiplier ?? null,
              hand: hcs.map((hc, idx) => ({
                index: idx, card_id: hc.id, name: cname(hc.id), upgraded: isUpg(hc.id), c11n: hc.c11n || null,
              })),
              candidate_evals: hcs.map((hc, idx) => ({
                index: idx, card_id: hc.id, name: cname(hc.id),
                eval_score: evs[idx] != null && Number.isFinite(evs[idx]) ? Math.round(evs[idx]) : null,
                selected: idx === sel,
              })),
              chosen_card: sel != null && hcs[sel]
                ? {
                    index: sel, card_id: hcs[sel].id, name: cname(hcs[sel].id),
                    eval_score: evs[sel] != null && Number.isFinite(evs[sel]) ? Math.round(evs[sel]) : null,
                  }
                : { index: -1, card_id: 0, name: "パス（メンタル休憩）", eval_score: null },
              stamina: decoded.stamina ?? null,
              genki: decoded.genki ?? 0,
              buffs,
              score_before: runningScore,
            });
          }
        }
        const finalScore = Number(fr.score) || runningScore;
        for (let idx = 0; idx < decs.length; idx++) {
          const dec = decs[idx];
          const scoreAfter = idx + 1 < decs.length ? decs[idx + 1].score_before : finalScore;
          traces.push({
            dataset_id: datasetId,
            source: "sim",
            profile,
            iteration,
            timestamp: ts,
            stage: 1,
            slot: 1,
            seed,
            run_uid: `${datasetId}-${String(iteration).padStart(6, "0")}`,
            loadout_name: loadoutName,
            turn: dec.turn,
            action_in_turn: dec.action_in_turn,
            remaining_turns: dec.remaining_turns,
            turn_type: dec.turn_type,
            multiplier: dec.multiplier != null ? Math.round(dec.multiplier * 1000) / 1000 : null,
            hand: dec.hand,
            candidate_evals: dec.candidate_evals,
            chosen_card: dec.chosen_card,
            state: { stamina: dec.stamina, genki: dec.genki, buffs: dec.buffs },
            score_before: dec.score_before,
            score_delta: scoreAfter - dec.score_before,
            score_after: scoreAfter,
            final_score: finalScore,
          });
        }
        runs.push({
          dataset_id: datasetId,
          source: "sim",
          profile,
          iteration,
          timestamp: ts,
          loadout_name: loadoutName,
          seed,
          final_score: finalScore,
          turns_recorded: decs.length,
          chosen_cards: decs.map((d) => d.chosen_card.card_id),
          chosen_card_names: decs.map((d) => d.chosen_card.name),
        });
      }
    } finally {
      gk.engine.resetRand(Math.floor(Math.random() * 2 ** 32));
    }
    postMessage({
      type: "trace_batch_result",
      runId,
      traces,
      runs,
      canceled: canceledBatches.has(runId),
    });
    canceledBatches.delete(runId);
    return;
  }

  // 実機観戦トレース配列に対して候補評価値（candidate_evals）をシャドウ算出
  if (type === "shadow_eval_traces") {
    const { runId, stage, loadout, records, strategyName = "HeuristicStrategy", aiProfile = null } = msg;
    const cfg = buildConfig(stage, loadout);
    const engine = new gk.engine.StageEngine(cfg, null);
    const strategy = createStrategy(engine, strategyName, aiProfile);
    engine.strategy = strategy;
    const S = gk.engine.S;
    const out = [];

    for (const rec of records || []) {
      engine.logger.reset();
      let st = engine.getInitialState();
      st = engine.startStage(st);
      const totalTurns = (st[S.turnTypes] || []).length || 12;
      if (rec.remaining_turns != null) {
        const rem = Math.max(1, Math.min(totalTurns, Number(rec.remaining_turns)));
        st[S.turnsRemaining] = rem;
        st[S.turnsElapsed] = Math.max(0, totalTurns - rem);
      } else if (rec.turn != null) {
        const el = Math.max(0, Math.min(totalTurns - 1, Number(rec.turn) - 1));
        st[S.turnsElapsed] = el;
        st[S.turnsRemaining] = Math.max(1, totalTurns - el);
      }
      if (rec.turn_type && Array.isArray(st[S.turnTypes])) {
        st[S.turnTypes] = [...st[S.turnTypes]];
        st[S.turnTypes][st[S.turnsElapsed]] = rec.turn_type;
      }
      if (rec.state?.stamina != null) st[S.stamina] = Number(rec.state.stamina);
      if (rec.state?.genki != null) st[S.genki] = Number(rec.state.genki);
      if (rec.score_before != null) st[S.score] = Number(rec.score_before);
      st[S.cardUsesRemaining] = 1;
      for (const [bk, bv] of Object.entries(rec.state?.buffs || {})) {
        if (S[bk] != null && bv != null) st[S[bk]] = bv;
      }
      const usedRefs = new Set();
      const handRefs = [];
      st[S.cardMap] = [...st[S.cardMap]];
      for (const hc of rec.hand || []) {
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
      if (!lastHand) {
        out.push(rec);
        continue;
      }
      const evals = (rec.hand || []).map((hc, idx) => {
        const sc = lastHand.scores?.[idx];
        return {
          index: idx,
          card_id: hc.card_id,
          name: hc.name || gk.data.SkillCards.getById(hc.card_id)?.name || `Card#${hc.card_id}`,
          eval_score: sc != null && Number.isFinite(sc) ? Math.round(sc) : null,
          sim_selected: idx === lastHand.selectedIndex,
        };
      });
      const simPick = lastHand.selectedIndex != null && evals[lastHand.selectedIndex]
        ? evals[lastHand.selectedIndex].card_id
        : 0;
      const realPick = rec.chosen_card?.card_id ?? null;
      out.push({
        ...rec,
        candidate_evals: evals,
        sim_recommended_card_id: simPick,
        sim_match_real: realPick != null ? simPick === realPick : null,
      });
    }
    postMessage({ type: "shadow_eval_result", runId, records: out });
    return;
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
