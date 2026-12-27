//! gakumas-data（CSV 群・画像）のローカルキャッシュ管理と GitHub からの自動アップデート．
//!
//! - 初期データとして static/gkdata/*.csv を同梱（オフラインでも即動作）．
//! - 「データ更新」または起動時チェックで GitHub（gakumas-tools/gakumas-tools）から
//!   最新コミットを確認し，差分があれば 18 CSV を data/gkdata/csv/ へ保存する．
//! - スキルカード・Pアイテム・Pアイドル等の画像は表示時にオンデマンド取得し，
//!   data/gkdata/images/ にキャッシュする（exe サイズを増やさず新カードにも自動追従）．

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use chrono::Local;
use serde_json::{json, Value};
use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
    WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

use crate::paths;

/// 同梱 CSV を取得した時点のコミット SHA（unoeins / ris）．
pub const BUNDLED_COMMIT_UNOEINS: &str = "f6226e2c28dc4df684487f215b283b4d5e2aa850";
pub const BUNDLED_COMMIT_RIS: &str = "d7c32fbf87db3d2e75ad5457c57cbd549c31c2a2";
const APP_REPO: &str = "Shuuuuuuma/RehearsalTools";
/// 画像フォールバック用のリポジトリ一覧
const DATA_REPOS: &[&str] = &["unoeins/gakumas-tools", "gakumas-tools/gakumas-tools"];

pub fn normalize_profile(profile: Option<&str>) -> &'static str {
    match profile.unwrap_or("unoeins").trim() {
        "ris" => "ris",
        "koyoota" | "sim-patch" | "simpatch" | "patch" => "koyoota",
        _ => "unoeins",
    }
}

fn default_repo_for_profile(profile: &str) -> &'static str {
    match profile {
        "ris" => "gakumas-tools/gakumas-tools",
        "koyoota" => "gakumas-sim-patch.pages.dev",
        _ => "unoeins/gakumas-tools",
    }
}

fn bundled_commit_for_profile(profile: &str) -> &'static str {
    match profile {
        "ris" | "koyoota" => BUNDLED_COMMIT_RIS,
        _ => BUNDLED_COMMIT_UNOEINS,
    }
}

/// 管理対象の全 CSV ファイル名（gakumas-data/csv/ に対応）．
pub const CSV_FILES: &[&str] = &[
    "customizations.csv",
    "descriptions.csv",
    "idols.csv",
    "idol_road_effects.csv",
    "idol_road_patterns.csv",
    "idol_road_pattern_stages.csv",
    "idol_road_p_idol_effects.csv",
    "idol_road_stages.csv",
    "idol_road_texts.csv",
    "previews.csv",
    "produce_exams.csv",
    "p_drinks.csv",
    "p_idols.csv",
    "p_items.csv",
    "skill_cards.csv",
    "skill_cards_plus_plus.csv",
    "stages.csv",
    "stage_texts.csv",
];

/// プロファイル別の同梱フォールバック CSV を返す．
fn bundled_csv_base(name: &str) -> Option<String> {
    #[cfg(debug_assertions)]
    {
        fs::read_to_string(paths::data_root().join("static").join("gkdata").join(name)).ok()
    }
    #[cfg(not(debug_assertions))]
    {
        let s = match name {
            "customizations.csv" => include_str!("../../static/gkdata/customizations.csv"),
            "descriptions.csv" => include_str!("../../static/gkdata/descriptions.csv"),
            "idols.csv" => include_str!("../../static/gkdata/idols.csv"),
            "idol_road_effects.csv" => include_str!("../../static/gkdata/idol_road_effects.csv"),
            "idol_road_patterns.csv" => include_str!("../../static/gkdata/idol_road_patterns.csv"),
            "idol_road_pattern_stages.csv" => include_str!("../../static/gkdata/idol_road_pattern_stages.csv"),
            "idol_road_p_idol_effects.csv" => include_str!("../../static/gkdata/idol_road_p_idol_effects.csv"),
            "idol_road_stages.csv" => include_str!("../../static/gkdata/idol_road_stages.csv"),
            "idol_road_texts.csv" => include_str!("../../static/gkdata/idol_road_texts.csv"),
            "previews.csv" => include_str!("../../static/gkdata/previews.csv"),
            "produce_exams.csv" => include_str!("../../static/gkdata/produce_exams.csv"),
            "p_drinks.csv" => include_str!("../../static/gkdata/p_drinks.csv"),
            "p_idols.csv" => include_str!("../../static/gkdata/p_idols.csv"),
            "p_items.csv" => include_str!("../../static/gkdata/p_items.csv"),
            "skill_cards.csv" => include_str!("../../static/gkdata/skill_cards.csv"),
            "skill_cards_plus_plus.csv" => include_str!("../../static/gkdata/skill_cards_plus_plus.csv"),
            "stages.csv" => include_str!("../../static/gkdata/stages.csv"),
            "stage_texts.csv" => include_str!("../../static/gkdata/stage_texts.csv"),
            _ => return None,
        };
        Some(s.to_string())
    }
}

