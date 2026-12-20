# 学マス リハーサル自動周回＆スコア集計ツール

学園アイドルマスター（PC 版）のコンテストのリハーサルを自動で周回し，結果画面のスコアを読み取って，キャラごとの平均（Ave）や分布を集計する Windows 用ツールです．

## ダウンロード

**[最新版の exe をダウンロード](../../releases/latest/download/GakumasRehearsalTool.exe)**（[リリース一覧](../../releases)）

- ダウンロードした `GakumasRehearsalTool.exe` を好きなフォルダに置いて起動するだけで使えます．
- 起動するとツールのウィンドウが開きます．詳しい使い方は画面の「📖 使い方」タブを見てください．
- 画面の表示に Windows 標準の WebView2 を使います（Windows 11 には入っています．Windows 10 で開かない場合は Microsoft の「WebView2 Runtime」を入れてください）．
- Python 版（v1）の `automation_config.json` / `references` / `sessions` / `data` を exe の横に置けば，そのまま引き継げます．
- 設定・参照画像・周回結果は exe と同じフォルダに保存されます．
- 初回は Windows の警告（SmartScreen）が出ることがあります．「詳細情報」→「実行」で起動できます．

## 主な機能

- リハーサルの自動周回（開始 → スキップ → 結果の撮影 → 終了 を繰り返し）
- 結果画面の数字読み取り（「ステージ合計 ＝ 3 人のスコア ＋ 最高スコア÷5」で検算・自動補正）
- 9 人のスコアのライブ集計（箱ひげ図・平均・中央値・Q1・Q3）
- 読み取り結果のレビュー・手修正
- 集計ダッシュボード（gktools と同じ形式の度数分布・箱ひげ図，CSV 読込）
- **ローカル コンテストシミュレーター**（`gakumas-engine` / `gakumas-data` 組み込み）
  - **データ自動アップデート**：カード・Pアイテム・ステージの最新 CSV を GitHub（`gakumas-tools`）からワンクリック／起動時自動チェックで取得・反映（オフライン時はキャッシュ／同梱データで動作，カード画像もオンデマンドキャッシュ）
  - **共有 URL 互換＆枠別・プラン適合フィルタ**：`gktools.unoeins.org` / `gktools.ris.moe` のシミュレーター URL 読込・書出，ステージのプラン・選択アイドルに応じた自動除外（試合中生成トークン・非表示枠の除外含む），ピッカーおよび入れ替え探索での 1 枠目固有／2 枠目以降サポカ・共通の自動切替，スキルカードのレア順並び替え（R→SR→SSR→SRサポカ→SSRサポカ），未強化・強化済みの交互表示，およびスキルカード上の色分けカスタマイズ回数バッジ表示に対応
  - **並列シミュレーション＆分析**：幅 900px 以上で左右独立スクロール＋実行バー上部固定（モニター作業領域への自動フィット・別ウィンドウ同時表示・WebView2 フォーカス安定化対応）の 2 カラム画面で，CPU スレッド数に応じた WebWorker 並列実行（並列数切替対応・最大 32 並列），目標スコア達成率，パラメータ最適化，カード／Pアイテム入れ替え探索（スキルカードのカスタム組み合わせ探索・色バッジ表示・一括採用対応），カード別統計，サンプルランログに対応
  - **リハーサル実測との直接比較**：自動周回セッションやダッシュボード DB の実測スコアとシミュレーション予測を差分表・相対度数ヒストグラム・並列箱ひげ図で比較
  - **AI キャリブレーション＆実機観戦学習**：
    - `buff / score / stamina / hand / cardsUsed` の 5 重みとカード別優先度（%）をプロファイル保存してシミュレーション・入れ替え探索へ適用
    - 自動周回の実測スコア分布（平均・中央値・Q1・Q3）に最も近づく AI 重みを並列自動探索
    - リハーサル観戦画面（スキップ OFF）の手札エリアを編成カード限定テンプレートマッチングで監視し，実機が切った札ログからペアワイズランキング学習でカード優先度を自動更新
- CSV 出力（gktools のリハーサル集計にそのまま読み込める形式あり）
- 編成違いのセッションの結合
- ホットキー：Ctrl+Shift+A 開始 / Ctrl+Shift+Q 中断 / Ctrl+Shift+S スクショ

## 注意

- ゲームを自動で操作するツールは，ゲームの利用規約に反する可能性があります．使用は自己責任でお願いします．
- 読み取り結果は検算していますが完全ではありません．

## ソースから動かす（開発者向け）

[Tauri](https://tauri.app/) 製です．画面は `static/*.html`（およびバンドル済み `static/gk-engine.js` / `static/gk-worker.js`），裏側（キャプチャ・クリック・ホットキー・OCR・集計・`gkdata` 自動更新キャッシュ）は `src-tauri/src/*.rs` の Rust です．
Rust と Visual Studio Build Tools（C++）が必要です（通常のビルドに Node.js は不要です．エンジン本体 `static/gk-engine.js` を再生成する場合のみ `tools/build-gk-engine.mjs` を Node.js で実行します）．

```powershell
cd src-tauri
cargo run              # 開発用に起動（設定・データはリポジトリのフォルダを使う．HTML の変更は再読み込みで反映）
cargo build --release  # target\release\GakumasRehearsalTool.exe ができる
```

v で始まるタグ（例 `v2.0.0`）を push すると，GitHub Actions が exe を作ってリリースに添付します．

## サードパーティライセンス

ローカルシミュレーター機能では [gakumas-tools](https://github.com/gakumas-tools/gakumas-tools)（Copyright (c) 2024-2026, risりす / BSD 3-Clause License）の `gakumas-data`・`gakumas-engine`・`gakumas-loadout`・シミュレーターユーティリティを利用しています．詳細は [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt) を参照してください．
