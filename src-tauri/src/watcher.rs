//! 実機リハーサル観戦ウォッチャー：手札エリアのカード認識と「実機が切った札」の自動記録．
//!
//! - シミュレーターの現在編成に含まれる最大 ~20 枚のカード画像（ローカルキャッシュ）を
//!   テンプレートとして読み込み，手札エリアをマルチスケールでテンプレートマッチングする．
//! - 安定した手札集合からちょうど 1 枚が消えた遷移を「そのカードが切られた」と判定し，
//!   `(hand, chosen)` イベントとして記録する．

use std::collections::HashSet;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Local;
use image::{imageops, imageops::FilterType, RgbImage};
use serde_json::{json, Value};

use crate::config::{s, ConfigStore};
use crate::imgproc::{crop_rel, match_template, resize_rgb, FloatImg};
use crate::{dashboard, gkdata, winapi};

#[derive(Clone)]
pub struct CardTemplate {
    pub card_id: i64,
    /// イラスト中央部（文字・コスト等の変動部分を除外）の元画像．
    pub art: RgbImage,
}

#[derive(Clone, Debug)]
pub struct DetectedCard {
    pub card_id: i64,
    pub score: f32,
    /// 手札領域内の正規化座標 [x, y, w, h]（0.0〜1.0）．
    pub rect: [f64; 4],
}

#[derive(Clone, Debug)]
pub struct PlayEvent {
    pub id: usize,
    pub time: String,
    pub hand: Vec<i64>,
    pub chosen: i64,
    pub confidence: f32,
}

struct WatcherState {
    message: String,
    region: [f64; 4],
    threshold: f32,
    card_ids: Vec<i64>,
    idol_id: Option<String>,
    templates: Vec<CardTemplate>,
    last_detected: Vec<DetectedCard>,
    events: Vec<PlayEvent>,
    last_preview_png: Option<Vec<u8>>,
    // 遷移検知用ステート
    prev_raw: Vec<i64>,
    stable_hand: Vec<i64>,
    last_event_at: Option<Instant>,
}

pub struct HandWatcher {
    config: Arc<ConfigStore>,
    running: AtomicBool,
    state: Mutex<WatcherState>,
}

impl HandWatcher {
    pub fn new(config: Arc<ConfigStore>) -> Arc<Self> {
        Arc::new(HandWatcher {
            config,
            running: AtomicBool::new(false),
            state: Mutex::new(WatcherState {
                message: "待機中".into(),
                region: [0.05, 0.68, 0.90, 0.28],
                threshold: 0.60,
                card_ids: vec![],
                idol_id: None,
                templates: vec![],
                last_detected: vec![],
                events: vec![],
                last_preview_png: None,
                prev_raw: vec![],
                stable_hand: vec![],
                last_event_at: None,
            }),
        })
    }