fn bundled_csv_ris_override(name: &str) -> Option<String> {
    #[cfg(debug_assertions)]
    {
        fs::read_to_string(paths::data_root().join("static").join("gkdata_ris").join(name)).ok()
    }
    #[cfg(not(debug_assertions))]
    {
        let s = match name {
            "descriptions.csv" => include_str!("../../static/gkdata_ris/descriptions.csv"),
            "p_idols.csv" => include_str!("../../static/gkdata_ris/p_idols.csv"),
            "p_items.csv" => include_str!("../../static/gkdata_ris/p_items.csv"),
            "produce_exams.csv" => include_str!("../../static/gkdata_ris/produce_exams.csv"),
            "skill_cards.csv" => include_str!("../../static/gkdata_ris/skill_cards.csv"),
            "skill_cards_plus_plus.csv" => include_str!("../../static/gkdata_ris/skill_cards_plus_plus.csv"),
            "stages.csv" => include_str!("../../static/gkdata_ris/stages.csv"),
            _ => return None,
        };
        Some(s.to_string())
    }
}

fn bundled_csv_simpatch_override(name: &str) -> Option<String> {
    #[cfg(debug_assertions)]
    {
        fs::read_to_string(paths::data_root().join("static").join("gkdata_simpatch").join(name)).ok()
    }
    #[cfg(not(debug_assertions))]
    {
        let s = match name {
            "p_idols.csv" => include_str!("../../static/gkdata_simpatch/p_idols.csv"),
            "p_items.csv" => include_str!("../../static/gkdata_simpatch/p_items.csv"),
            "skill_cards.csv" => include_str!("../../static/gkdata_simpatch/skill_cards.csv"),
            "stages.csv" => include_str!("../../static/gkdata_simpatch/stages.csv"),
            _ => return None,
        };
        Some(s.to_string())
    }
}

fn bundled_csv(profile: &str, name: &str) -> Option<String> {
    match profile {
        "koyoota" => bundled_csv_simpatch_override(name)
            .or_else(|| bundled_csv_ris_override(name))
            .or_else(|| bundled_csv_base(name)),
        "ris" => bundled_csv_ris_override(name).or_else(|| bundled_csv_base(name)),
        _ => bundled_csv_base(name),
    }
}

fn csv_cache_dir(profile: &str) -> PathBuf {
    paths::gkdata_dir().join("profiles").join(profile).join("csv")
}

fn img_cache_dir() -> PathBuf {
    paths::gkdata_dir().join("images")
}

fn meta_path(profile: &str) -> PathBuf {
    paths::gkdata_dir().join("profiles").join(profile).join("meta.json")
}

fn read_meta(profile: &str) -> Value {
    fs::read_to_string(meta_path(profile))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}))
}

fn has_full_cache(profile: &str) -> bool {
    let dir = csv_cache_dir(profile);
    CSV_FILES.iter().all(|f| dir.join(f).is_file())
}

/// 現在のデータ状態（キャッシュか同梱か，コミット SHA・更新日時など）を返す．
pub fn status(profile: Option<&str>) -> Value {
    let prof = normalize_profile(profile);
    let cached = has_full_cache(prof);
    let meta = read_meta(prof);
    let bundled_commit = bundled_commit_for_profile(prof);
    let commit_sha = if cached {
        meta["commit_sha"].as_str().unwrap_or(bundled_commit)
    } else {
        bundled_commit
    };
    let short_sha = meta["short_sha"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(&commit_sha[..commit_sha.len().min(7)]);
    json!({
        "profile": prof,
        "source": if cached { "cached" } else { "bundled" },
        "repo": meta["repo"].as_str().unwrap_or(default_repo_for_profile(prof)),
        "commit_sha": commit_sha,
        "short_sha": short_sha,
        "commit_date": meta["commit_date"].as_str().unwrap_or(""),
        "commit_message": meta["commit_message"].as_str().unwrap_or(""),
        "updated_at": meta["updated_at"].as_str().unwrap_or(""),
        "bundled_commit": bundled_commit,
        "csv_count": CSV_FILES.len(),
    })
}

/// 全 18 CSV を 1 つの JSON オブジェクトにまとめて返す（キャッシュ優先，無ければ同梱）．
pub fn csv_bundle(profile: Option<&str>) -> Value {
    let prof = normalize_profile(profile);
    let dir = csv_cache_dir(prof);
    let mut files = serde_json::Map::new();
    for &name in CSV_FILES {
        let content = fs::read_to_string(dir.join(name))
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| bundled_csv(prof, name))
            .unwrap_or_default();
        files.insert(name.to_string(), Value::String(content));
    }
    // 非表示 ID リスト（hidden.js）もキャッシュがあれば同梱して UI 側で動的反映する
    if let Ok(hidden_js) = fs::read_to_string(dir.join("hidden.js")) {
        if !hidden_js.trim().is_empty() {
            files.insert("hidden.js".to_string(), Value::String(hidden_js));
        }
    }
    json!({
        "profile": prof,
        "meta": status(Some(prof)),
        "files": files,
    })
}

