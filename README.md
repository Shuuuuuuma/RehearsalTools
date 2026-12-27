# 学マス リハーサル実機データ＆スコア集計ツール

学園アイドルマスター（PC 版）のコンテストのリハーサル実機データを収集し，結果画面のスコアを読み取って，キャラごとの平均（Ave）や分布を集計する Windows 用ツールです．

## ダウンロード

**[最新版の exe をダウンロード](../../releases/latest/download/GakumasRehearsalTool.exe)**（[リリース一覧](../../releases)）

- ダウンロードした `GakumasRehearsalTool.exe` を好きなフォルダに置いて起動するだけで使えます．
- 起動するとツールのウィンドウが開きます．詳しい使い方は画面の「📖 使い方」タブを見てください．
- 画面の表示に Windows 標準の WebView2 を使います（Windows 11 には入っています．Windows 10 で開かない場合は Microsoft の「WebView2 Runtime」を入れてください）．
- Python 版（v1）の `automation_config.json` / `references` / `sessions` / `data` を exe の横に置けば，そのまま引き継げます．
- 設定・参照画像・周回結果は exe と同じフォルダに保存されます．
- 初回は Windows の警告（SmartScreen）が出ることがあります．「詳細情報」→「実行」で起動できます．

## 主な機能

- リハーサル実機データの収集（開始 → スキップ → 結果の撮影 → 終了 の記録）
- 結果画面の数字読み取り（「ステージ合計 ＝ 3 人のスコア ＋ 最高スコア÷5」で検算・補正）
- 9 人のスコアのライブ集計（箱ひげ図・平均・中央値・Q1・Q3）
- 読み取り結果のレビュー・手修正
- 集計ダッシュボード（gktools と同じ形式の度数分布・箱ひげ図，CSV 読込）
- **ローカル コンテストシミュレーター**（**3 バージョン切替対応**：`unoeins版`〔`gktools.unoeins.org` 準拠エンジン＆データ〕／`ris版`〔`gktools.ris.moe` 本家エンジン＆データ〕／`koyoota版`〔`gakumas-sim-patch.pages.dev` 暫定データ入り〕をヘッダーから即時切替可能）
  - **バージョン別データ自動更新＆新版 exe 通知**：選択中バージョンごとに最新 CSV および非表示 ID リスト（`hidden.js`：未強化アイテム／カードの解禁を exe 再ビルドなしで即時反映）（`unoeins/gakumas-tools`・`gakumas-tools/gakumas-tools`・`gakumas-sim-patch.pages.dev` の暫定チャンク抽出〔ステージ／スキルカード／Pアイテム／Pアイドル〕）をワンクリック／起動時自動更新で取得・個別キャッシュ（オフライン時は各バージョン同梱データで動作，カード画像もオンデマンドキャッシュ）．あわせて起動時に GitHub Releases の最新版 exe を確認し，新しいバージョンがある場合はヘッダーに通知バッジを表示（リリースノート確認・ブラウザダウンロード・exe 自動更新再起動に対応）
  - **共有 URL 互換＆バージョン判別・枠別フィルタ**：`gktools.unoeins.org` / `gktools.ris.moe` / `gakumas-sim-patch.pages.dev` の共有 URL 読込（ドメインから対応バージョンへ切替・ステージ ID 差分引き継ぎ）＆選択中バージョン向け URL 書出，ステージのプラン・選択アイドルに応じた除外（試合中生成トークン・レジェンドカード・非表示枠の除外含む），ピッカーおよび入れ替え探索での 1 枠目固有／2 枠目以降サポカ・共通の切替，スキルカードのレア順並び替え（R→SR→SSR→SRサポカ→SSRサポカ），未強化・強化済みの交互表示，各メモリー行のコスト表示，ドラッグ＆ドロップによるスキルカード配置（カスタム込み）の入れ替え，およびスキルカード上の色分けカスタマイズ回数バッジ表示に対応
  - **並列シミュレーション＆分析**：幅 900px 以上で左右独立スクロール＋実行バー上部固定（モニター作業領域へのフィット・別ウィンドウ同時表示・WebView2 フォーカス安定化対応）の 2 カラム画面で，CPU スレッド数に応じた WebWorker 並列実行（並列数切替対応・最大 32 並列），目標スコア達成率，**各パラメータ（Vo/Da/Vi）＆体力最適化モード**（合計予算・上下限・固定枠制約付き Vo/Da/Vi 最適配分〔シーズン上限・シーズン 55+ 下限ペナルティ考慮〕，+100 限界効率表示，周辺候補の並列実シミュ検証，体力レンジ並列探索＆ピーク周辺 1 刻み精密化・スコア推移グラフ・99% 到達コスパ最小体力提示，および Vo/Da/Vi＋体力同時最適化・ワンクリック適用），カード／Pアイテム入れ替え探索（**探索除外〔禁止カード・Pアイテム指定モーダル＆未強化/強化済まとめ除外＆探索結果からのワンクリック即除外・即時保存〕**・空枠からの一括編成構築〔空枠全選択ボタン＆固定枠に固有重複がある状態からの探索対応〕・複数枠同時探索＆グループ一括トグル選択：反復最適化〔座標上昇法・最大 3 周〕＋カスタム奪取＆効用ベース最適再配分／ビームサーチ／層別枝刈り総当たり，最終別シード精密検証〔ホールドアウト 500〜1,000 回〕，チャンク分割評価＆Worker 異常検知で全枠選択時も省メモリ安定動作，カード 1 枚ごとのカスタム回数上限〔R=3 / SR3択=2 / SR2択・SSR=1〕と編成全体のカスタム枚数上限〔合計：通常 4・サポカ 2・固有 2〕考慮，単一枠カスタム維持／複数枠上限最適配分の分離設定・色バッジ表示・一括採用対応），カード別統計，サンプルランログに対応
  - **実機データとの直接比較**：収集した実機データセッションやダッシュボード DB の実機スコアとシミュレーション予測を差分表・相対度数ヒストグラム・並列箱ひげ図で比較
  - **AI キャリブレーション＆実機観戦学習**：
    - `buff / score / stamina / hand / cardsUsed` の 5 重みとカード別優先度（%）をプロファイル保存してシミュレーション・入れ替え探索へ適用（`unoeins` / `ris` / `koyoota` 全バージョン対応）
    - 実機データのスコア分布（平均・中央値・Q1・Q3）に最も近づく AI 重みを並列探索
    - リハーサル観戦画面（スキップ OFF）の手札エリアを編成カード限定テンプレートマッチングで監視し，実機が切った札ログからペアワイズランキング学習でカード優先度を更新
  - **自前シミュレータ構築向け データ収集モード（GUI ＆ ヘッドレス CLI）**：
    - **実機リハーサル観戦 1 ターントレース連続収集**：リハーサルをスキップ OFF で連続収集（指定回数または中断まで無限収集）し，各ターンの手札・選択カード・残りターン・属性（Vo/Da/Vi）・現在スコア・獲得スコア（ΔPt）・体力・元気・バフ状態（Windows OCR＋テンプレート認識）と結果画面の検算確定スコアを紐付けて `data/datasets/<dataset_id>/traces.jsonl`（および `runs.jsonl` / `results.csv`）へストリーム追記．非観戦ステージの個別スキップ高速化，ターン確定時の画面 PNG 保存，観戦ボタン・HUD 領域のドラッグ調整＆ワンクリック認識テストに対応
    - **固定編成・保存済み編成のシード連続トレース収集 ＆ 実機乖離検証**：シミュレーター画面の現在編成・保存済み編成を `data/collector_loadouts.json` へ自動同期し，同じ統一 JSONL スキーマ（手札・候補評価値・選択カード・バフ/体力状態・獲得スコア・乱数シード）でシードを連続変化させながら大量試行をストリーム保存．さらに収集した実機トレースに対して既存シミュレーターの候補評価値（`candidate_evals`）をシャドウ計算し，実機 AI とシミュ推奨の札切り一致率や乖離ターンを抽出可能
    - **ヘッドレス CLI 同梱**：GUI を開かずにターミナルから実機観戦トレースを連続収集する `GakumasDataCollector`（`tools/collect-rehearsal-cli.ps1`）と，Node.js でシード連続トレース生成および実機トレースへの候補評価値一括付与（`--enrich`）を行う `tools/collect-sim-traces.mjs` を同梱
