//! 自前シミュレータ構築向け データ収集エンジン（実機リハーサル観戦 1 ターントレース収集 ＆ JSONL データセット管理）．
//!
//! - 学マス実機のリハーサルを「スキップ OFF（観戦）」で連続自動周回し，
//!   各ターンの手札・選択カード・残りターン・属性・現在スコア・獲得スコア・体力・元気・バフ状態と，
//!   結果画面の検算済み確定スコアを紐付けて `data/datasets/<dataset_id>/traces.jsonl` へストリーム追記する．
//! - あわせてシミュレータ側のシード連続大量試行トレースも同じ統一 JSONL スキーマで保存・閲覧できる．

use std::collections::{HashMap, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::Local;
use image::{imageops, imageops::FilterType, RgbImage};
use regex::Regex;
use serde_json::{json, Map, Value};

use crate::config::{f, point, region, regions, s, ConfigStore};
use crate::detector::{lineup_distance, visible, Checks, ScreenDetector};
use crate::imgproc::crop_rel;
use crate::ocr::{OcrEngine, ResultReader};
use crate::runner::{fmt_int, OnResult};
use crate::watcher::{diff_single_removed, CardTemplate, DetectedCard, HandWatcher};
use crate::{dashboard, gkdata, paths, session, winapi, winocr};

static DATASET_WRITE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug)]
pub struct CardMeta {
    pub id: i64,
    pub name: String,
    pub upgraded: bool,
    #[allow(dead_code)]
    pub card_type: String,
    pub plan: String,
    pub source_type: String,
}

/// 同梱・キャッシュ済みの `skill_cards.csv` からカード名・強化状態・初期デッキ情報を引く辞書．
pub fn card_catalog() -> &'static HashMap<i64, CardMeta> {
    static CATALOG: OnceLock<HashMap<i64, CardMeta>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let mut map = HashMap::new();
        for prof in ["unoeins", "koyoota", "ris"] {
            let bundle = gkdata::csv_bundle(Some(prof));
            let Some(csv_text) = bundle["files"]["skill_cards.csv"].as_str() else {
                continue;
            };
            let mut rdr = csv::ReaderBuilder::new()
                .flexible(true)
                .from_reader(csv_text.as_bytes());
            let headers = rdr.headers().ok().cloned();
            let idx_of = |name: &str| -> Option<usize> {
                headers.as_ref().and_then(|h| h.iter().position(|c| c == name))
            };
            let (Some(i_id), Some(i_name)) = (idx_of("id"), idx_of("name")) else {
                continue;
            };
            let i_upg = idx_of("upgraded");
            let i_type = idx_of("type");
            let i_plan = idx_of("plan");
            let i_src = idx_of("sourceType");

            for rec in rdr.records().flatten() {
                let Some(id) = rec.get(i_id).and_then(|v| v.trim().parse::<i64>().ok()) else {
                    continue;
                };
                if id <= 0 || map.contains_key(&id) {
                    continue;
                }
                let name = rec.get(i_name).unwrap_or("").trim().to_string();
                let upgraded = i_upg
                    .and_then(|i| rec.get(i))
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
                let card_type = i_type.and_then(|i| rec.get(i)).unwrap_or("").trim().to_string();
                let plan = i_plan.and_then(|i| rec.get(i)).unwrap_or("").trim().to_string();
                let source_type = i_src.and_then(|i| rec.get(i)).unwrap_or("").trim().to_string();
                map.insert(
                    id,
                    CardMeta {
                        id,
                        name,
                        upgraded,
                        card_type,
                        plan,
                        source_type,
                    },
                );
            }
        }
        map
    })
}

/// 指定プランの基本カード（未強化の初期デッキカード）ID 一覧を返す．
pub fn default_cards_for_plan(plan: &str) -> Vec<i64> {
    let mut ids: Vec<i64> = card_catalog()
        .values()
        .filter(|c| {
            c.source_type == "default"
                && !c.upgraded
                && (c.plan == "free" || (!plan.is_empty() && c.plan == plan))
        })
        .map(|c| c.id)
        .collect();
    ids.sort_unstable();
    ids
}

pub fn card_name(id: i64) -> String {
    card_catalog()
        .get(&id)
        .map(|c| c.name.clone())
        .unwrap_or_else(|| format!("Card#{id}"))
}

// --------------------------------------------------------------------------
// HUD 読み取り（残りターン・属性色・現在スコア・体力・元気・バフ）
// --------------------------------------------------------------------------

/// 全角数字・カンマを半角へ正規化する．
pub fn normalize_digits_text(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '０'..='９' => char::from_u32(c as u32 - '０' as u32 + '0' as u32).unwrap_or(c),
            '，' => ',',
            '＋' => '+',
            '－' | 'ー' | '―' => '-',
            '／' => '/',
            _ => c,
        })
        .collect()
}

/// 文字列中からカンマ区切り対応の整数列を抽出する．
pub fn extract_integers(text: &str) -> Vec<i64> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"\d[\d,]*").unwrap());
    let norm = normalize_digits_text(text);
    re.find_iter(&norm)
        .filter_map(|m| m.as_str().replace(',', "").parse::<i64>().ok())
        .collect()
}

/// ターン表示領域の彩度が高い画素からターン属性（vocal / dance / visual）を推定する．
pub fn detect_turn_type(crop: &RgbImage) -> Option<&'static str> {
    let (mut vo, mut da, mut vi) = (0usize, 0usize, 0usize);
    for p in crop.pixels() {
        let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        if max_c < 130 || max_c - min_c < 45 {
            continue;
        }
        if r >= 185 && g >= 145 && b <= 120 && g - b >= 50 {
            vi += 1;
        } else if r >= 180 && r - g >= 45 && r - b >= 30 {
            vo += 1;
        } else if b >= 170 && b - r >= 45 && g >= 90 {
            da += 1;
        }
    }
    let total_vivid = vo + da + vi;
    if total_vivid < 12 {
        return None;
    }
    if vo >= da && vo >= vi {
        Some("vocal")
    } else if da >= vo && da >= vi {
        Some("dance")
    } else {
        Some("visual")
    }
}

/// 白文字強調用の 2 値反転（白背景に黒文字）画像を生成する．
fn make_high_contrast_text_img(crop: &RgbImage, thr: u8) -> RgbImage {
    let big = imageops::resize(
        crop,
        (crop.width() * 3).max(24),
        (crop.height() * 3).max(24),
        FilterType::Triangle,
    );
    let mut padded = RgbImage::from_pixel(
        big.width() + 24,
        big.height() + 24,
        image::Rgb([255, 255, 255]),
    );
    for (x, y, p) in big.enumerate_pixels() {
        let is_white = p[0].min(p[1]).min(p[2]) >= thr;
        let v = if is_white { 0 } else { 255 };
        padded.put_pixel(x + 12, y + 12, image::Rgb([v, v, v]));
    }
    padded
}

fn upscale_padded(crop: &RgbImage, scale: u32) -> RgbImage {
    let big = imageops::resize(
        crop,
        (crop.width() * scale).max(24),
        (crop.height() * scale).max(24),
        FilterType::Triangle,
    );
    big
}

/// HUD の数値領域から整数値を読み取る（通常拡大 Windows OCR → 白文字強調 OCR の 2 段フォールバック）．
pub fn read_hud_integer(crop: &RgbImage, lang: &str, lo: i64, hi: i64, pick_first: bool) -> (Option<i64>, String) {
    let mut raw_collected = String::new();
    let up = upscale_padded(crop, 3);
    if let Ok(lines) = winocr::recognize(&up, lang) {
        let txt = lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ");
        raw_collected = txt.trim().to_string();
        let nums: Vec<i64> = extract_integers(&raw_collected)
            .into_iter()
            .filter(|&n| (lo..=hi).contains(&n))
            .collect();
        if let Some(&val) = if pick_first { nums.first() } else { nums.iter().max() } {
            return (Some(val), raw_collected);
        }
    }
    for thr in [195u8, 165u8] {
        let bw = make_high_contrast_text_img(crop, thr);
        if let Ok(lines) = winocr::recognize(&bw, lang) {
            let txt = lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ");
            if raw_collected.is_empty() {
                raw_collected = txt.trim().to_string();
            }
            let nums: Vec<i64> = extract_integers(&txt)
                .into_iter()
                .filter(|&n| (lo..=hi).contains(&n))
                .collect();
            if let Some(&val) = if pick_first { nums.first() } else { nums.iter().max() } {
                return (Some(val), txt.trim().to_string());
            }
        }
    }
    (None, raw_collected)
}