/// Windows 標準 WinHTTP を使って HTTPS GET を行う（追加クレート不要）．
fn https_get(host: &str, path: &str, accept: Option<&str>) -> Result<(u16, Vec<u8>), String> {
    https_get_with_timeout(host, path, accept, 25_000)
}

fn https_get_with_timeout(host: &str, path: &str, accept: Option<&str>, recv_timeout_ms: i32) -> Result<(u16, Vec<u8>), String> {
    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
    let ua = wide(concat!("GakumasRehearsalTool/", env!("CARGO_PKG_VERSION")));
    let host_w = wide(host);
    let method_w = wide("GET");
    let path_w = wide(path);
    let headers_str = match accept {
        Some(a) => format!("Accept: {a}\r\n"),
        None => String::new(),
    };
    let headers_w = wide(&headers_str);

    struct Handle(*mut std::ffi::c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    unsafe {
        let session = Handle(WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if session.0.is_null() {
            return Err("WinHttpOpen に失敗しました".into());
        }
        let _ = WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, recv_timeout_ms);

        let conn = Handle(WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), 443, 0));
        if conn.0.is_null() {
            return Err(format!("{host} への接続準備に失敗しました"));
        }

        let req = Handle(WinHttpOpenRequest(
            conn.0,
            PCWSTR(method_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if req.0.is_null() {
            return Err("リクエスト作成に失敗しました".into());
        }

        // リダイレクトを自動追従
        let policy = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        let _ = WinHttpSetOption(
            Some(req.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&policy.to_ne_bytes()),
        );

        let hdr_opt = if headers_str.is_empty() {
            None
        } else {
            Some(&headers_w[..headers_w.len() - 1])
        };
        if WinHttpSendRequest(req.0, hdr_opt, None, 0, 0, 0).is_err() {
            return Err(format!("{host} への通信に失敗しました（オフラインの可能性があります）"));
        }
        if WinHttpReceiveResponse(req.0, std::ptr::null_mut()).is_err() {
            return Err(format!("{host} からの応答を受信できませんでした"));
        }

        let mut code: u32 = 0;
        let mut code_len = std::mem::size_of::<u32>() as u32;
        let _ = WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut code as *mut u32 as *mut std::ffi::c_void),
            &mut code_len,
            std::ptr::null_mut(),
        );

        let mut body = Vec::new();
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(req.0, &mut avail).is_err() || avail == 0 {
                break;
            }
            let mut chunk = vec![0u8; avail as usize];
            let mut read: u32 = 0;
            if WinHttpReadData(req.0, chunk.as_mut_ptr() as *mut std::ffi::c_void, avail, &mut read).is_err() || read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read as usize]);
        }

        Ok((code as u16, body))
    }
}

#[derive(Clone, Debug)]
struct RepoCommit {
    repo: String,
    sha: String,
    date: String,
    message: String,
}

fn fetch_latest_csv_commit(repo: &str) -> Result<RepoCommit, String> {
    let api_path = format!("/repos/{repo}/commits?path=packages/gakumas-data&per_page=1");
    let (code, body) = https_get("api.github.com", &api_path, Some("application/vnd.github+json"))?;
    if code != 200 {
        return Err(format!("{repo} の最新コミット取得に失敗しました（HTTP {code}）"));
    }
    let commits: Value = serde_json::from_slice(&body).map_err(|e| format!("{repo} の GitHub 応答解析失敗: {e}"))?;
    let latest = commits
        .as_array()
        .and_then(|a| a.first())
        .ok_or_else(|| format!("{repo} のコミット情報が見つかりませんでした"))?;
    let sha = latest["sha"].as_str().ok_or_else(|| "コミット SHA が取得できません".to_string())?.to_string();
    let date = latest["commit"]["committer"]["date"].as_str().unwrap_or("").to_string();
    let message = latest["commit"]["message"]
        .as_str()
        .unwrap_or("")
        .lines()
        .next()
        .unwrap_or("")
        .to_string();
    Ok(RepoCommit { repo: repo.to_string(), sha, date, message })
}