- CSV 出力（gktools のリハーサル集計にそのまま読み込める形式あり）
- 編成違いのセッションの結合
- ホットキー：Ctrl+Shift+A 開始 / Ctrl+Shift+Q 中断 / Ctrl+Shift+S スクショ

## 注意

- 外部ツールによる操作は，ゲームの利用規約に反する可能性があります．使用は自己責任でお願いします．
- 読み取り結果は検算していますが完全ではありません．

## ソースから動かす（開発者向け）

[Tauri](https://tauri.app/) 製です．画面は `static/*.html`（およびバンドル済み `static/gk-engine-unoeins.js` / `static/gk-engine-ris.js` / `static/gk-worker.js`），裏側（キャプチャ・クリック・ホットキー・OCR・集計・`gkdata` キャッシュ）は `src-tauri/src/*.rs` の Rust です．
Rust と Visual Studio Build Tools（C++）が必要です（通常のビルドに Node.js は不要です．エンジン本体 `static/gk-engine-*.js` を再生成する場合のみ `tools/build-gk-engine.mjs` を Node.js で実行します）．

```powershell
cd src-tauri
cargo run              # 開発用に起動（設定・データはリポジトリのフォルダを使う．HTML の変更は再読み込みで反映）
cargo build --release  # target\release\GakumasRehearsalTool.exe と GakumasDataCollector.exe ができる
```

### ヘッドレス CLI（データ収集モード）

```powershell
# 1) 実機リハーサル観戦 1 ターントレース連続収集（--iterations 0 で q+Enter / Ctrl+C まで無限収集）
.\tools\collect-rehearsal-cli.ps1 --list-loadouts
.\tools\collect-rehearsal-cli.ps1 --probe
.\tools\collect-rehearsal-cli.ps1 --iterations 0 --watch 1 --loadout current

# 2) 固定編成／保存済み編成リストのシード連続 1 ターントレース収集 ＆ 実機トレースへの候補評価値付与（Node.js）
node tools/collect-sim-traces.mjs --loadout current --runs 10000 --seed 1
node tools/collect-sim-traces.mjs --loadout all --runs 0
node tools/collect-sim-traces.mjs --enrich <実機データセットID>
```

v で始まるタグ（例 `v2.0.0`）を push すると，GitHub Actions が exe を作ってリリースに添付します．

## サードパーティライセンス

ローカルシミュレーター機能では [gakumas-tools](https://github.com/gakumas-tools/gakumas-tools)（Copyright (c) 2024-2026, risりす / BSD 3-Clause License）の `gakumas-data`・`gakumas-engine`・`gakumas-loadout`・シミュレーターユーティリティを利用しています．詳細は [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt) を参照してください．