    pub fn load_templates(card_ids: &[i64], idol_id: Option<&str>) -> Vec<CardTemplate> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for &cid in card_ids {
            if cid <= 0 || !seen.insert(cid) {
                continue;
            }
            let name = format!("{cid}.png");
            let Ok(bytes) = gkdata::get_image("skillCards", &name, idol_id) else {
                continue;
            };
            let Ok(img) = image::load_from_memory(&bytes) else {
                continue;
            };
            let rgb = img.to_rgb8();
            // 外枠・左上コスト・右下アイコンを避けて中央 64% のイラスト領域をテンプレート化
            let art = crop_rel(&rgb, [0.18, 0.16, 0.64, 0.60]);
            out.push(CardTemplate { card_id: cid, art });
        }
        out
    }

    fn capture_game(&self) -> Result<RgbImage, String> {
        let cfg = self.config.get();
        let title = s(&cfg["window_title"]);
        let hwnd = winapi::find_window(title)
            .or_else(dashboard::find_target_window)
            .ok_or_else(|| "学マスウィンドウが見つかりません（起動・非最小化を確認してください）".to_string())?;
        winapi::capture_client(hwnd, s(&cfg["capture_method"]))
            .ok_or_else(|| "ゲーム画面のキャプチャに失敗しました".to_string())
    }

    /// 1 枚のゲーム画面から手札領域内のカードを検出する．
    pub fn detect_in_image(img: &RgbImage, region: [f64; 4], threshold: f32, templates: &[CardTemplate]) -> Vec<DetectedCard> {
        if templates.is_empty() {
            return vec![];
        }
        let hand_crop = crop_rel(img, region);
        // 高速化のため横幅を最大 400px に縮小
        let target_w = hand_crop.width().min(400).max(64);
        let target_h = ((hand_crop.height() as f64) * (target_w as f64 / hand_crop.width().max(1) as f64))
            .round()
            .max(32.0) as u32;
        let small = resize_rgb(&hand_crop, target_w, target_h, FilterType::Triangle);
        let gray = FloatImg::cv_gray(&small);

        // 手札カードサイズを 3 スケールで探索（手札高さの 34% / 46% / 60%）
        let scales = [0.34_f64, 0.46, 0.60];
        let mut raw_hits: Vec<(i64, f32, f64, f64, f64, f64)> = Vec::new();

        for &sc in &scales {
            let th = ((target_h as f64) * sc).round().clamp(16.0, (target_h.saturating_sub(2)).max(16) as f64) as u32;
            let tw = ((th as f64) * 1.06).round().clamp(16.0, (target_w.saturating_sub(2)).max(16) as f64) as u32;
            if tw >= target_w || th >= target_h {
                continue;
            }
            for tpl in templates {
                let resized = resize_rgb(&tpl.art, tw, th, FilterType::Triangle);
                let tgray = FloatImg::cv_gray(&resized);
                let map = match_template(&gray, &tgray);
                if map.d.is_empty() {
                    continue;
                }
                // 同一カードが 2 枚手札にある場合も拾えるよう，ピークを最大 2 点抽出
                let mut bests: Vec<(f32, usize, usize)> = Vec::new();
                for y in (0..map.h).step_by(2) {
                    for x in (0..map.w).step_by(2) {
                        let v = map.d[y * map.w + x];
                        if v >= threshold {
                            bests.push((v, x, y));
                        }
                    }
                }
                bests.sort_by(|a, b| b.0.total_cmp(&a.0));
                let mut kept = 0;
                for (v, x, y) in bests {
                    let cx = x as f64 + tw as f64 * 0.5;
                    let cy = y as f64 + th as f64 * 0.5;
                    let dup = raw_hits.iter().any(|&(id, _, ox, oy, ow, _)| {
                        id == tpl.card_id && ((cx - ox).hypot(cy - oy) < ow * 0.55)
                    });
                    if dup {
                        continue;
                    }
                    raw_hits.push((tpl.card_id, v, cx, cy, tw as f64, th as f64));
                    kept += 1;
                    if kept >= 2 {
                        break;
                    }
                }
            }
        }

        // 全カード横断の NMS（同じ位置で最も一致度が高いカードを採用）
        raw_hits.sort_by(|a, b| b.1.total_cmp(&a.1));
        let mut chosen: Vec<(i64, f32, f64, f64, f64, f64)> = Vec::new();
        for hit in raw_hits {
            let overlap = chosen.iter().any(|&(_, _, ox, oy, ow, _)| {
                (hit.2 - ox).hypot(hit.3 - oy) < hit.4.min(ow) * 0.55
            });
            if !overlap {
                chosen.push(hit);
                if chosen.len() >= 5 {
                    break;
                }
            }
        }
        chosen.sort_by(|a, b| a.2.total_cmp(&b.2));

        chosen
            .into_iter()
            .map(|(card_id, score, cx, cy, tw, th)| DetectedCard {
                card_id,
                score,
                rect: [
                    ((cx - tw * 0.5) / target_w as f64).clamp(0.0, 1.0),
                    ((cy - th * 0.5) / target_h as f64).clamp(0.0, 1.0),
                    (tw / target_w as f64).clamp(0.0, 1.0),
                    (th / target_h as f64).clamp(0.0, 1.0),
                ],
            })
            .collect()
    }

    fn encode_preview(img: &RgbImage) -> Option<Vec<u8>> {
        let w = img.width().min(960);
        let h = ((img.height() as f64) * (w as f64 / img.width().max(1) as f64)).round() as u32;
        let scaled = imageops::resize(img, w.max(1), h.max(1), FilterType::Triangle);
        let mut buf = Cursor::new(Vec::new());
        scaled.write_to(&mut buf, image::ImageFormat::Png).ok()?;
        Some(buf.into_inner())
    }

    /// 監視設定を更新して 1 回だけ認識テスト（プレビュー付き）を実行する．
    pub fn probe(&self, card_ids: Vec<i64>, idol_id: Option<String>, region: [f64; 4], threshold: f32) -> Result<Value, String> {
        let templates = Self::load_templates(&card_ids, idol_id.as_deref());
        if templates.is_empty() {
            return Err("編成カードのテンプレート画像を読み込めませんでした".into());
        }
        let img = self.capture_game()?;
        let detected = Self::detect_in_image(&img, region, threshold, &templates);
        let preview = Self::encode_preview(&img);
        {
            let mut st = self.state.lock().unwrap();
            st.region = region;
            st.threshold = threshold;
            st.card_ids = card_ids;
            st.idol_id = idol_id;
            st.templates = templates;
            st.last_detected = detected.clone();
            st.last_preview_png = preview;
            st.message = format!("認識テスト完了：{} 枚のカードを検出", detected.len());
        }
        Ok(json!({
            "ok": true,
            "detected": detected.iter().map(|d| json!({
                "card_id": d.card_id,
                "score": (d.score * 1000.0).round() / 1000.0,
                "rect": d.rect,
            })).collect::<Vec<_>>(),
            "region": region,
        }))
    }

    pub fn start(self: &Arc<Self>, card_ids: Vec<i64>, idol_id: Option<String>, region: [f64; 4], threshold: f32) -> Result<Value, String> {
        let templates = Self::load_templates(&card_ids, idol_id.as_deref());
        if templates.is_empty() {
            return Err("編成カードのテンプレート画像を読み込めませんでした".into());
        }
        {
            let mut st = self.state.lock().unwrap();
            st.region = region;
            st.threshold = threshold;
            st.card_ids = card_ids;
            st.idol_id = idol_id;
            st.templates = templates;
            st.prev_raw.clear();
            st.stable_hand.clear();
            st.message = format!("観戦監視中（テンプレート {} 枚）", st.templates.len());
        }
        if !self.running.swap(true, Ordering::SeqCst) {
            let me = self.clone();
            thread::spawn(move || {
                while me.running.load(Ordering::SeqCst) {
                    me.tick();
                    thread::sleep(Duration::from_millis(350));
                }
            });
        }
        Ok(self.status())
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
        let mut st = self.state.lock().unwrap();
        st.message = format!("監視停止中（記録済み {} 件）", st.events.len());
    }

    pub fn clear(&self) {
        let mut st = self.state.lock().unwrap();
        st.events.clear();
        st.prev_raw.clear();
        st.stable_hand.clear();
        st.last_detected.clear();
        st.message = "記録ログをクリアしました".into();
    }

    pub fn preview_png(&self) -> Option<Vec<u8>> {
        self.state.lock().unwrap().last_preview_png.clone()
    }

    fn tick(&self) {
        let (region, threshold, templates) = {
            let st = self.state.lock().unwrap();
            (st.region, st.threshold, st.templates.clone())
        };
        let img = match self.capture_game() {
            Ok(i) => i,
            Err(e) => {
                self.state.lock().unwrap().message = e;
                return;
            }
        };
        let detected = Self::detect_in_image(&img, region, threshold, &templates);
        let mut ids: Vec<i64> = detected.iter().map(|d| d.card_id).collect();
        ids.sort_unstable();
        let avg_conf = if detected.is_empty() {
            0.0
        } else {
            detected.iter().map(|d| d.score).sum::<f32>() / detected.len() as f32
        };

        let mut st = self.state.lock().unwrap();
        st.last_detected = detected;

        // 1. 安定手札からの「ちょうど 1 枚消滅」を検知
        if st.stable_hand.len() >= 2 && ids != st.stable_hand {
            let cooldown_ok = st
                .last_event_at
                .map(|t| t.elapsed() >= Duration::from_millis(1200))
                .unwrap_or(true);
            if cooldown_ok {
                if let Some(chosen) = diff_single_removed(&st.stable_hand, &ids) {
                    let next_id = st.events.len() + 1;
                    let hand = st.stable_hand.clone();
                    st.events.push(PlayEvent {
                        id: next_id,
                        time: Local::now().format("%H:%M:%S").to_string(),
                        hand,
                        chosen,
                        confidence: avg_conf,
                    });
                    st.last_event_at = Some(Instant::now());
                    st.stable_hand.clear();
                    st.prev_raw = ids;
                    st.message = format!("札切りを記録しました（累計 {} 件）", st.events.len());
                    return;
                }
            }
        }

        // 2. 2 フレーム連続で同じ手札（2 枚以上）が見えたら安定手札として確定
        if ids.len() >= 2 && ids == st.prev_raw {
            st.stable_hand = ids.clone();
            st.message = format!("手札 {} 枚を安定認識中（累計 {} 件）", ids.len(), st.events.len());
        } else if ids.is_empty() {
            st.stable_hand.clear();
        }
        st.prev_raw = ids;
    }

    pub fn status(&self) -> Value {
        let st = self.state.lock().unwrap();
        json!({
            "running": self.running.load(Ordering::SeqCst),
            "message": st.message,
            "region": st.region,
            "threshold": st.threshold,
            "template_count": st.templates.len(),
            "detected": st.last_detected.iter().map(|d| json!({
                "card_id": d.card_id,
                "score": (d.score * 1000.0).round() / 1000.0,
                "rect": d.rect,
            })).collect::<Vec<_>>(),
            "events": st.events.iter().map(|e| json!({
                "id": e.id,
                "time": e.time,
                "hand": e.hand,
                "chosen": e.chosen,
                "confidence": (e.confidence * 1000.0).round() / 1000.0,
            })).collect::<Vec<_>>(),
        })
    }
}