fn extract_json_array_at(src: &str, start_idx: usize) -> Option<&str> {
    let bytes = src.as_bytes();
    if bytes.get(start_idx).copied() != Some(b'[') {
        return None;
    }
    let mut depth = 0usize;
    let mut in_str = false;
    let mut esc = false;
    for i in start_idx..bytes.len() {
        let b = bytes[i];
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'[' => depth += 1,
            b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return src.get(start_idx..=i);
                }
            }
            _ => {}
        }
    }
    None
}

fn json_rows_to_csv(header_line: &str, rows: &[Value]) -> String {
    let headers: Vec<&str> = header_line.trim().split(',').collect();
    let mut out = String::with_capacity(rows.len() * 120);
    out.push_str(&headers.join(","));
    out.push('\n');
    for row in rows {
        for (idx, h) in headers.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            let raw = match row.get(*h) {
                Some(Value::Bool(true)) => "TRUE".to_string(),
                Some(Value::Bool(false)) => "FALSE".to_string(),
                Some(Value::Number(n)) => n.to_string(),
                Some(Value::String(s)) => s.clone(),
                _ => String::new(),
            };
            if raw.contains(',') || raw.contains('"') || raw.contains('\n') || raw.contains('\r') {
                out.push('"');
                out.push_str(&raw.replace('"', "\"\""));
                out.push('"');
            } else {
                out.push_str(&raw);
            }
        }
        out.push('\n');
    }
    out
}

/// gakumas-sim-patch.pages.dev の公開チャンクから暫定データ（stages / skill_cards / p_items）を取得する．
fn fetch_simpatch_overrides(base_csvs: &HashMap<String, String>) -> Result<(HashMap<String, String>, String), String> {
    let (code, html_bytes) = https_get("gakumas-sim-patch.pages.dev", "/ja/simulator/", None)?;
    if code != 200 {
        return Err(format!("gakumas-sim-patch.pages.dev の取得に失敗しました（HTTP {code}）"));
    }
    let html = String::from_utf8_lossy(&html_bytes);
    let mut chunks: Vec<String> = Vec::new();
    let mut rest = html.as_ref();
    while let Some(pos) = rest.find("/_next/static/chunks/") {
        let sub = &rest[pos..];
        let end = sub.find(|c: char| c == '"' || c == '\'' || c.is_whitespace()).unwrap_or(sub.len());
        let path = &sub[..end];
        if path.ends_with(".js") && !chunks.iter().any(|x| x == path) {
            chunks.push(path.to_string());
        }
        rest = &sub[end.max(1)..];
    }

    let mut overrides: HashMap<String, String> = HashMap::new();
    let mut sig_parts: Vec<String> = Vec::new();

    for chunk_path in chunks {
        if overrides.len() >= 4 {
            break;
        }
        let Ok((200, bytes)) = https_get("gakumas-sim-patch.pages.dev", &chunk_path, None) else {
            continue;
        };
        let Ok(js) = String::from_utf8(bytes) else { continue };

        // stages.csv
        if !overrides.contains_key("stages.csv") {
            if let Some(m) = js.find(r#"[{"id":1,"name":"シーズン1 ステージ1""#) {
                if let Some(arr_s) = extract_json_array_at(&js, m) {
                    if let Ok(rows) = serde_json::from_str::<Vec<Value>>(arr_s) {
                        if let Some(hdr) = base_csvs.get("stages.csv").and_then(|s| s.lines().next()) {
                            overrides.insert("stages.csv".into(), json_rows_to_csv(hdr, &rows));
                            sig_parts.push(chunk_path.clone());
                        }
                    }
                }
            }
        }
        // p_idols.csv
        if !overrides.contains_key("p_idols.csv") && js.contains(r#""recommendedEffect""#) {
            if let Some(m) = js.find(r#"[{"id":1,"idolId":"#) {
                if let Some(arr_s) = extract_json_array_at(&js, m) {
                    if let Ok(rows) = serde_json::from_str::<Vec<Value>>(arr_s) {
                        if rows.len() > 100 && rows[0].get("recommendedEffect").is_some() {
                            if let Some(hdr) = base_csvs.get("p_idols.csv").and_then(|s| s.lines().next()) {
                                overrides.insert("p_idols.csv".into(), json_rows_to_csv(hdr, &rows));
                                sig_parts.push(chunk_path.clone());
                            }
                        }
                    }
                }
            }
        }
        // skill_cards.csv
        if !overrides.contains_key("skill_cards.csv") && js.contains(r#""availableCustomizations""#) {
            if let Some(m) = js.find(r#"[{"id":1,"name":"#) {
                if let Some(arr_s) = extract_json_array_at(&js, m) {
                    if let Ok(rows) = serde_json::from_str::<Vec<Value>>(arr_s) {
                        if rows.len() > 500 && rows[0].get("availableCustomizations").is_some() {
                            if let Some(hdr) = base_csvs.get("skill_cards.csv").and_then(|s| s.lines().next()) {
                                overrides.insert("skill_cards.csv".into(), json_rows_to_csv(hdr, &rows));
                                sig_parts.push(chunk_path.clone());
                            }
                        }
                    }
                }
            }
        }
        // p_items.csv
        if !overrides.contains_key("p_items.csv") && js.contains(r#""mode":"stage""#) {
            if let Some(m) = js.find(r#"[{"id":1,"name":"#) {
                if let Some(arr_s) = extract_json_array_at(&js, m) {
                    if let Ok(rows) = serde_json::from_str::<Vec<Value>>(arr_s) {
                        if rows.len() > 200 && rows[0].get("mode").is_some() && rows[0].get("availableCustomizations").is_none() {
                            if let Some(hdr) = base_csvs.get("p_items.csv").and_then(|s| s.lines().next()) {
                                overrides.insert("p_items.csv".into(), json_rows_to_csv(hdr, &rows));
                                sig_parts.push(chunk_path.clone());
                            }
                        }
                    }
                }
            }
        }
    }

    if overrides.is_empty() {
        return Err("gakumas-sim-patch.pages.dev から暫定データを検出できませんでした".into());
    }
    sig_parts.sort();
    let tag = sig_parts
        .first()
        .and_then(|s| s.rsplit('/').next())
        .map(|s| s.trim_end_matches(".js").to_string())
        .unwrap_or_else(|| "patch".into());
    Ok((overrides, tag))
}