/// バフ領域の OCR 文字列から構造化バフ辞書を抽出する．
pub fn parse_buffs_text(raw: &str) -> Map<String, Value> {
    let norm = normalize_digits_text(raw);
    let mut out = Map::new();

    // 指針（アノマリー）の判定
    if norm.contains("全力") && !norm.contains("全力値") {
        out.insert("stance".into(), json!("fullPower"));
    } else if norm.contains("強気") {
        out.insert("stance".into(), json!("strength"));
    } else if norm.contains("温存") {
        out.insert("stance".into(), json!("preservation"));
    } else if norm.contains("のんびり") {
        out.insert("stance".into(), json!("leisure"));
    }

    // キーワードと直後（または直前）の数値抽出（長いキーワードを先に照合）
    let rules: &[(&str, &str)] = &[
        ("絶好調", "perfectConditionTurns"),
        ("好調", "goodConditionTurns"),
        ("集中", "concentration"),
        ("好印象", "goodImpressionTurns"),
        ("やる気", "motivation"),
        ("プライド", "prideTurns"),
        ("全力値", "fullPowerCharge"),
        ("熱意", "enthusiasm"),
        ("消費体力減少", "costReduction"),
        ("消費体力半減", "halfCostTurns"),
        ("消費体力増加", "costIncrease"),
        ("スキルカード使用数追加", "extraCardUses"),
        ("元気増加無効", "nullifyGenkiTurns"),
        ("指針固定", "lockStanceTurns"),
        ("不調", "poorConditionTurns"),
        ("スランプ", "slumpTurns"),
    ];

    let mut masked = norm.clone();
    for &(kw, field) in rules {
        if !masked.contains(kw) {
            continue;
        }
        let pat_after = format!(r"{}\s*[:：×xX+＋\-]?\s*(\d+)", regex::escape(kw));
        let pat_before = format!(r"(\d+)\s*[ターン]*\s*{}", regex::escape(kw));
        let val = Regex::new(&pat_after)
            .ok()
            .and_then(|re| re.captures(&masked))
            .and_then(|c| c.get(1)?.as_str().parse::<i64>().ok())
            .or_else(|| {
                Regex::new(&pat_before)
                    .ok()
                    .and_then(|re| re.captures(&masked))
                    .and_then(|c| c.get(1)?.as_str().parse::<i64>().ok())
            });
        out.insert(field.to_string(), json!(val.unwrap_or(1)));
        //「絶好調」が「好調」に二重一致しないよう置換
        masked = masked.replace(kw, " ");
    }
    out
}

/// 検出した手札カード枠の下部・縁に強化済み（+）特有の緑色が含まれるか簡易判定する．
fn detect_upgraded_green_hint(hand_crop: &RgbImage, rect: [f64; 4]) -> bool {
    let bottom_band = [
        rect[0].clamp(0.0, 0.98),
        (rect[1] + rect[3] * 0.72).clamp(0.0, 0.98),
        rect[2].clamp(0.02, 1.0),
        (rect[3] * 0.28).clamp(0.02, 1.0),
    ];
    let sub = crop_rel(hand_crop, bottom_band);
    let total = (sub.width() * sub.height()).max(1) as usize;
    let green_px = sub
        .pixels()
        .filter(|p| {
            let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
            g >= 155 && g - r >= 35 && g - b >= 25
        })
        .count();
    green_px * 100 >= total * 3
}

#[derive(Clone, Debug, Default)]
pub struct HudSnapshot {
    pub remaining_turns: Option<i64>,
    pub turn_type: Option<String>,
    pub current_score: Option<i64>,
    pub stamina: Option<i64>,
    pub genki: Option<i64>,
    pub buffs: Map<String, Value>,
    pub raw_texts: Map<String, Value>,
}

pub fn read_hud_snapshot(img: &RgbImage, cfg: &Value) -> HudSnapshot {
    let lang = cfg["ocr"]["lang"].as_str().unwrap_or("ja");
    let regs = &cfg["spectate"]["regions"];

    let r_turn = region(&regs["remaining_turns"]);
    let r_score = region(&regs["current_score"]);
    let r_sta = region(&regs["stamina"]);
    let r_genki = region(&regs["genki"]);
    let r_buffs = region(&regs["buffs"]);

    let turn_crop = crop_rel(img, r_turn);
    let score_crop = crop_rel(img, r_score);
    let sta_crop = crop_rel(img, r_sta);
    let genki_crop = crop_rel(img, r_genki);
    let buffs_crop = crop_rel(img, r_buffs);

    let turn_type = detect_turn_type(&turn_crop).map(String::from);
    let (remaining_turns, raw_turn) = read_hud_integer(&turn_crop, lang, 1, 30, true);
    let (current_score, raw_score) = read_hud_integer(&score_crop, lang, 0, 29_999_999, false);
    // 体力は「32/50」のように現在値/最大値で出ることがあるため先頭の整数を優先
    let (stamina, raw_sta) = read_hud_integer(&sta_crop, lang, 0, 400, true);
    let (genki, raw_genki) = read_hud_integer(&genki_crop, lang, 0, 9999, true);

    let buffs_up = upscale_padded(&buffs_crop, 2);
    let raw_buffs = winocr::recognize(&buffs_up, lang)
        .map(|lines| lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" / "))
        .unwrap_or_default();
    let buffs = parse_buffs_text(&raw_buffs);

    let mut raw_texts = Map::new();
    raw_texts.insert("remaining_turns".into(), json!(raw_turn));
    raw_texts.insert("current_score".into(), json!(raw_score));
    raw_texts.insert("stamina".into(), json!(raw_sta));
    raw_texts.insert("genki".into(), json!(raw_genki));
    raw_texts.insert("buffs".into(), json!(raw_buffs));

    HudSnapshot {
        remaining_turns,
        turn_type,
        current_score,
        stamina,
        genki,
        buffs,
        raw_texts,
    }
}

// --------------------------------------------------------------------------
// 編成連携ストア（data/collector_loadouts.json）
// --------------------------------------------------------------------------

pub fn load_loadout_store() -> Value {
    fs::read_to_string(paths::collector_loadouts_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| {
            json!({
                "updated_at": "",
                "current": null,
                "saved": [],
                "stage_bindings": { "1": null, "2": null, "3": null }
            })
        })
}

pub fn save_loadout_store(patch: &Value) -> Result<Value, String> {
    let mut cur = load_loadout_store();
    if let (Some(dst), Some(src)) = (cur.as_object_mut(), patch.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
        dst.insert("updated_at".into(), json!(Local::now().to_rfc3339()));
    }
    let path = paths::collector_loadouts_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(&cur).map_err(|e| e.to_string())?;
    fs::write(&path, text).map_err(|e| e.to_string())?;
    Ok(cur)
}

/// 編成 JSON オブジェクトからテンプレート認識用の `(card_ids, idol_id)` を取り出す．
pub fn extract_deck_from_loadout_entry(entry: &Value) -> (Vec<i64>, Option<String>) {
    let mut ids: Vec<i64> = entry["card_ids"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_i64()).filter(|&id| id > 0).collect())
        .unwrap_or_default();

    // simulator.html の生 loadout 形式（skillCardIdGroups）からも自動抽出
    if let Some(groups) = entry["loadout"]["skillCardIdGroups"].as_array() {
        for g in groups {
            if let Some(arr) = g.as_array() {
                for v in arr {
                    if let Some(id) = v.as_i64().filter(|&x| x > 0) {
                        if !ids.contains(&id) {
                            ids.push(id);
                        }
                    }
                }
            }
        }
    }
    // 基本カードが含まれていない場合はプランから補完
    let plan = entry["plan"].as_str().unwrap_or("");
    for bid in default_cards_for_plan(plan) {
        if !ids.contains(&bid) && !ids.contains(&(bid + 1)) {
            ids.push(bid);
        }
    }

    let idol_id = entry["idol_id"]
        .as_i64()
        .map(|v| v.to_string())
        .or_else(|| entry["idol_id"].as_str().filter(|s| !s.is_empty()).map(String::from));
    (ids, idol_id)
}

// --------------------------------------------------------------------------
// データセット管理（data/datasets/<dataset_id>/）
// --------------------------------------------------------------------------

pub struct DatasetHandle {
    pub id: String,
    pub dir: PathBuf,
    pub meta_path: PathBuf,
    pub traces_jsonl: PathBuf,
    pub runs_jsonl: PathBuf,
    pub results_csv: PathBuf,
    pub shot_dir: PathBuf,
    pub turns_dir: PathBuf,
    pub start_page: PathBuf,
}

impl DatasetHandle {
    pub fn at(id: &str) -> Self {
        let dir = paths::datasets_dir().join(id);
        DatasetHandle {
            id: id.to_string(),
            meta_path: dir.join("meta.json"),
            traces_jsonl: dir.join("traces.jsonl"),
            runs_jsonl: dir.join("runs.jsonl"),
            results_csv: dir.join("results.csv"),
            shot_dir: dir.join("screenshots"),
            turns_dir: dir.join("turns"),
            start_page: dir.join("start_page.png"),
            dir,
        }
    }