/// マルチセット差分：`prev` からちょうど 1 枚だけ消えており，かつ他のカードが 1 枚以上 `curr` に残っていればそのカード ID を返す．
pub fn diff_single_removed(prev: &[i64], curr: &[i64]) -> Option<i64> {
    if prev.len() < 2 || curr.is_empty() {
        return None;
    }
    let mut rem: Vec<i64> = curr.to_vec();
    let mut removed = Vec::new();
    let mut kept = 0usize;
    for &p in prev {
        if let Some(pos) = rem.iter().position(|&c| c == p) {
            rem.remove(pos);
            kept += 1;
        } else {
            removed.push(p);
        }
    }
    if removed.len() == 1 && kept >= 1 {
        Some(removed[0])
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_single_played_card() {
        assert_eq!(diff_single_removed(&[10, 20, 30], &[10, 30]), Some(20));
        // 1 枚消えて 1 枚ドローで補充されたケース
        assert_eq!(diff_single_removed(&[10, 20, 30], &[10, 30, 40]), Some(20));
        // 同名カード 2 枚持ちから 1 枚消費
        assert_eq!(diff_single_removed(&[10, 10, 30], &[10, 30]), Some(10));
        // ターン終了で全入れ替わり → 記録しない
        assert_eq!(diff_single_removed(&[10, 20, 30], &[40, 50, 60]), None);
        // 変化なし → 記録しない
        assert_eq!(diff_single_removed(&[10, 20, 30], &[10, 20, 30]), None);
    }
}