fn download_csvs_from_github(
    profile: &str,
    primary: &RepoCommit,
    fallback: Option<&RepoCommit>,
) -> Result<HashMap<String, String>, String> {
    let mut downloaded: HashMap<String, String> = HashMap::with_capacity(CSV_FILES.len());
    let chunks: Vec<Vec<&str>> = CSV_FILES.chunks(5).map(|c| c.to_vec()).collect();
    let mut handles = Vec::new();
    for chunk in chunks {
        let primary = primary.clone();
        let fallback = fallback.cloned();
        let prof = profile.to_string();
        handles.push(std::thread::spawn(move || -> Result<Vec<(String, String)>, String> {
            let mut part = Vec::new();
            for name in chunk {
                let p_path = format!("/{}/{}/packages/gakumas-data/csv/{name}", primary.repo, primary.sha);
                let (c, bytes) = https_get("raw.githubusercontent.com", &p_path, None)?;
                let text = if c == 200 {
                    String::from_utf8(bytes).map_err(|_| format!("{name} の UTF-8 変換に失敗しました"))?
                } else if c == 404 {
                    let mut fb_text = None;
                    if let Some(fb) = &fallback {
                        let fb_path = format!("/{}/{}/packages/gakumas-data/csv/{name}", fb.repo, fb.sha);
                        if let Ok((200, fb_bytes)) = https_get("raw.githubusercontent.com", &fb_path, None) {
                            if let Ok(s) = String::from_utf8(fb_bytes) {
                                if !s.trim().is_empty() {
                                    fb_text = Some(s);
                                }
                            }
                        }
                    }
                    fb_text
                        .or_else(|| bundled_csv(&prof, name))
                        .ok_or_else(|| format!("{name} の取得に失敗しました（HTTP 404）"))?
                } else {
                    return Err(format!("{name} の取得に失敗しました（HTTP {c}）"));
                };
                if text.trim().is_empty() {
                    return Err(format!("{name} が空でした"));
                }
                part.push((name.to_string(), text));
            }
            Ok(part)
        }));
    }
    for h in handles {
        let part = h.join().map_err(|_| "ダウンロードスレッドでエラーが発生しました".to_string())??;
        for (k, v) in part {
            downloaded.insert(k, v);
        }
    }
    // 非表示 ID リスト（utils/hidden.js）も併せて取得し，未強化アイテム／カードの解禁に exe 更新なしで追従できるようにする
    let hidden_path = format!("/{}/{}/packages/gakumas-data/utils/hidden.js", primary.repo, primary.sha);
    if let Ok((200, bytes)) = https_get("raw.githubusercontent.com", &hidden_path, None) {
        if let Ok(text) = String::from_utf8(bytes) {
            if !text.trim().is_empty() {
                downloaded.insert("hidden.js".to_string(), text);
            }
        }
    }
    Ok(downloaded)
}

