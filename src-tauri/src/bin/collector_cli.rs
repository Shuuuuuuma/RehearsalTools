//! ヘッドレス実機リハーサル観戦トレース収集 CLI（GakumasDataCollector）．
//!
//! Tauri GUI ウィンドウを開かず，ターミナルから直接学マス（PC 版）のリハーサルを
//! スキップ OFF で連続自動周回し，1 ターンごとの詳細トレース（traces.jsonl）と
//! 結果画面の検算スコア（runs.jsonl / results.csv）を収集する．

#![allow(dead_code)]

#[path = "../collector.rs"]
mod collector;
#[path = "../config.rs"]
mod config;
#[path = "../dashboard.rs"]
mod dashboard;
#[path = "../detector.rs"]
mod detector;
#[path = "../gkdata.rs"]
mod gkdata;
#[path = "../imgproc.rs"]
mod imgproc;
#[path = "../ocr.rs"]
mod ocr;
#[path = "../paths.rs"]
mod paths;
#[path = "../runner.rs"]
mod runner;
#[path = "../session.rs"]
mod session;
#[path = "../storage.rs"]
mod storage;
#[path = "../watcher.rs"]
mod watcher;
#[path = "../winapi.rs"]
mod winapi;
#[path = "../winocr.rs"]
mod winocr;

use std::fs;
use std::io::{self, BufRead};
use std::sync::Arc;
use std::thread;

use serde_json::{json, Value};

use crate::collector::{CollectStartReq, DataCollector, StageCollectPlan};

fn print_help() {
    println!(
        "\
学マス 実機リハーサル観戦トレース収集 CLI (GakumasDataCollector)

使い方:
  GakumasDataCollector [オプション]

主なオプション:
  -n, --iterations <N>       周回数（0 = 中断するまで無限周回，既定: 0）
  -w, --watch <1,2,3>        観戦してトレースを取るステージ（例: 1 / 3 / 1,2,3，既定: 1）
      --slots <C1,C2,C3>     各ステージの対象枠 1〜3（例: 1,1,1，既定: 1,1,1）
  -l, --loadout <名前/番号>  保存済み編成（または current / JSON ファイルパス）を観戦ステージに適用
      --s1 <名前/番号>       ステージ 1 用の保存済み編成を個別指定
      --s2 <名前/番号>       ステージ 2 用の保存済み編成を個別指定
      --s3 <名前/番号>       ステージ 3 用の保存済み編成を個別指定
      --cards <ID,ID,...>    編成カード ID をカンマ区切りで直接指定
      --plan <plan>          --cards 指定時に基本カードを自動補完するプラン（sense / logic / anomaly）
      --idol <ID>            アイドル ID（カード画像フォールバック用，例: 1〜13）
  -d, --dataset <ID>         既存データセットに追記する場合のデータセット ID
      --name <ラベル>        新規データセットの表示名
      --save-frames          各ターン確定時のゲーム画面 PNG を turns/ に保存する
      --no-skip-unwatched    観戦対象外ステージでスキップボタンを押さずに通過を待つ
      --probe                収集は行わず，現在のゲーム画面で手札認識＆HUD OCR テストを 1 回実行
      --list-loadouts        連携済みの保存済み編成一覧を表示して終了
      --list-datasets        収集済みデータセット一覧を表示して終了
  -h, --help                 このヘルプを表示

実行中の安全停止:
  ターミナルで `q` を入力して Enter を押すと，安全に中断して統計・メタ情報を保存します．
  （1 周完了ごとに JSONL へ即時フラッシュされるため，Ctrl+C で止めても完了分は保持されます）"
    );
}