    pub fn create_or_open(id: Option<&str>, source: &str, init_meta: &Value) -> Result<Self, String> {
        let ds_id = match id.filter(|s| !s.trim().is_empty()) {
            Some(existing) => {
                if !session::valid_id(existing) {
                    return Err("不正なデータセット ID です".into());
                }
                existing.to_string()
            }
            None => format!("{}_{}", Local::now().format("%Y%m%d_%H%M%S"), source),
        };
        let ds = Self::at(&ds_id);
        fs::create_dir_all(&ds.dir).map_err(|e| e.to_string())?;
        if source == "real" {
            let _ = fs::create_dir_all(&ds.shot_dir);
        }
        if !ds.meta_path.exists() {
            let mut meta = init_meta.as_object().cloned().unwrap_or_default();
            meta.insert("id".into(), json!(ds_id));
            meta.insert("source".into(), json!(source));
            meta.insert("created_at".into(), json!(Local::now().to_rfc3339()));
            meta.insert("updated_at".into(), json!(Local::now().to_rfc3339()));
            meta.entry("completed_runs").or_insert(json!(0));
            meta.entry("total_turns").or_insert(json!(0));
            let text = serde_json::to_string_pretty(&Value::Object(meta)).map_err(|e| e.to_string())?;
            fs::write(&ds.meta_path, text).map_err(|e| e.to_string())?;
        }
        if source == "real" && !ds.results_csv.exists() {
            let header = "\u{feff}iteration,timestamp,S1C1,S1C2,S1C3,S2C1,S2C2,S2C3,S3C1,S3C2,S3C3,S1_total,S2_total,S3_total,S1_bonus,S2_bonus,S3_bonus,status,flags,turns_recorded\n";
            let _ = fs::write(&ds.results_csv, header);
        }
        Ok(ds)
    }

    pub fn read_meta(&self) -> Value {
        fs::read_to_string(&self.meta_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| json!({"id": self.id}))
    }

    pub fn next_iteration(&self) -> i64 {
        let meta = self.read_meta();
        meta["completed_runs"].as_i64().unwrap_or(0) + 1
    }

    pub fn append_records(&self, traces: &[Value], runs: &[Value], csv_row: Option<&str>) -> Result<(i64, i64), String> {
        let _guard = DATASET_WRITE_LOCK.lock().unwrap();
        if !traces.is_empty() {
            let mut f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.traces_jsonl)
                .map_err(|e| e.to_string())?;
            for tr in traces {
                let line = serde_json::to_string(tr).map_err(|e| e.to_string())?;
                writeln!(f, "{line}").map_err(|e| e.to_string())?;
            }
        }
        if !runs.is_empty() {
            let mut f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.runs_jsonl)
                .map_err(|e| e.to_string())?;
            for r in runs {
                let line = serde_json::to_string(r).map_err(|e| e.to_string())?;
                writeln!(f, "{line}").map_err(|e| e.to_string())?;
            }
        }
        if let Some(row) = csv_row {
            let mut f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.results_csv)
                .map_err(|e| e.to_string())?;
            f.write_all(row.as_bytes()).map_err(|e| e.to_string())?;
        }

        let mut meta = self.read_meta();
        let completed = meta["completed_runs"].as_i64().unwrap_or(0) + runs.len() as i64;
        let total_turns = meta["total_turns"].as_i64().unwrap_or(0) + traces.len() as i64;
        if let Some(obj) = meta.as_object_mut() {
            obj.insert("completed_runs".into(), json!(completed));
            obj.insert("total_turns".into(), json!(total_turns));
            obj.insert("updated_at".into(), json!(Local::now().to_rfc3339()));
        }
        let text = serde_json::to_string_pretty(&meta).map_err(|e| e.to_string())?;
        fs::write(&self.meta_path, text).map_err(|e| e.to_string())?;
        Ok((completed, total_turns))
    }
}

pub fn list_datasets() -> Vec<Value> {
    let root = paths::datasets_dir();
    let mut names: Vec<String> = fs::read_dir(&root)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    names.sort_by(|a, b| b.cmp(a));
    names
        .into_iter()
        .filter_map(|id| {
            let ds = DatasetHandle::at(&id);
            if !ds.meta_path.exists() && !ds.traces_jsonl.exists() {
                return None;
            }
            let mut meta = ds.read_meta();
            let traces_bytes = fs::metadata(&ds.traces_jsonl).map(|m| m.len()).unwrap_or(0);
            if let Some(o) = meta.as_object_mut() {
                o.insert("id".into(), json!(id));
                o.insert("traces_bytes".into(), json!(traces_bytes));
                o.insert("dir".into(), json!(ds.dir.to_string_lossy()));
            }
            Some(meta)
        })
        .collect()
}

fn read_jsonl_tail(path: &Path, limit: usize) -> Vec<Value> {
    let Ok(file) = fs::File::open(path) else {
        return vec![];
    };
    let reader = BufReader::new(file);
    let mut ring: VecDeque<String> = VecDeque::with_capacity(limit.max(1));
    for line in reader.lines().map_while(Result::ok) {
        if line.trim().is_empty() {
            continue;
        }
        if ring.len() >= limit && limit > 0 {
            ring.pop_front();
        }
        ring.push_back(line);
    }
    ring.into_iter()
        .filter_map(|l| serde_json::from_str::<Value>(&l).ok())
        .collect()
}

pub fn get_dataset_detail(id: &str, limit: usize) -> Result<Value, String> {
    if !session::valid_id(id) {
        return Err("不正なデータセット ID です".into());
    }
    let ds = DatasetHandle::at(id);
    if !ds.dir.is_dir() {
        return Err("データセットが見つかりません".into());
    }
    let lim = limit.clamp(1, 5000);
    Ok(json!({
        "meta": ds.read_meta(),
        "traces": read_jsonl_tail(&ds.traces_jsonl, lim),
        "runs": read_jsonl_tail(&ds.runs_jsonl, lim.min(500)),
        "dir": ds.dir.to_string_lossy(),
        "traces_path": ds.traces_jsonl.to_string_lossy(),
    }))
}

pub fn export_dataset_jsonl(id: &str, kind: &str) -> Result<(String, Vec<u8>), String> {
    if !session::valid_id(id) {
        return Err("不正なデータセット ID です".into());
    }
    let ds = DatasetHandle::at(id);
    let (path, filename) = match kind {
        "traces" => (&ds.traces_jsonl, format!("{id}_traces.jsonl")),
        "runs" => (&ds.runs_jsonl, format!("{id}_runs.jsonl")),
        "results" => (&ds.results_csv, format!("{id}_results.csv")),
        _ => return Err("kind は traces / runs / results のいずれかを指定してください".into()),
    };
    let bytes = fs::read(path).map_err(|_| "まだ出力ファイルがありません".to_string())?;
    Ok((filename, bytes))
}

/// シミュレータ GUI や外部スクリプトからトレースバッチをデータセットへ追記する．
pub fn append_external_batch(
    dataset_id: Option<&str>,
    source: &str,
    meta: &Value,
    traces: &[Value],
    runs: &[Value],
) -> Result<Value, String> {
    let ds = DatasetHandle::create_or_open(dataset_id, source, meta)?;
    let (completed_runs, total_turns) = ds.append_records(traces, runs, None)?;
    Ok(json!({
        "ok": true,
        "dataset_id": ds.id,
        "completed_runs": completed_runs,
        "total_turns": total_turns,
        "traces_path": ds.traces_jsonl.to_string_lossy(),
    }))
}

// --------------------------------------------------------------------------
// 実機リハーサル観戦自動コレクター（DataCollector）
// --------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct StageCollectPlan {
    pub watch: bool,
    pub target_slot: usize, // 1..=3
    pub card_ids: Vec<i64>,
    pub idol_id: Option<String>,
    pub loadout_meta: Option<Value>,
}

#[derive(Clone, Debug)]
pub struct CollectStartReq {
    /// 0 の場合は中断されるまで無限周回．
    pub iterations: i64,
    pub dataset_id: Option<String>,
    pub dataset_name: Option<String>,
    pub stages: [StageCollectPlan; 3],
    pub save_turn_frames: Option<bool>,
    pub skip_unwatched_stages: Option<bool>,
}