/// 指定プロファイル（unoeins / ris / koyoota）の最新 CSV を取得・保存する．
pub fn check_and_update(profile: Option<&str>, force: bool) -> Result<Value, String> {
    let prof = normalize_profile(profile);

    let (primary, fallback) = match prof {
        "ris" => (fetch_latest_csv_commit("gakumas-tools/gakumas-tools")?, None),
        "koyoota" => (fetch_latest_csv_commit("gakumas-tools/gakumas-tools")?, None),
        _ => (
            fetch_latest_csv_commit("unoeins/gakumas-tools")?,
            fetch_latest_csv_commit("gakumas-tools/gakumas-tools").ok(),
        ),
    };

    let current = status(Some(prof));
    let cur_sha = current["commit_sha"].as_str().unwrap_or("");
    let short_repo = match prof {
        "ris" => "ris",
        "koyoota" => "koyoota",
        _ => "unoeins",
    };

    if prof != "koyoota" && !force && cur_sha == primary.sha && current["source"] == "cached" {
        return Ok(json!({
            "updated": false,
            "up_to_date": true,
            "message": format!("すでに最新データです（{short_repo} / {}）", &primary.sha[..primary.sha.len().min(7)]),
            "meta": current,
        }));
    }

    let mut downloaded = download_csvs_from_github(prof, &primary, fallback.as_ref())?;
    let mut final_sha = primary.sha.clone();
    let mut final_short = primary.sha[..primary.sha.len().min(7)].to_string();
    let mut final_repo = primary.repo.clone();
    let mut final_msg = primary.message.clone();

    if prof == "koyoota" {
        let (overrides, tag) = fetch_simpatch_overrides(&downloaded)?;
        let n_ov = overrides.len();
        for (k, v) in overrides {
            downloaded.insert(k, v);
        }
        final_sha = format!("{}@{tag}", &primary.sha[..primary.sha.len().min(7)]);
        final_short = format!("koyoota/{}", &primary.sha[..primary.sha.len().min(7)]);
        final_repo = "gakumas-sim-patch.pages.dev".into();
        final_msg = format!("暫定データ {n_ov} 種適用（ベース ris {}）", &primary.sha[..primary.sha.len().min(7)]);
        if !force && cur_sha == final_sha && current["source"] == "cached" {
            return Ok(json!({
                "updated": false,
                "up_to_date": true,
                "message": format!("すでに最新データです（koyoota / {}）", final_short),
                "meta": current,
            }));
        }
    }

    let dir = csv_cache_dir(prof);
    fs::create_dir_all(&dir).map_err(|e| format!("キャッシュフォルダを作成できません: {e}"))?;
    for (name, text) in &downloaded {
        fs::write(dir.join(name), text).map_err(|e| format!("{name} の保存に失敗しました: {e}"))?;
    }

    let meta = json!({
        "profile": prof,
        "repo": final_repo,
        "commit_sha": final_sha,
        "short_sha": final_short,
        "commit_date": primary.date,
        "commit_message": final_msg,
        "updated_at": Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
    });
    fs::write(meta_path(prof), serde_json::to_string_pretty(&meta).unwrap_or_default())
        .map_err(|e| format!("メタデータの保存に失敗しました: {e}"))?;

    if let Ok(mut neg) = neg_img_cache().lock() {
        neg.clear();
    }

    Ok(json!({
        "updated": true,
        "up_to_date": true,
        "message": format!("最新データへ更新しました（{short_repo} / {final_short}）"),
        "meta": status(Some(prof)),
    }))
}

fn neg_img_cache() -> &'static Mutex<HashSet<String>> {
    static CACHE: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashSet::new()))
}

fn valid_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.ends_with(".png")
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
        && !name.contains("..")
}