fn resolve_loadout_spec(spec: &str, store: &Value) -> Result<Value, String> {
    let trimmed = spec.trim();
    if trimmed.eq_ignore_ascii_case("current") {
        if store["current"].is_object() {
            return Ok(store["current"].clone());
        }
        return Err("現在編成（current）がまだシミュレーターから連携されていません".into());
    }
    // ファイルパスとして存在する場合
    let p = std::path::Path::new(trimmed);
    if p.is_file() {
        let txt = fs::read_to_string(p).map_err(|e| format!("編成ファイル読込失敗: {e}"))?;
        let val: Value = serde_json::from_str(&txt).map_err(|e| format!("編成 JSON 解析失敗: {e}"))?;
        if val.is_array() {
            return val
                .as_array()
                .and_then(|a| a.first().cloned())
                .ok_or_else(|| "編成配列が空です".into());
        }
        return Ok(val);
    }
    let saved = store["saved"].as_array().cloned().unwrap_or_default();
    if let Ok(idx) = trimmed.parse::<usize>() {
        if let Some(found) = saved.get(idx) {
            return Ok(found.clone());
        }
    }
    if let Some(found) = saved
        .iter()
        .find(|item| item["name"].as_str().is_some_and(|n| n == trimmed || n.contains(trimmed)))
    {
        return Ok(found.clone());
    }
    Err(format!(
        "保存済み編成「{trimmed}」が見つかりません（--list-loadouts で一覧を確認してください）"
    ))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut iterations: i64 = 0;
    let mut watch_flags = [true, false, false];
    let mut watch_explicit = false;
    let mut slots = [1usize, 1, 1];
    let mut global_loadout: Option<String> = None;
    let mut stage_loadout_specs: [Option<String>; 3] = [None, None, None];
    let mut explicit_cards: Vec<i64> = Vec::new();
    let mut explicit_plan = String::new();
    let mut explicit_idol: Option<String> = None;
    let mut dataset_id: Option<String> = None;
    let mut dataset_name: Option<String> = None;
    let mut save_frames = false;
    let mut skip_unwatched = true;
    let mut do_probe = false;
    let mut list_loadouts = false;
    let mut list_datasets = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_help();
                return;
            }
            "--list-loadouts" => list_loadouts = true,
            "--list-datasets" => list_datasets = true,
            "--probe" => do_probe = true,
            "--save-frames" => save_frames = true,
            "--no-skip-unwatched" => skip_unwatched = false,
            "-n" | "--iterations" => {
                i += 1;
                iterations = args
                    .get(i)
                    .and_then(|v| v.parse::<i64>().ok())
                    .unwrap_or_else(|| {
                        eprintln!("エラー: --iterations には 0 以上の整数を指定してください");
                        std::process::exit(2);
                    })
                    .max(0);
            }
            "-w" | "--watch" => {
                i += 1;
                watch_flags = [false, false, false];
                watch_explicit = true;
                for part in args.get(i).map(String::as_str).unwrap_or("").split(',') {
                    if let Ok(st) = part.trim().trim_start_matches(['s', 'S']).parse::<usize>() {
                        if (1..=3).contains(&st) {
                            watch_flags[st - 1] = true;
                        }
                    }
                }
            }
            "--slot" | "--slots" => {
                i += 1;
                let parts: Vec<usize> = args
                    .get(i)
                    .map(String::as_str)
                    .unwrap_or("1")
                    .split(',')
                    .filter_map(|p| p.trim().trim_start_matches(['c', 'C']).parse::<usize>().ok())
                    .map(|v| v.clamp(1, 3))
                    .collect();
                if parts.len() == 1 {
                    slots = [parts[0], parts[0], parts[0]];
                } else {
                    for (k, &v) in parts.iter().take(3).enumerate() {
                        slots[k] = v;
                    }
                }
            }
            "-l" | "--loadout" => {
                i += 1;
                global_loadout = args.get(i).cloned();
            }
            "--s1" => {
                i += 1;
                stage_loadout_specs[0] = args.get(i).cloned();
            }
            "--s2" => {
                i += 1;
                stage_loadout_specs[1] = args.get(i).cloned();
            }
            "--s3" => {
                i += 1;
                stage_loadout_specs[2] = args.get(i).cloned();
            }
            "--cards" => {
                i += 1;
                explicit_cards = args
                    .get(i)
                    .map(String::as_str)
                    .unwrap_or("")
                    .split(',')
                    .filter_map(|p| p.trim().parse::<i64>().ok())
                    .filter(|&x| x > 0)
                    .collect();
            }
            "--plan" => {
                i += 1;
                explicit_plan = args.get(i).cloned().unwrap_or_default();
            }
            "--idol" => {
                i += 1;
                explicit_idol = args.get(i).cloned();
            }
            "-d" | "--dataset" => {
                i += 1;
                dataset_id = args.get(i).cloned();
            }
            "--name" => {
                i += 1;
                dataset_name = args.get(i).cloned();
            }
            other => {
                eprintln!("不明なオプション: {other}（--help を参照してください）");
                std::process::exit(2);
            }
        }
        i += 1;
    }

    let store = collector::load_loadout_store();

    if list_loadouts {
        println!("=== 連携済み編成一覧（{}） ===", paths::collector_loadouts_path().display());
        if store["current"].is_object() {
            let (cids, _) = collector::extract_deck_from_loadout_entry(&store["current"]);
            println!(
                "  [current] {}（カード {} 枚 / stage={}）",
                store["current"]["name"].as_str().unwrap_or("現在編成"),
                cids.len(),
                store["current"]["stage_name"].as_str().unwrap_or("-")
            );
        } else {
            println!("  [current] （未連携）");
        }
        if let Some(arr) = store["saved"].as_array() {
            for (idx, item) in arr.iter().enumerate() {
                let (cids, _) = collector::extract_deck_from_loadout_entry(item);
                println!(
                    "  [{idx}] {}（カード {} 枚 / plan={}）",
                    item["name"].as_str().unwrap_or("(無題)"),
                    cids.len(),
                    item["plan"].as_str().unwrap_or("-")
                );
            }
        }
        for st in 1..=3 {
            let b = &store["stage_bindings"][st.to_string()];
            if b.is_object() {
                println!(
                    "  ステージ{st} 既定紐付け: {}",
                    b["name"].as_str().unwrap_or("設定あり")
                );
            }
        }
        return;
    }

    if list_datasets {
        let list = collector::list_datasets();
        println!("=== データセット一覧（{} 件 / {}） ===", list.len(), paths::datasets_dir().display());
        for d in list {
            println!(
                "  {} [{}] 周回={} / 累計ターン={} / {}",
                d["id"].as_str().unwrap_or("?"),
                d["source"].as_str().unwrap_or("?"),
                d["completed_runs"].as_i64().unwrap_or(0),
                d["total_turns"].as_i64().unwrap_or(0),
                d["name"].as_str().unwrap_or("")
            );
        }
        return;
    }

    // --s1 / --s2 / --s3 が指定されていて --watch 未指定なら指定ステージを観戦対象にする
    if !watch_explicit && stage_loadout_specs.iter().any(|s| s.is_some()) {
        for idx in 0..3 {
            watch_flags[idx] = stage_loadout_specs[idx].is_some();
        }
    }

    let config = Arc::new(config::ConfigStore::new());
    let collector_engine = DataCollector::new(config, None);

    if !explicit_plan.is_empty() && !explicit_cards.is_empty() {
        for bid in collector::default_cards_for_plan(&explicit_plan) {
            if !explicit_cards.contains(&bid) && !explicit_cards.contains(&(bid + 1)) {
                explicit_cards.push(bid);
            }
        }
    }

    if do_probe {
        let first_stage = watch_flags.iter().position(|&w| w).unwrap_or(0);
        let mut probe_cards = if !explicit_cards.is_empty() {
            Some(explicit_cards.clone())
        } else {
            None
        };
        let mut probe_idol = explicit_idol.clone();
        if let Some(spec) = stage_loadout_specs[first_stage]
            .as_deref()
            .or(global_loadout.as_deref())
        {
            match resolve_loadout_spec(spec, &store) {
                Ok(lo) => {
                    let (cids, iid) = collector::extract_deck_from_loadout_entry(&lo);
                    if probe_cards.is_none() {
                        probe_cards = Some(cids);
                    }
                    if probe_idol.is_none() {
                        probe_idol = iid;
                    }
                }
                Err(e) => {
                    eprintln!("エラー: {e}");
                    std::process::exit(1);
                }
            }
        }
        match collector_engine.probe(first_stage, probe_cards, probe_idol) {
            Ok(res) => {
                if let Some(png) = collector_engine.preview_png() {
                    let p = paths::data_dir().join("collector_probe_preview.png");
                    let _ = fs::create_dir_all(paths::data_dir());
                    let _ = fs::write(&p, png);
                    println!("プレビュー画像を保存しました: {}", p.display());
                }
                println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
            }
            Err(e) => {
                eprintln!("認識テスト失敗: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    // ステージ別収集プラン構築
    let mut stage_plans: Vec<StageCollectPlan> = Vec::with_capacity(3);
    for idx in 0..3 {
        let watch = watch_flags[idx];
        let spec = stage_loadout_specs[idx]
            .as_deref()
            .or(if watch { global_loadout.as_deref() } else { None });
        let resolved_lo = if let Some(sp) = spec {
            match resolve_loadout_spec(sp, &store) {
                Ok(lo) => Some(lo),
                Err(e) => {
                    eprintln!("エラー: {e}");
                    std::process::exit(1);
                }
            }
        } else {
            let bound = &store["stage_bindings"][(idx + 1).to_string()];
            if bound.is_object() {
                Some(bound.clone())
            } else if watch && store["current"].is_object() {
                Some(store["current"].clone())
            } else {
                None
            }
        };

        let (mut card_ids, mut idol_id) = resolved_lo
            .as_ref()
            .map(collector::extract_deck_from_loadout_entry)
            .unwrap_or_default();
        if !explicit_cards.is_empty() && watch {
            card_ids = explicit_cards.clone();
        }
        if explicit_idol.is_some() && watch {
            idol_id = explicit_idol.clone();
        }
        let loadout_meta = resolved_lo.or_else(|| {
            (!card_ids.is_empty()).then(|| {
                json!({
                    "name": "CLI指定編成",
                    "plan": explicit_plan,
                    "idol_id": idol_id,
                    "card_ids": card_ids,
                })
            })
        });
        stage_plans.push(StageCollectPlan {
            watch,
            target_slot: slots[idx],
            card_ids,
            idol_id,
            loadout_meta,
        });
    }

    let stages_arr: [StageCollectPlan; 3] = stage_plans.try_into().unwrap();
    let req = CollectStartReq {
        iterations,
        dataset_id,
        dataset_name,
        stages: stages_arr,
        save_turn_frames: Some(save_frames),
        skip_unwatched_stages: Some(skip_unwatched),
    };

    // 標準入力で `q` + Enter を受け取ったら安全中断
    {
        let c_abort = collector_engine.clone();
        thread::spawn(move || {
            let stdin = io::stdin();
            for line in stdin.lock().lines().map_while(Result::ok) {
                let cmd = line.trim();
                if cmd.eq_ignore_ascii_case("q") || cmd.eq_ignore_ascii_case("quit") || cmd.eq_ignore_ascii_case("stop") {
                    c_abort.abort();
                    break;
                }
            }
        });
    }

    println!("ヒント: 安全に中断するには `q` を入力して Enter を押してください．");
    match collector_engine.run_blocking(req) {
        Ok(st) => {
            if let Some(dsid) = st["dataset_id"].as_str() {
                let ds = collector::DatasetHandle::at(dsid);
                println!(
                    "収集完了: {} 周 / 累計 {} ターン\n出力先: {}",
                    st["completed_iterations"].as_i64().unwrap_or(0),
                    st["total_turns_recorded"].as_i64().unwrap_or(0),
                    ds.traces_jsonl.display()
                );
            }
        }
        Err(e) => {
            eprintln!("収集エラー: {e}");
            std::process::exit(1);
        }
    }
}