impl CollectStartReq {
    pub fn from_json(body: &Value) -> Self {
        let iterations = body["iterations"].as_i64().unwrap_or(10).max(0);
        let dataset_id = body["dataset_id"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(String::from);
        let dataset_name = body["dataset_name"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(String::from);
        let save_turn_frames = body["save_turn_frames"].as_bool();
        let skip_unwatched_stages = body["skip_unwatched_stages"].as_bool();

        let store = load_loadout_store();
        let stages_arr = body["stages"].as_array();
        let stages: [StageCollectPlan; 3] = std::array::from_fn(|idx| {
            let st_num = idx + 1;
            let item = stages_arr.and_then(|a| a.get(idx)).cloned().unwrap_or_else(|| json!({}));
            let watch = item["watch"].as_bool().unwrap_or(idx == 0);
            let target_slot = item["target_slot"].as_u64().unwrap_or(1).clamp(1, 3) as usize;
            let loadout_meta = if !item["loadout"].is_null() && item["loadout"].is_object() {
                Some(item["loadout"].clone())
            } else {
                let bound = &store["stage_bindings"][st_num.to_string()];
                if bound.is_object() {
                    Some(bound.clone())
                } else if store["current"].is_object() && watch {
                    Some(store["current"].clone())
                } else {
                    None
                }
            };
            let (mut card_ids, mut idol_id) = loadout_meta
                .as_ref()
                .map(extract_deck_from_loadout_entry)
                .unwrap_or_default();
            if let Some(explicit_ids) = item["card_ids"].as_array() {
                let parsed: Vec<i64> = explicit_ids.iter().filter_map(|v| v.as_i64()).filter(|&x| x > 0).collect();
                if !parsed.is_empty() {
                    card_ids = parsed;
                }
            }
            if let Some(explicit_idol) = item["idol_id"]
                .as_i64()
                .map(|v| v.to_string())
                .or_else(|| item["idol_id"].as_str().filter(|s| !s.is_empty()).map(String::from))
            {
                idol_id = Some(explicit_idol);
            }
            StageCollectPlan {
                watch,
                target_slot,
                card_ids,
                idol_id,
                loadout_meta,
            }
        });

        CollectStartReq {
            iterations,
            dataset_id,
            dataset_name,
            stages,
            save_turn_frames,
            skip_unwatched_stages,
        }
    }
}

enum Stop {
    Aborted,
    Timeout(&'static str),
    WindowLost,
    DailyReset,
    Error(String),
}

impl From<String> for Stop {
    fn from(e: String) -> Self {
        Stop::Error(e)
    }
}
impl From<&str> for Stop {
    fn from(e: &str) -> Self {
        Stop::Error(e.to_string())
    }
}

type Res<T> = Result<T, Stop>;

struct AbortFlag {
    flag: Mutex<bool>,
    cv: Condvar,
}

impl AbortFlag {
    fn set(&self, v: bool) {
        *self.flag.lock().unwrap() = v;
        self.cv.notify_all();
    }
    fn is_set(&self) -> bool {
        *self.flag.lock().unwrap()
    }
    fn wait(&self, d: Duration) -> bool {
        let g = self.flag.lock().unwrap();
        let (g, _) = self.cv.wait_timeout_while(g, d, |a| !*a).unwrap();
        *g
    }
}

struct TurnCaptureJob {
    stage: usize,
    turn_index: usize,
    timestamp: String,
    frame: RgbImage,
    hand_crop: RgbImage,
    hand: Vec<DetectedCard>,
    chosen_card: i64,
    save_frame_path: Option<(PathBuf, String)>,
}

struct PendingTurnRecord {
    stage: usize,
    turn_index: usize,
    timestamp: String,
    hud: HudSnapshot,
    hand_json: Vec<Value>,
    chosen_card: i64,
    confidence: f32,
    frame_rel_path: Option<String>,
}

#[derive(Default)]
struct CollectorStatus {
    running: bool,
    state: String,
    message: String,
    dataset_id: Option<String>,
    target_iterations: i64, // 0 = 無限
    completed_iterations: i64,
    current_iteration: i64,
    current_stage: usize,
    total_turns_recorded: i64,
    started_at: Option<f64>,
    error: Option<String>,
    iter_times: Vec<f64>,
    recent_turns: VecDeque<Value>,
    last_result: Option<Value>,
    last_probe_png: Option<Vec<u8>>,
}

impl CollectorStatus {
    fn blank() -> Self {
        CollectorStatus {
            state: "idle".into(),
            ..Default::default()
        }
    }
}

fn state_label(state: &str) -> &str {
    match state {
        "idle" => "待機中",
        "wait_page" => "リハーサル画面待ち",
        "click_start" => "「開始する」をクリック",
        "wait_prep" => "対戦準備画面待ち",
        "click_match_start" => "観戦開始をクリック",
        "skip_stage" => "非観戦ステージをスキップ",
        "watching" => "観戦中（1ターントレース記録）",
        "wait_result" => "リハーサル結果待ち",
        "capture_result" => "結果スコアOCR＆トレース保存",
        "click_end" => "「終了」をクリック",
        "finishing" => "保存完了処理中",
        other => other,
    }
}

fn now_sec() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn ms(v: &Value, default_ms: u64) -> Duration {
    let val = v.as_f64().unwrap_or(default_ms as f64).max(0.0);
    Duration::from_secs_f64(val / 1000.0)
}

fn encode_preview_png(img: &RgbImage) -> Option<Vec<u8>> {
    let w = img.width().min(960);
    let h = ((img.height() as f64) * (w as f64 / img.width().max(1) as f64)).round() as u32;
    let scaled = imageops::resize(img, w.max(1), h.max(1), FilterType::Triangle);
    let mut buf = Cursor::new(Vec::new());
    scaled.write_to(&mut buf, image::ImageFormat::Png).ok()?;
    Some(buf.into_inner())
}

pub struct DataCollector {
    config: Arc<ConfigStore>,
    pub detector: ScreenDetector,
    reader: Mutex<Option<Arc<ResultReader>>>,
    abort: AbortFlag,
    running: AtomicBool,
    status: Mutex<CollectorStatus>,
    log: Mutex<VecDeque<String>>,
    last_screen: Mutex<Option<RgbImage>>,
    on_result: Option<Arc<OnResult>>,
}

impl DataCollector {
    pub fn new(config: Arc<ConfigStore>, on_result: Option<Arc<OnResult>>) -> Arc<Self> {
        Arc::new(DataCollector {
            detector: ScreenDetector::new(config.clone()),
            config,
            reader: Mutex::new(None),
            abort: AbortFlag {
                flag: Mutex::new(false),
                cv: Condvar::new(),
            },
            running: AtomicBool::new(false),
            status: Mutex::new(CollectorStatus::blank()),
            log: Mutex::new(VecDeque::new()),
            last_screen: Mutex::new(None),
            on_result,
        })
    }

    pub fn reader(&self) -> Result<Arc<ResultReader>, String> {
        let mut r = self.reader.lock().unwrap();
        if r.is_none() {
            let ocfg = self.config.get()["ocr"].clone();
            let engine = OcrEngine::new(
                ocfg["engine"].as_str().unwrap_or("auto"),
                ocfg["lang"].as_str().unwrap_or("ja"),
            )?;
            *r = Some(Arc::new(ResultReader::new(engine)));
        }
        Ok(r.clone().unwrap())
    }

    pub fn running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub fn abort(&self) {
        if self.running() {
            self.abort.set(true);
            self.logline("観戦データ収集の中断を要求しました");
        }
    }

    pub fn preview_png(&self) -> Option<Vec<u8>> {
        self.status.lock().unwrap().last_probe_png.clone()
    }

    pub fn logline(&self, msg: &str) {
        let line = format!("{} {msg}", Local::now().format("%H:%M:%S"));
        println!("[collector] {line}");
        let mut l = self.log.lock().unwrap();
        l.push_back(line);
        while l.len() > 300 {
            l.pop_front();
        }
    }

    pub fn get_status(&self) -> Value {
        let st = self.status.lock().unwrap();
        let avg = (!st.iter_times.is_empty()).then(|| {
            (st.iter_times.iter().sum::<f64>() / st.iter_times.len() as f64 * 10.0).round() / 10.0
        });
        let eta = if st.target_iterations > 0 {
            let rem = (st.target_iterations - st.completed_iterations).max(0);
            avg.filter(|_| st.running).map(|a| (rem as f64 * a).round() as i64)
        } else {
            None
        };
        let elapsed = st.started_at.map(|t| (now_sec() - t).round() as i64);
        let log: Vec<String> = {
            let l = self.log.lock().unwrap();
            l.iter().skip(l.len().saturating_sub(80)).cloned().collect()
        };
        json!({
            "running": st.running,
            "state": st.state,
            "state_label": state_label(&st.state),
            "message": st.message,
            "dataset_id": st.dataset_id,
            "target_iterations": st.target_iterations,
            "completed_iterations": st.completed_iterations,
            "current_iteration": st.current_iteration,
            "current_stage": st.current_stage,
            "total_turns_recorded": st.total_turns_recorded,
            "avg_iteration_sec": avg,
            "eta_sec": eta,
            "elapsed_sec": elapsed,
            "error": st.error,
            "recent_turns": st.recent_turns.iter().cloned().collect::<Vec<_>>(),
            "last_result": st.last_result,
            "log": log,
        })
    }

    /// 今のゲーム画面を 1 枚キャプチャし，手札カード認識と観戦 HUD 読み取りの両方をテストする．
    pub fn probe(&self, stage_idx: usize, explicit_cards: Option<Vec<i64>>, explicit_idol: Option<String>) -> Result<Value, String> {
        let cfg = self.config.get();
        let title = s(&cfg["window_title"]);
        let h = winapi::find_window(title)
            .or_else(dashboard::find_target_window)
            .ok_or_else(|| "ゲームウィンドウが見つかりません（起動・非最小化を確認してください）".to_string())?;
        let img = winapi::capture_client(h, s(&cfg["capture_method"]))
            .ok_or_else(|| "ゲーム画面のキャプチャに失敗しました".to_string())?;

        let store = load_loadout_store();
        let bound = &store["stage_bindings"][(stage_idx + 1).to_string()];
        let fallback_lo = if bound.is_object() { bound } else { &store["current"] };
        let (mut card_ids, mut idol_id) = extract_deck_from_loadout_entry(fallback_lo);
        if let Some(cids) = explicit_cards.filter(|v| !v.is_empty()) {
            card_ids = cids;
        }
        if explicit_idol.is_some() {
            idol_id = explicit_idol;
        }

        let templates = HandWatcher::load_templates(&card_ids, idol_id.as_deref());
        let hand_reg = region(&cfg["spectate"]["regions"]["hand"]);
        let hand_thr = cfg["spectate"]["hand_threshold"].as_f64().unwrap_or(0.60) as f32;
        let detected = HandWatcher::detect_in_image(&img, hand_reg, hand_thr, &templates);
        let hand_crop = crop_rel(&img, hand_reg);
        let hud = read_hud_snapshot(&img, &cfg);
        let checks = self.detector.check_all(&img);

        if let Some(png) = encode_preview_png(&img) {
            self.status.lock().unwrap().last_probe_png = Some(png);
        }

        Ok(json!({
            "ok": true,
            "template_count": templates.len(),
            "regions": cfg["spectate"]["regions"],
            "buttons": checks,
            "detected_hand": detected.iter().map(|d| json!({
                "card_id": d.card_id,
                "name": card_name(d.card_id),
                "score": (d.score * 1000.0).round() / 1000.0,
                "rect": d.rect,
                "upgraded_hint": detect_upgraded_green_hint(&hand_crop, d.rect),
            })).collect::<Vec<_>>(),
            "hud": {
                "remaining_turns": hud.remaining_turns,
                "turn_type": hud.turn_type,
                "current_score": hud.current_score,
                "stamina": hud.stamina,
                "genki": hud.genki,
                "buffs": hud.buffs,
                "raw_texts": hud.raw_texts,
            }
        }))
    }

    fn validate_req(&self, req: &CollectStartReq) -> Result<(), String> {
        if !req.stages.iter().any(|s| s.watch) {
            return Err("観戦対象ステージ（S1〜S3）を少なくとも 1 つ選択してください".into());
        }
        for (i, st) in req.stages.iter().enumerate() {
            if st.watch && st.card_ids.is_empty() {
                return Err(format!(
                    "観戦対象ステージ {} に編成カードが設定されていません（シミュレーターで編成を保存・連携するか，カード ID を指定してください）",
                    i + 1
                ));
            }
        }
        self.reader()?;
        Ok(())
    }

    /// バックグラウンドスレッドで観戦収集を開始する（GUI 用）．
    pub fn start(self: &Arc<Self>, req: CollectStartReq, other_busy: bool) -> Result<Value, String> {
        if other_busy {
            return Err("通常の実機データ周回が実行中です．先に中断してください".into());
        }
        self.validate_req(&req)?;
        if self.running.swap(true, Ordering::SeqCst) {
            return Err("すでに観戦データ収集を実行中です".into());
        }
        self.prepare_start(&req);
        let me = self.clone();
        thread::spawn(move || me.run_loop(req));
        Ok(self.get_status())
    }

    /// 現在のスレッドで観戦収集を同期実行する（ヘッドレス CLI 用）．
    #[allow(dead_code)]
    pub fn run_blocking(self: &Arc<Self>, req: CollectStartReq) -> Result<Value, String> {
        self.validate_req(&req)?;
        if self.running.swap(true, Ordering::SeqCst) {
            return Err("すでに実行中です".into());
        }
        self.prepare_start(&req);
        self.clone().run_loop(req);
        let st = self.get_status();
        if let Some(err) = st["error"].as_str().filter(|s| !s.is_empty()) {
            Err(err.to_string())
        } else {
            Ok(st)
        }
    }

    fn prepare_start(&self, req: &CollectStartReq) {
        self.abort.set(false);
        let mut st = self.status.lock().unwrap();
        let prev_png = st.last_probe_png.clone();
        *st = CollectorStatus::blank();
        st.running = true;
        st.target_iterations = req.iterations;
        st.started_at = Some(now_sec());
        st.last_probe_png = prev_png;
    }

    fn set_status(&self, f: impl FnOnce(&mut CollectorStatus)) {
        f(&mut self.status.lock().unwrap());
    }

    fn set_state(&self, state: &str) {
        self.set_status(|s| s.state = state.to_string());
    }

    fn sleep(&self, d: Duration) -> Res<()> {
        if self.abort.wait(d) {
            Err(Stop::Aborted)
        } else {
            Ok(())
        }
    }

    fn grab(&self, h: winapi::Hwnd) -> Res<RgbImage> {
        let method = s(&self.config.get()["capture_method"]).to_string();
        for _ in 0..10 {
            if !winapi::window_exists(h) {
                return Err(Stop::WindowLost);
            }
            if let Some(img) = winapi::capture_client(h, &method) {
                *self.last_screen.lock().unwrap() = Some(img.clone());
                return Ok(img);
            }
            self.sleep(Duration::from_millis(300))?;
        }
        Err(Stop::Error(
            "キャプチャに失敗し続けています（ゲームウィンドウが最小化されていませんか？）".into(),
        ))
    }

    fn click(&self, h: winapi::Hwnd, button: &str) {
        let cfg = self.config.get();
        let (x, y) = point(&cfg["buttons"][button]["click"]);
        winapi::click(h, x, y, s(&cfg["click_method"]));
    }

    fn wait_screen(
        &self,
        h: winapi::Hwnd,
        cond: impl Fn(&Checks) -> bool,
        timeout_ms: Duration,
        timeout_label: &'static str,
        confirm: i64,
        mut on_poll: impl FnMut(&Checks) -> Res<()>,
    ) -> Res<RgbImage> {
        let interval = ms(&self.config.get()["poll_interval_ms"], 250);
        let deadline = Instant::now() + timeout_ms;
        let mut hits = 0;
        loop {
            if self.abort.is_set() {
                return Err(Stop::Aborted);
            }
            let screen = self.grab(h)?;
            let checks = self.detector.check_all(&screen);
            if cond(&checks) {
                hits += 1;
                if hits >= confirm {
                    return Ok(screen);
                }
            } else {
                hits = 0;
                on_poll(&checks)?;
            }
            if Instant::now() > deadline {
                return Err(Stop::Timeout(timeout_label));
            }
            self.sleep(interval)?;
        }
    }

    fn click_until(&self, h: winapi::Hwnd, button: &str, gone: impl Fn(&Checks) -> bool) -> Res<()> {
        let cfg = self.config.get();
        let retries = cfg["max_click_retries"].as_i64().unwrap_or(5);
        let retry_iv = ms(&cfg["click_retry_interval_ms"], 1200);
        let interval = ms(&cfg["poll_interval_ms"], 250);
        self.click(h, button);
        let (mut clicks, mut last) = (1, Instant::now());
        let mut ok = 0;
        loop {
            self.sleep(interval)?;
            let checks = self.detector.check_all(&self.grab(h)?);
            if gone(&checks) {
                ok += 1;
                if ok >= 2 {
                    return Ok(());
                }
                continue;
            }
            ok = 0;
            if last.elapsed() >= retry_iv {
                if clicks > retries {
                    return Err(Stop::Error(format!(
                        "「{button}」を {clicks} 回クリックしても画面が遷移しません（設定・参照画像を確認してください）"
                    )));
                }
                self.logline(&format!("「{button}」再クリック（{} 回目）", clicks + 1));
                self.click(h, button);
                clicks += 1;
                last = Instant::now();
            }
        }
    }

    /// 対戦準備画面で「コンテスト準備中...」が消えて操作可能（skip / match_start 表示，またはすでに end 表示）になるまで待つ．
    fn wait_stage_prep_or_end(&self, h: winapi::Hwnd) -> Res<Checks> {
        let cfg = self.config.get();
        let interval = ms(&cfg["poll_interval_ms"], 250);
        let idle_limit = ms(&cfg["loading_timeout_ms"], 60_000);
        let prep_limit = ms(&cfg["prepare_timeout_ms"], 0);
        let retry_iv = ms(&cfg["click_retry_interval_ms"], 1200);

        let mut last_seen = Instant::now();
        let mut prep_started: Option<Instant> = None;
        let mut hits = 0;
        let mut last_confirm: Option<Instant> = None;
        let mut last_stage_next: Option<Instant> = None;

        loop {
            if self.abort.is_set() {
                return Err(Stop::Aborted);
            }
            let screen = self.grab(h)?;
            let checks = self.detector.check_all(&screen);
            let now = Instant::now();

            if visible(&checks, "confirm") {
                hits = 0;
                last_seen = now;
                if last_confirm.is_none_or(|t| now - t >= retry_iv) {
                    self.logline("「メモリー未編成」確認ダイアログ →「開始する」をクリック");
                    self.click(h, "confirm");
                    last_confirm = Some(now);
                }
            } else if visible(&checks, "preparing") {
                hits = 0;
                last_seen = now;
                if prep_started.is_none() {
                    prep_started = Some(now);
                }
                if !prep_limit.is_zero() && now - prep_started.unwrap() > prep_limit {
                    return Err(Stop::Timeout("prepare_timeout_ms"));
                }
            } else if visible(&checks, "skip")
                || (visible(&checks, "end") && !visible(&checks, "start"))
            {
                hits += 1;
                last_seen = now;
                if hits >= 2 {
                    return Ok(checks);
                }
            } else if visible(&checks, "stage_next") && now - last_seen >= Duration::from_millis(1800) {
                // 前ステージ終了後の「次へ」画面が残っている場合は進める
                if last_stage_next.is_none_or(|t| now - t >= retry_iv) {
                    self.click(h, "stage_next");
                    last_stage_next = Some(now);
                }
            } else {
                hits = 0;
                if now - last_seen > idle_limit {
                    if self.check_daily_reset(&screen) {
                        return Err(Stop::DailyReset);
                    }
                    return Err(Stop::Timeout("loading_timeout_ms"));
                }
            }
            self.sleep(interval)?;
        }
    }

    fn check_daily_reset(&self, screen: &RgbImage) -> bool {
        let lang = self.config.get()["ocr"]["lang"].as_str().unwrap_or("ja").to_string();
        let center = crop_rel(screen, [0.05, 0.68, 0.90, 0.25]);
        winocr::recognize(&center, &lang)
            .map(|lines| {
                lines
                    .iter()
                    .any(|l| l.text.contains("日付変更") || l.text.contains("日付が変わりました"))
            })
            .unwrap_or(false)
    }

    /// 1 つのステージを観戦し，手札の札切り遷移ごとに安定フレームを解析キューへ送る．
    fn watch_single_stage(
        &self,
        h: winapi::Hwnd,
        ds: &DatasetHandle,
        iteration: i64,
        stage_num: usize,
        templates: &[CardTemplate],
        save_turn_frames: bool,
        hud_tx: &mpsc::Sender<TurnCaptureJob>,
    ) -> Res<usize> {
        let cfg = self.config.get();
        let poll_iv = ms(&cfg["spectate"]["poll_interval_ms"], 150);
        let hand_reg = region(&cfg["spectate"]["regions"]["hand"]);
        let hand_thr = cfg["spectate"]["hand_threshold"].as_f64().unwrap_or(0.60) as f32;
        let cooldown = ms(&cfg["spectate"]["play_cooldown_ms"], 1000);
        let idle_click = ms(&cfg["spectate"]["stage_idle_click_ms"], 4500);
        let match_timeout = ms(&cfg["spectate"]["match_timeout_ms"], 240_000);

        let started = Instant::now();
        let mut last_activity = Instant::now();
        let mut last_stage_next_click: Option<Instant> = None;
        let mut last_play_at: Option<Instant> = None;

        let mut prev_ids: Vec<i64> = Vec::new();
        let mut stable_ids: Vec<i64> = Vec::new();
        let mut stable_detected: Vec<DetectedCard> = Vec::new();
        let mut stable_frame: Option<RgbImage> = None;
        let mut turn_index = 0usize;
        let mut end_hits = 0;

        self.set_state("watching");
        self.set_status(|s| {
            s.current_stage = stage_num;
            s.message = format!(
                "#{} ステージ{} 観戦中（テンプレート {} 枚）",
                iteration,
                stage_num,
                templates.len()
            );
        });

        loop {
            if self.abort.is_set() {
                return Err(Stop::Aborted);
            }
            if started.elapsed() > match_timeout {
                return Err(Stop::Timeout("match_timeout_ms"));
            }

            let frame = self.grab(h)?;
            let detected = HandWatcher::detect_in_image(&frame, hand_reg, hand_thr, templates);
            let mut ids: Vec<i64> = detected.iter().map(|d| d.card_id).collect();
            ids.sort_unstable();

            if !ids.is_empty() {
                last_activity = Instant::now();
                end_hits = 0;
            }

            // 1. 安定手札からちょうど 1 枚消えた瞬間を札切りとして記録
            if stable_ids.len() >= 2 && ids != stable_ids {
                let cd_ok = last_play_at.is_none_or(|t| t.elapsed() >= cooldown);
                if cd_ok {
                    if let Some(chosen) = diff_single_removed(&stable_ids, &ids) {
                        if let Some(snap_frame) = stable_frame.take() {
                            turn_index += 1;
                            let hand_crop = crop_rel(&snap_frame, hand_reg);
                            let save_frame_path = if save_turn_frames {
                                let _ = fs::create_dir_all(&ds.turns_dir);
                                let fname = format!("iter_{iteration:04}_s{stage_num}_t{turn_index:02}.png");
                                Some((ds.turns_dir.join(&fname), format!("turns/{fname}")))
                            } else {
                                None
                            };
                            let _ = hud_tx.send(TurnCaptureJob {
                                stage: stage_num,
                                turn_index,
                                timestamp: Local::now().to_rfc3339(),
                                frame: snap_frame,
                                hand_crop,
                                hand: stable_detected.clone(),
                                chosen_card: chosen,
                                save_frame_path,
                            });
                            last_play_at = Some(Instant::now());
                            self.set_status(|s| {
                                s.message = format!(
                                    "#{} ステージ{} ターン{} 札切り検出: {}",
                                    iteration,
                                    stage_num,
                                    turn_index,
                                    card_name(chosen)
                                );
                            });
                            stable_ids.clear();
                            stable_detected.clear();
                            prev_ids = ids;
                            self.sleep(poll_iv)?;
                            continue;
                        }
                    }
                }
            }

            // 2. 2 フレーム連続一致で安定手札を確定（HUD 解析用の直前フレームも保持）
            if ids.len() >= 2 && ids == prev_ids {
                stable_ids = ids.clone();
                stable_detected = detected;
                stable_frame = Some(frame.clone());
            } else if ids.is_empty() {
                stable_ids.clear();
                stable_detected.clear();
                stable_frame = None;
            }
            prev_ids = ids;

            // 3. 手札が見えない状態が続いている時だけ画面遷移（次ステージ準備・結果画面・次へボタン）を判定
            if last_activity.elapsed() >= Duration::from_millis(900) && started.elapsed() >= Duration::from_millis(2500) {
                let checks = self.detector.check_all(&frame);
                if visible(&checks, "preparing")
                    || visible(&checks, "skip")
                    || (visible(&checks, "end") && !visible(&checks, "start"))
                {
                    end_hits += 1;
                    if end_hits >= 2 {
                        return Ok(turn_index);
                    }
                } else {
                    end_hits = 0;
                    if last_activity.elapsed() >= idle_click && visible(&checks, "stage_next") {
                        let retry_ok = last_stage_next_click.is_none_or(|t| t.elapsed() >= Duration::from_millis(1500));
                        if retry_ok {
                            self.logline(&format!("ステージ{stage_num} 終了 →「次へ」をクリック"));
                            self.click(h, "stage_next");
                            last_stage_next_click = Some(Instant::now());
                        }
                    }
                }
            }

            self.sleep(poll_iv)?;
        }
    }

    fn run_loop(self: Arc<Self>, req: CollectStartReq) {
        let cfg = self.config.get();
        let save_turn_frames = req
            .save_turn_frames
            .unwrap_or_else(|| cfg["spectate"]["save_turn_frames"].as_bool().unwrap_or(false));
        let skip_unwatched = req
            .skip_unwatched_stages
            .unwrap_or_else(|| cfg["spectate"]["skip_unwatched_stages"].as_bool().unwrap_or(true));

        let init_meta = json!({
            "name": req.dataset_name.clone().unwrap_or_else(|| "実機リハーサル観戦トレース".to_string()),
            "watch_stages": req.stages.iter().enumerate().filter(|(_, s)| s.watch).map(|(i, _)| i + 1).collect::<Vec<_>>(),
            "target_slots": req.stages.iter().map(|s| s.target_slot).collect::<Vec<_>>(),
            "stage_loadouts": req.stages.iter().map(|s| s.loadout_meta.clone()).collect::<Vec<_>>(),
            "save_turn_frames": save_turn_frames,
        });

        let mut ds_opt: Option<Arc<DatasetHandle>> = None;
        let mut done = 0i64;

        let outcome: Res<()> = (|| {
            let title = s(&cfg["window_title"]);
            let h = winapi::find_window(title)
                .ok_or_else(|| format!("ゲームウィンドウ「{title}」が見つかりません"))?;

            let ds = Arc::new(DatasetHandle::create_or_open(
                req.dataset_id.as_deref(),
                "real",
                &init_meta,
            )?);
            ds_opt = Some(ds.clone());
            self.set_status(|s| s.dataset_id = Some(ds.id.clone()));

            // 各ステージのカードテンプレートを事前ロード
            let mut stage_templates: [Vec<CardTemplate>; 3] = [vec![], vec![], vec![]];
            for (i, st) in req.stages.iter().enumerate() {
                if st.watch {
                    let tpls = HandWatcher::load_templates(&st.card_ids, st.idol_id.as_deref());
                    if tpls.is_empty() {
                        return Err(Stop::Error(format!(
                            "ステージ{} のカードテンプレート画像を読み込めませんでした（オンラインで一度カード画像を取得してください）",
                            i + 1
                        )));
                    }
                    self.logline(&format!(
                        "ステージ{} 観戦テンプレート準備完了: {} 枚（対象枠 C{}）",
                        i + 1,
                        tpls.len(),
                        st.target_slot
                    ));
                    stage_templates[i] = tpls;
                }
            }

            let target_str = if req.iterations == 0 {
                "無制限（中断まで）".to_string()
            } else {
                format!("{} 周", req.iterations)
            };
            self.logline(&format!("観戦データ収集を開始: {target_str}（dataset={}）", ds.id));

            loop {
                if self.abort.is_set() {
                    return Err(Stop::Aborted);
                }
                if req.iterations > 0 && done >= req.iterations {
                    break;
                }
                let it = ds.next_iteration();
                let t0 = Instant::now();
                self.set_status(|s| {
                    s.current_iteration = done + 1;
                    s.message = if req.iterations == 0 {
                        format!("{} 周目（通し番号 #{it}・連続収集中）", done + 1)
                    } else {
                        format!("{}/{} 周目（通し番号 #{it}）", done + 1, req.iterations)
                    };
                });

                self.one_rehearsal_iteration(
                    h,
                    &ds,
                    it,
                    done == 0,
                    &req,
                    &stage_templates,
                    save_turn_frames,
                    skip_unwatched,
                )?;

                done += 1;
                self.set_status(|s| {
                    s.completed_iterations = done;
                    s.iter_times.push(t0.elapsed().as_secs_f64());
                });
            }
            self.logline(&format!("観戦データ収集が完了しました: {done} 周"));
            Ok(())
        })();

        match outcome {
            Ok(()) => {}
            Err(Stop::Aborted) => {
                self.logline(&format!("観戦データ収集を中断しました（{done} 周完了）"));
                self.set_status(|s| {
                    s.error = None;
                    s.message = format!("中断（{done} 周完了）");
                });
            }
            Err(Stop::DailyReset) => {
                let msg = "ゲーム内の日付変更（05:00 更新）画面を検出したため安全停止しました".to_string();
                self.logline(&msg);
                self.set_status(|s| s.error = Some(msg));
            }
            Err(Stop::Timeout(key)) => {
                let mut msg = format!("画面待ちタイムアウト（{key}）のため停止しました．設定・参照画像を確認してください");
                if let (Some(ds), Some(last)) = (&ds_opt, self.last_screen.lock().unwrap().clone()) {
                    let p = ds.dir.join(format!("stopped_{}.png", Local::now().format("%H%M%S")));
                    if last.save(&p).is_ok() {
                        msg += &format!("（停止時画面: {}）", p.file_name().unwrap().to_string_lossy());
                    }
                }
                self.logline(&msg);
                self.set_status(|s| s.error = Some(msg));
            }
            Err(Stop::WindowLost) => {
                let msg = "ゲームウィンドウが閉じられたため停止しました".to_string();
                self.logline(&msg);
                self.set_status(|s| s.error = Some(msg));
            }
            Err(Stop::Error(e)) => {
                self.logline(&format!("エラーで停止: {e}"));
                self.set_status(|s| s.error = Some(e));
            }
        }

        self.set_status(|s| {
            s.running = false;
            s.state = "idle".into();
            s.current_stage = 0;
        });
        self.running.store(false, Ordering::SeqCst);
    }

    #[allow(clippy::too_many_arguments)]
    fn one_rehearsal_iteration(
        &self,
        h: winapi::Hwnd,
        ds: &DatasetHandle,
        it: i64,
        first_in_run: bool,
        req: &CollectStartReq,
        stage_templates: &[Vec<CardTemplate>; 3],
        save_turn_frames: bool,
        skip_unwatched: bool,
    ) -> Res<()> {
        let cfg = self.config.get();
        let confirm = cfg["confirm_count"].as_i64().unwrap_or(3);
        let page_to = ms(&cfg["page_timeout_ms"], 30_000);
        let result_to = ms(&cfg["result_timeout_ms"], 30_000);

        // 1) リハーサル画面待ち
        self.set_state("wait_page");
        let start_screen = self.wait_screen(
            h,
            |c| visible(c, "start"),
            page_to,
            "page_timeout_ms",
            confirm,
            |c| {
                if visible(c, "end") && !visible(c, "skip") {
                    self.click(h, "end");
                    self.sleep(Duration::from_secs(1))?;
                }
                Ok(())
            },
        )?;

        if first_in_run {
            if ds.start_page.exists() {
                if let Ok(prev_img) = image::open(&ds.start_page) {
                    let prev = prev_img.to_rgb8();
                    let thr = f(&cfg["lineup_threshold"]);
                    let dist = lineup_distance(&start_screen, &prev, &regions(&cfg["regions"]["icons"]));
                    let worst = dist.iter().cloned().fold(0.0, f64::max);
                    if worst > thr {
                        self.logline(&format!(
                            "注意: 開始画面の編成アイコン差分 {worst:.1} がしきい値 {thr} を超えています"
                        ));
                    }
                }
            } else {
                let _ = start_screen.save(&ds.start_page);
            }
        }

        // 2) 非同期 HUD OCR ワーカー起動（1 周ごとにチャネルを束ねて結果画面で合流）
        let (hud_tx, hud_rx) = mpsc::channel::<TurnCaptureJob>();
        let worker_cfg = cfg.clone();
        let hud_handle = thread::spawn(move || -> Vec<PendingTurnRecord> {
            let mut out = Vec::new();
            while let Ok(job) = hud_rx.recv() {
                if let Some((ref abs_path, _)) = job.save_frame_path {
                    let _ = job.frame.save(abs_path);
                }
                let hud = read_hud_snapshot(&job.frame, &worker_cfg);
                let avg_conf = if job.hand.is_empty() {
                    0.0
                } else {
                    job.hand.iter().map(|d| d.score).sum::<f32>() / job.hand.len() as f32
                };
                let hand_json: Vec<Value> = job
                    .hand
                    .iter()
                    .enumerate()
                    .map(|(idx, d)| {
                        let upg_hint = detect_upgraded_green_hint(&job.hand_crop, d.rect);
                        let meta = card_catalog().get(&d.card_id);
                        json!({
                            "index": idx,
                            "card_id": d.card_id,
                            "name": card_name(d.card_id),
                            "upgraded": meta.map(|m| m.upgraded).unwrap_or(false) || upg_hint,
                            "upgraded_hint": upg_hint,
                            "confidence": (d.score * 1000.0).round() / 1000.0,
                            "rect": d.rect,
                        })
                    })
                    .collect();
                out.push(PendingTurnRecord {
                    stage: job.stage,
                    turn_index: job.turn_index,
                    timestamp: job.timestamp,
                    hud,
                    hand_json,
                    chosen_card: job.chosen_card,
                    confidence: avg_conf,
                    frame_rel_path: job.save_frame_path.map(|(_, rel)| rel),
                });
            }
            out
        });

        // 3) リハーサル「開始する」クリック
        self.set_state("click_start");
        self.click_until(h, "start", |c| !visible(c, "start"))?;

        // 4) ステージ 1〜3 を順次処理
        for stage_idx in 0..3 {
            let stage_num = stage_idx + 1;
            self.set_state("wait_prep");
            let checks = self.wait_stage_prep_or_end(h)?;
            if visible(&checks, "end") && !visible(&checks, "start") && !visible(&checks, "skip") {
                // 既にリハーサル最終結果画面に到達（残ステージ一括スキップ済み等）
                break;
            }

            let plan = &req.stages[stage_idx];
            if !plan.watch && skip_unwatched && visible(&checks, "skip") {
                self.set_state("skip_stage");
                self.logline(&format!("#{it} ステージ{stage_num} は非観戦対象のためスキップ"));
                self.click_until(h, "skip", |c| !visible(c, "skip") || visible(c, "end") || visible(c, "preparing"))?;
                self.sleep(Duration::from_millis(450))?;
                continue;
            }

            // 観戦開始：対戦準備画面の「開始」ボタンをクリック（全対戦スキップは OFF にしておく）
            self.set_state("click_match_start");
            self.click_until(h, "match_start", |c| !visible(c, "skip") && !visible(c, "match_start"))?;

            if plan.watch {
                let turns = self.watch_single_stage(
                    h,
                    ds,
                    it,
                    stage_num,
                    &stage_templates[stage_idx],
                    save_turn_frames,
                    &hud_tx,
                )?;
                self.logline(&format!("#{it} ステージ{stage_num} 観戦終了（検出ターン数: {turns}）"));
            } else {
                // スキップ無効かつ非観戦：試合終了または次ステージ準備まで待機
                let empty_tpl = [];
                let _ = self.watch_single_stage(
                    h,
                    ds,
                    it,
                    stage_num,
                    &empty_tpl,
                    false,
                    &hud_tx,
                )?;
            }
        }

        // HUD ワーカーを閉じる（結果画面待ちと並行して残りの OCR を完了させる）
        drop(hud_tx);

        // 5) リハーサル結果画面の撮影＆検算 OCR
        self.set_state("wait_result");
        self.wait_screen(
            h,
            |c| visible(c, "end") && !visible(c, "skip") && !visible(c, "start"),
            result_to,
            "result_timeout_ms",
            confirm,
            |c| {
                if visible(c, "stage_next") {
                    self.click(h, "stage_next");
                }
                Ok(())
            },
        )?;
        self.set_state("capture_result");
        self.sleep(ms(&cfg["capture_delay_ms"], 500))?;
        let shot = self.grab(h)?;
        let shot_path = ds.shot_dir.join(format!("{it:04}.png"));
        let _ = shot.save(&shot_path);

        let ocr_res = self
            .reader()
            .map_err(Stop::Error)?
            .read(&shot, &cfg);

        let pending_turns = hud_handle.join().unwrap_or_default();
        self.finalize_and_write_iteration(ds, it, req, &ocr_res, pending_turns)?;

        // 6) 結果画面の「終了」をクリックして次周へ
        self.set_state("click_end");
        self.click_until(h, "end", |c| !visible(c, "end"))
    }

    fn finalize_and_write_iteration(
        &self,
        ds: &DatasetHandle,
        it: i64,
        req: &CollectStartReq,
        ocr_res: &Value,
        mut pending_turns: Vec<PendingTurnRecord>,
    ) -> Res<()> {
        pending_turns.sort_by_key(|r| (r.stage, r.turn_index));

        // ステージごとの確定スコアを取得（対象枠が空欄なら非空欄が 1 人だけの時に自動補完）
        let mut stage_final_score: [Option<i64>; 3] = [None, None, None];
        let mut stage_resolved_slot: [usize; 3] = [1, 1, 1];
        for st_idx in 0..3 {
            let target_slot = req.stages[st_idx].target_slot.clamp(1, 3);
            stage_resolved_slot[st_idx] = target_slot;
            if let Some(arr) = ocr_res["stages"][st_idx]["scores"].as_array() {
                let direct = arr.get(target_slot - 1).and_then(|v| v.as_i64());
                if direct.is_some() {
                    stage_final_score[st_idx] = direct;
                } else {
                    let active: Vec<(usize, i64)> = arr
                        .iter()
                        .enumerate()
                        .filter_map(|(i, v)| v.as_i64().map(|sc| (i + 1, sc)))
                        .collect();
                    if active.len() == 1 {
                        stage_resolved_slot[st_idx] = active[0].0;
                        stage_final_score[st_idx] = Some(active[0].1);
                    }
                }
            }
        }

        // ステージ別に各ターンの score_before / score_after / score_delta を確定
        let mut traces_out: Vec<Value> = Vec::with_capacity(pending_turns.len());
        let mut stage_card_seq: [Vec<i64>; 3] = [vec![], vec![], vec![]];

        for st_num in 1..=3 {
            let st_idx = st_num - 1;
            let st_turns: Vec<&PendingTurnRecord> = pending_turns.iter().filter(|t| t.stage == st_num).collect();
            if st_turns.is_empty() {
                continue;
            }
            let final_sc = stage_final_score[st_idx];
            let slot_used = stage_resolved_slot[st_idx];
            let loadout_meta = req.stages[st_idx].loadout_meta.clone();

            for (idx, tr) in st_turns.iter().enumerate() {
                stage_card_seq[st_idx].push(tr.chosen_card);
                let score_before = tr.hud.current_score.or(if idx == 0 { Some(0) } else { None });
                let score_after = if idx + 1 < st_turns.len() {
                    st_turns[idx + 1].hud.current_score
                } else {
                    final_sc
                };
                let score_delta = match (score_before, score_after) {
                    (Some(b), Some(a)) if a >= b => Some(a - b),
                    _ => None,
                };

                let record = json!({
                    "dataset_id": ds.id,
                    "source": "real",
                    "iteration": it,
                    "timestamp": tr.timestamp,
                    "stage": st_num,
                    "slot": slot_used,
                    "seed": Value::Null,
                    "run_uid": format!("{}-{it:04}-S{st_num}C{slot_used}", ds.id),
                    "turn": tr.turn_index,
                    "remaining_turns": tr.hud.remaining_turns,
                    "turn_type": tr.hud.turn_type,
                    "multiplier": Value::Null,
                    "hand": tr.hand_json,
                    "candidate_evals": Value::Null,
                    "chosen_card": {
                        "card_id": tr.chosen_card,
                        "name": card_name(tr.chosen_card),
                        "confidence": (tr.confidence * 1000.0).round() / 1000.0,
                    },
                    "state": {
                        "stamina": tr.hud.stamina,
                        "genki": tr.hud.genki,
                        "buffs": tr.hud.buffs,
                        "raw_ocr": tr.hud.raw_texts,
                    },
                    "score_before": score_before,
                    "score_delta": score_delta,
                    "score_after": score_after,
                    "final_score": final_sc,
                    "ocr_status": ocr_res["status"],
                    "frame_path": tr.frame_rel_path,
                    "loadout": loadout_meta,
                });
                traces_out.push(record);
            }
        }

        let ts_now = Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
        let run_record = json!({
            "dataset_id": ds.id,
            "source": "real",
            "iteration": it,
            "timestamp": ts_now,
            "ocr_status": ocr_res["status"],
            "ocr_flags": ocr_res["flags"],
            "stages": (0..3).map(|i| json!({
                "stage": i + 1,
                "watched": req.stages[i].watch,
                "target_slot": stage_resolved_slot[i],
                "target_final_score": stage_final_score[i],
                "scores": ocr_res["stages"][i]["scores"],
                "total": ocr_res["stages"][i]["total"],
                "bonus": ocr_res["stages"][i]["bonus"],
                "chosen_cards": stage_card_seq[i],
                "chosen_card_names": stage_card_seq[i].iter().map(|&c| card_name(c)).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "turns_recorded": traces_out.len(),
        });

        // CSV 1 行生成
        let mut cols: Vec<String> = vec![it.to_string(), ts_now];
        for st in 0..3 {
            for c in 0..3 {
                cols.push(
                    ocr_res["stages"][st]["scores"][c]
                        .as_i64()
                        .map(|v| v.to_string())
                        .unwrap_or_default(),
                );
            }
        }
        for st in 0..3 {
            cols.push(
                ocr_res["stages"][st]["total"]
                    .as_i64()
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
            );
        }
        for st in 0..3 {
            cols.push(
                ocr_res["stages"][st]["bonus"]
                    .as_i64()
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
            );
        }
        cols.push(s(&ocr_res["status"]).to_string());
        cols.push(format!("\"{}\"", s(&ocr_res["flags"]).replace('"', "\"\"")));
        cols.push(traces_out.len().to_string());
        let csv_line = cols.join(",") + "\n";

        let (_, total_turns) = ds
            .append_records(&traces_out, &[run_record.clone()], Some(&csv_line))
            .map_err(Stop::Error)?;

        // ダッシュボード DB にも検算 OK スコアを登録
        if ocr_res["status"] != json!("flagged") {
            if let Some(cb) = &self.on_result {
                cb(&ds.id, it, ocr_res);
            }
        }

        let score_summary: Vec<String> = (0..3)
            .filter(|&i| req.stages[i].watch)
            .map(|i| {
                format!(
                    "S{}C{}={} ({}T)",
                    i + 1,
                    stage_resolved_slot[i],
                    stage_final_score[i].map(fmt_int).unwrap_or_else(|| "?".into()),
                    stage_card_seq[i].len()
                )
            })
            .collect();
        self.logline(&format!(
            "#{it} 記録完了 [OCR: {}] {} ／ 累計 {} ターン",
            s(&ocr_res["status"]),
            score_summary.join(", "),
            total_turns
        ));

        self.set_status(|s| {
            s.total_turns_recorded = total_turns;
            s.last_result = Some(run_record);
            for tr in &traces_out {
                s.recent_turns.push_back(tr.clone());
                while s.recent_turns.len() > 40 {
                    s.recent_turns.pop_front();
                }
            }
        });

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_catalog_loads_names_and_defaults() {
        let cat = card_catalog();
        assert!(!cat.is_empty(), "skill_cards.csv からカード辞書が読み込めること");
        assert_eq!(card_name(1), "アピールの基本");
        assert_eq!(card_name(2), "アピールの基本+");
        let sense_defs = default_cards_for_plan("sense");
        assert!(sense_defs.contains(&1));
        assert!(sense_defs.contains(&5));
    }

    #[test]
    fn parses_integers_and_fullwidth_digits() {
        assert_eq!(extract_integers("１，２３４，５６７Pt"), vec![1_234_567]);
        assert_eq!(extract_integers("体力 38 / 50"), vec![38, 50]);
        assert_eq!(extract_integers("残り ９ ターン"), vec![9]);
    }

    #[test]
    fn parses_buff_keywords_without_double_matching_perfect_condition() {
        let b = parse_buffs_text("絶好調 3 / 集中 14 / 好印象:22 / 全力値 8 / 強気");
        assert_eq!(b.get("perfectConditionTurns"), Some(&json!(3)));
        assert_eq!(b.get("goodConditionTurns"), None);
        assert_eq!(b.get("concentration"), Some(&json!(14)));
        assert_eq!(b.get("goodImpressionTurns"), Some(&json!(22)));
        assert_eq!(b.get("fullPowerCharge"), Some(&json!(8)));
        assert_eq!(b.get("stance"), Some(&json!("strength")));
    }

    #[test]
    fn turn_type_color_detection_works() {
        let pink = RgbImage::from_pixel(16, 16, image::Rgb([240, 80, 130]));
        let blue = RgbImage::from_pixel(16, 16, image::Rgb([60, 165, 245]));
        let yellow = RgbImage::from_pixel(16, 16, image::Rgb([245, 195, 50]));
        assert_eq!(detect_turn_type(&pink), Some("vocal"));
        assert_eq!(detect_turn_type(&blue), Some("dance"));
        assert_eq!(detect_turn_type(&yellow), Some("visual"));
    }
}