/// カード・Pアイテム・Pアイドル等のアイコン画像をキャッシュまたは GitHub Raw から取得する．
pub fn get_image(kind: &str, name: &str, idol_id: Option<&str>) -> Result<Vec<u8>, (u16, String)> {
    let remote_sub = match kind {
        "skillCards" => "skillCards/icons",
        "pItems" => "pItems/icons",
        "pIdols" => "pIdols",
        "idols" => "idols",
        "pDrinks" => "pDrinks/icons",
        _ => return Err((400, "不正な画像種別です".into())),
    };
    if !valid_filename(name) {
        return Err((400, "不正なファイル名です".into()));
    }

    // 1. ローカルキャッシュ確認
    let cache_dir = img_cache_dir().join(kind);
    let cache_file = cache_dir.join(name);
    if let Ok(bytes) = fs::read(&cache_file) {
        if !bytes.is_empty() {
            return Ok(bytes);
        }
    }

    // 2. 既に 404 が確定していれば即 404
    let key = format!("{kind}/{name}");
    if neg_img_cache().lock().map(|s| s.contains(&key)).unwrap_or(false) {
        return Err((404, "画像が見つかりません".into()));
    }

    // 3. GitHub Raw から取得（skillCards のみ {id}.png が無ければ {id}_{idolId}.png / {id}_1.png をフォールバック）
    let mut candidates = vec![name.to_string()];
    if kind == "skillCards" && !name.contains('_') {
        let stem = name.trim_end_matches(".png");
        if let Some(iid) = idol_id.filter(|s| s.chars().all(|c| c.is_ascii_digit()) && !s.is_empty()) {
            candidates.push(format!("{stem}_{iid}.png"));
        }
        if idol_id != Some("1") {
            candidates.push(format!("{stem}_1.png"));
        }
    }

    for cand in candidates {
        for &repo in DATA_REPOS {
            let path = format!("/{repo}/master/packages/gakumas-images/images/{remote_sub}/{cand}");
            if let Ok((200, bytes)) = https_get("raw.githubusercontent.com", &path, None) {
                if !bytes.is_empty() {
                    let _ = fs::create_dir_all(&cache_dir);
                    let _ = fs::write(&cache_file, &bytes);
                    return Ok(bytes);
                }
            }
        }
    }

    if let Ok(mut neg) = neg_img_cache().lock() {
        neg.insert(key);
    }
    Err((404, "画像が見つかりません".into()))
}

fn ai_profiles_path() -> PathBuf {
    paths::gkdata_dir().join("ai_profiles.json")
}

/// 学習・保存した AI キャリブレーションプロファイル一覧を読み込む．
pub fn load_ai_profiles() -> Value {
    fs::read_to_string(ai_profiles_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .filter(|v: &Value| v.is_array())
        .unwrap_or_else(|| json!([]))
}

/// AI キャリブレーションプロファイル一覧を保存する．
pub fn save_ai_profiles(profiles: &Value) -> Result<(), String> {
    if !profiles.is_array() {
        return Err("profiles は配列である必要があります".into());
    }
    fs::create_dir_all(paths::gkdata_dir()).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(profiles).map_err(|e| e.to_string())?;
    fs::write(ai_profiles_path(), text).map_err(|e| e.to_string())
}

/// `"v2.2.0"` や `"2.2.0"` 形式のバージョン文字列を `(major, minor, patch)` に分解する．
pub fn parse_semver(tag: &str) -> Option<(u64, u64, u64)> {
    let s = tag.trim().trim_start_matches(['v', 'V']);
    let core = s.split(['-', '+']).next()?;
    let mut it = core.split('.');
    let major = it.next()?.parse().ok()?;
    let minor = it.next().unwrap_or("0").parse().ok()?;
    let patch = it.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

/// `latest` が `current` より新しいバージョンなら true を返す．
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(c), Some(l)) => l > c,
        _ => false,
    }
}

/// GitHub Releases の最新版を確認し，現在の exe より新しい版があるか返す．
pub fn check_app_update() -> Result<Value, String> {
    let current = env!("CARGO_PKG_VERSION");
    let path = format!("/repos/{APP_REPO}/releases/latest");
    let (code, body) = https_get("api.github.com", &path, Some("application/vnd.github+json"))?;
    if code != 200 {
        return Err(format!("リリース情報を取得できませんでした（HTTP {code}）"));
    }
    let rel: Value = serde_json::from_slice(&body).map_err(|e| format!("JSON 解析エラー: {e}"))?;
    let latest = rel["tag_name"].as_str().unwrap_or("").to_string();
    let release_url = rel["html_url"]
        .as_str()
        .map(String::from)
        .unwrap_or_else(|| format!("https://github.com/{APP_REPO}/releases/latest"));
    let download_url = rel["assets"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .find(|a| a["name"].as_str().is_some_and(|n| n.ends_with(".exe")))
                .and_then(|a| a["browser_download_url"].as_str())
        })
        .map(String::from)
        .unwrap_or_else(|| format!("https://github.com/{APP_REPO}/releases/latest/download/GakumasRehearsalTool.exe"));
    let notes = rel["body"].as_str().unwrap_or("").to_string();
    let published_at = rel["published_at"].as_str().unwrap_or("").to_string();
    let has_update = is_newer_version(current, &latest);

    Ok(json!({
        "current": current,
        "latest": latest,
        "has_update": has_update,
        "release_url": release_url,
        "download_url": download_url,
        "notes": notes,
        "published_at": published_at,
        "can_self_update": !cfg!(debug_assertions),
    }))
}

