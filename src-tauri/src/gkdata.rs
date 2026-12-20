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

/// 同梱 CSV を取得した時点の gakumas-tools コミット SHA．
pub const BUNDLED_COMMIT: &str = "be37b035f5e59be5b47a183bbebc55684c3367af";
const APP_REPO: &str = "Shuuuuuuma/RehearsalTools";
/// CSV・画像の取得元リポジトリ（両方の最新コミット日時を比較し，より新しい方を優先して取得する）
const DATA_REPOS: &[&str] = &["unoeins/gakumas-tools", "gakumas-tools/gakumas-tools"];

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

/// 同梱の初期フォールバック CSV を返す．
fn bundled_csv(name: &str) -> Option<String> {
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

fn csv_cache_dir() -> PathBuf {
    paths::gkdata_dir().join("csv")
}

fn img_cache_dir() -> PathBuf {
    paths::gkdata_dir().join("images")
}

fn meta_path() -> PathBuf {
    paths::gkdata_dir().join("meta.json")
}

fn read_meta() -> Value {
    fs::read_to_string(meta_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}))
}

fn has_full_cache() -> bool {
    let dir = csv_cache_dir();
    CSV_FILES.iter().all(|f| dir.join(f).is_file())
}

/// 現在のデータ状態（キャッシュか同梱か，コミット SHA・更新日時など）を返す．
pub fn status() -> Value {
    let cached = has_full_cache();
    let meta = read_meta();
    let commit_sha = if cached {
        meta["commit_sha"].as_str().unwrap_or(BUNDLED_COMMIT)
    } else {
        BUNDLED_COMMIT
    };
    json!({
        "source": if cached { "cached" } else { "bundled" },
        "repo": meta["repo"].as_str().unwrap_or("gakumas-tools/gakumas-tools"),
        "commit_sha": commit_sha,
        "short_sha": &commit_sha[..commit_sha.len().min(7)],
        "commit_date": meta["commit_date"].as_str().unwrap_or(""),
        "commit_message": meta["commit_message"].as_str().unwrap_or(""),
        "updated_at": meta["updated_at"].as_str().unwrap_or(""),
        "bundled_commit": BUNDLED_COMMIT,
        "csv_count": CSV_FILES.len(),
    })
}

/// 全 18 CSV を 1 つの JSON オブジェクトにまとめて返す（キャッシュ優先，無ければ同梱）．
pub fn csv_bundle() -> Value {
    let dir = csv_cache_dir();
    let mut files = serde_json::Map::new();
    for &name in CSV_FILES {
        let content = fs::read_to_string(dir.join(name))
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| bundled_csv(name))
            .unwrap_or_default();
        files.insert(name.to_string(), Value::String(content));
    }
    json!({
        "meta": status(),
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
    let api_path = format!("/repos/{repo}/commits?path=packages/gakumas-data/csv&per_page=1");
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

/// GitHub 上の unoeins/gakumas-tools と gakumas-tools/gakumas-tools の最新コミットを比較し，
/// より新しい方を優先して全 18 CSV を取得・保存する（片方に無い CSV はもう片方／同梱へフォールバック）．
pub fn check_and_update(force: bool) -> Result<Value, String> {
    let mut found: Vec<RepoCommit> = Vec::new();
    let mut last_err = String::new();
    for &repo in DATA_REPOS {
        match fetch_latest_csv_commit(repo) {
            Ok(rc) => found.push(rc),
            Err(e) => last_err = e,
        }
    }
    if found.is_empty() {
        return Err(if last_err.is_empty() {
            "GitHub API から最新情報を取得できませんでした".into()
        } else {
            last_err
        });
    }
    // コミット日時（ISO-8601 UTC）が最も新しいリポジトリを優先
    found.sort_by(|a, b| b.date.cmp(&a.date));
    let primary = found[0].clone();
    let fallback = found.get(1).cloned();

    let current = status();
    let cur_sha = current["commit_sha"].as_str().unwrap_or("");
    let cur_repo = current["repo"].as_str().unwrap_or("");
    let short_repo = primary.repo.split('/').next().unwrap_or(&primary.repo);
    if !force && cur_sha == primary.sha && cur_repo == primary.repo {
        return Ok(json!({
            "updated": false,
            "up_to_date": true,
            "message": format!("すでに最新データです（{short_repo} / {}）", &primary.sha[..primary.sha.len().min(7)]),
            "meta": current,
        }));
    }

    // 18 個の CSV を最大 4 並列で取得（primary で 404 のファイルは fallback → 同梱へフォールバック）
    let mut downloaded: HashMap<String, String> = HashMap::with_capacity(CSV_FILES.len());
    let chunks: Vec<Vec<&str>> = CSV_FILES.chunks(5).map(|c| c.to_vec()).collect();
    let mut handles = Vec::new();
    for chunk in chunks {
        let primary = primary.clone();
        let fallback = fallback.clone();
        handles.push(std::thread::spawn(move || -> Result<Vec<(String, String)>, String> {
            let mut part = Vec::new();
            for name in chunk {
                let p_path = format!("/{}/{}/packages/gakumas-data/csv/{name}", primary.repo, primary.sha);
                let (c, bytes) = https_get("raw.githubusercontent.com", &p_path, None)?;
                let text = if c == 200 {
                    String::from_utf8(bytes).map_err(|_| format!("{name} の UTF-8 変換に失敗しました"))?
                } else if c == 404 {
                    // 片方のリポジトリに未存在の CSV（例: unoeins 側の previews.csv）はフォールバック取得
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
                    fb_text.or_else(|| bundled_csv(name)).ok_or_else(|| format!("{name} の取得に失敗しました（HTTP 404）"))?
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

    let dir = csv_cache_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("キャッシュフォルダを作成できません: {e}"))?;
    for (name, text) in &downloaded {
        fs::write(dir.join(name), text).map_err(|e| format!("{name} の保存に失敗しました: {e}"))?;
    }

    let meta = json!({
        "repo": primary.repo,
        "commit_sha": primary.sha,
        "commit_date": primary.date,
        "commit_message": primary.message,
        "updated_at": Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
    });
    fs::write(meta_path(), serde_json::to_string_pretty(&meta).unwrap_or_default())
        .map_err(|e| format!("メタデータの保存に失敗しました: {e}"))?;

    // 失敗画像キャッシュもクリア（新カード追加で画像が生えた可能性があるため）
    if let Ok(mut neg) = neg_img_cache().lock() {
        neg.clear();
    }

    Ok(json!({
        "updated": true,
        "up_to_date": true,
        "message": format!("最新データへ更新しました（{short_repo} / {}）", &primary.sha[..primary.sha.len().min(7)]),
        "meta": status(),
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
        return Err("開発起動（cargo run）中は自動差し替えできません．リリースページから確認してください．".into());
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
        let bundle = csv_bundle();
        let files = bundle["files"].as_object().expect("files object");
        assert_eq!(files.len(), CSV_FILES.len());
        for &name in CSV_FILES {
            let text = files.get(name).and_then(|v| v.as_str()).unwrap_or("");
            assert!(!text.trim().is_empty(), "{name} が空です");
        }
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