/// 最新 exe をダウンロードし，現プロセス終了後に差し替えて再起動するスクリプトを起動する（リリース版のみ）．
pub fn download_and_prepare_self_update(download_url: &str) -> Result<Value, String> {
    if cfg!(debug_assertions) {
        return Err("開発起動（cargo run）中はアプリ更新できません．リリースページから確認してください．".into());
    }
    let prefix = format!("https://github.com/{APP_REPO}/releases/");
    if !download_url.starts_with(&prefix) {
        return Err("許可されていないダウンロード URL です".into());
    }
    let path = &download_url["https://github.com".len()..];
    let (code, bytes) = https_get_with_timeout("github.com", path, Some("application/octet-stream"), 120_000)?;
    if code != 200 {
        return Err(format!("最新 exe のダウンロードに失敗しました（HTTP {code}）"));
    }
    if bytes.len() < 1_000_000 || !bytes.starts_with(b"MZ") {
        return Err("ダウンロードしたファイルが有効な Windows 実行ファイルではありません".into());
    }

    let cur_exe = std::env::current_exe().map_err(|e| format!("実行ファイルパス取得エラー: {e}"))?;
    let new_exe = cur_exe.with_extension("exe.new");
    let old_exe = cur_exe.with_extension("exe.old");
    fs::write(&new_exe, &bytes).map_err(|e| format!("一時ファイルの保存に失敗しました: {e}"))?;

    let pid = std::process::id();
    let esc_ps = |p: &std::path::Path| p.to_string_lossy().replace('\'', "''");
    let script = format!(
        "Wait-Process -Id {pid} -Timeout 15 -ErrorAction SilentlyContinue; \
         Start-Sleep -Milliseconds 400; \
         $cur = '{cur}'; $new = '{new}'; $old = '{old}'; \
         Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue; \
         Move-Item -LiteralPath $cur -Destination $old -Force; \
         Move-Item -LiteralPath $new -Destination $cur -Force; \
         Start-Process -FilePath $cur; \
         Start-Sleep -Seconds 2; \
         Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue",
        cur = esc_ps(&cur_exe),
        new = esc_ps(&new_exe),
        old = esc_ps(&old_exe),
    );

    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("powershell")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("更新スクリプトの起動に失敗しました: {e}"))?;

    Ok(json!({ "ok": true, "restarting": true }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_csvs_all_present() {
        for prof in ["unoeins", "ris", "koyoota"] {
            let bundle = csv_bundle(Some(prof));
            let files = bundle["files"].as_object().expect("files object");
            assert_eq!(files.len(), CSV_FILES.len(), "profile={prof}");
            for &name in CSV_FILES {
                let text = files.get(name).and_then(|v| v.as_str()).unwrap_or("");
                assert!(!text.trim().is_empty(), "profile={prof} {name} が空です");
            }
        }
        let u = csv_bundle(Some("unoeins"));
        assert!(u["files"]["stages.csv"].as_str().unwrap().contains("223,シーズン58 ステージ3"));
        let sp = csv_bundle(Some("koyoota"));
        assert!(sp["files"]["stages.csv"].as_str().unwrap().contains("9583,シーズン58 ステージ3"));
        assert!(sp["files"]["skill_cards.csv"].as_str().unwrap().contains("setConcentrationEffectBuff(0.1,2)"));
    }

    #[test]
    fn filename_validation_rejects_traversal() {
        assert!(valid_filename("123.png"));
        assert!(valid_filename("100_1.png"));
        assert!(!valid_filename("../secret.png"));
        assert!(!valid_filename("a/b.png"));
        assert!(!valid_filename("123.jpg"));
        assert!(!valid_filename(""));
    }

    #[test]
    fn semver_comparison_works() {
        assert!(is_newer_version("2.1.0", "v2.2.0"));
        assert!(is_newer_version("2.2.0", "v2.2.1"));
        assert!(is_newer_version("2.9.0", "v2.10.0"));
        assert!(!is_newer_version("2.2.0", "v2.2.0"));
        assert!(!is_newer_version("2.2.0", "v2.1.9"));
        assert!(!is_newer_version("2.2.0", ""));
    }
}
