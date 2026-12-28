# dotrs-audio-cli (v0.1.0)

`dotrs` と `dotrs-audio` を基盤とする、外部 crates.io 依存ゼロ・`#![no_std]`・`#![forbid(unsafe_code)]` のクロスプラットフォーム オーディオ CLI ツールです。

リアルタイム 3 バスミキシング（`BGM` + `MIC` + `SYNTH`）、全 11 系統オーディオコンテナの解析・相互変換・ベンチマーク、ニーモニックマルチボイス波形エディタ、リアルタイムストリーミング録音合成（`out file` / `out both` / 途中 `rec start`・`rec stop`）、4 バス Peak/RMS dBFS レベルメータ、ヘッドレス自己診断（`doctor`）を単一バイナリで提供します。

## 設計方針

- **外部依存ゼロ・Pure Safe Rust**：全 5 クレートで `edition = "2024"`、`panic = "abort"`、`#![no_std]`、`#![forbid(unsafe_code)]`、OS 条件分岐ゼロを厳守します。
- **完全 Panic-Free・境界安全**：リポジトリ全域でパニック誘発トークン・直接添字・範囲スライス・未検証演算を禁止し、3 環境（Windows MSVC / WSL Debian glibc / WSL Alpine musl）の自動監査ランナーで継続検証します。
- **最小リンク保証**：`dotrs-audio-cli-link-probe` に対する COFF / ELF インポート監査により、禁止 8 ライブラリ（`ws2_32`, `secur32`, `crypt32`, `ncrypt`, `libssl`, `libcrypto`, `libpulse`, `libasound`）の非リンクを常時保証します（Windows は `KERNEL32.dll` / `ole32.dll` のみ、Linux は `libc` のみ）。

## ワークスペース構成

- `crates/dotrs-audio-cli-core`：コアライブラリ（`error`, `shell`, `synth_edit`, `tools`, `engine`）
- `crates/dotrs-audio-cli`：CLI 実行バイナリ
- `tests/link-probe`：全公開モジュール到達・非リンク監査用 `cdylib` プローブ（`lib.rs` / `probe_cli.rs`）
- `tests/suite`：3 環境共通 `#![no_std]` テストスイート（全 31 件）
- `tests/runner`：3 環境ビルド／実行／ソース機械品質監査／非リンク監査ランナー

## ビルド・検証コマンド

```sh
cargo fmt --all
cargo fmt --all -- --check
cargo test-all
```

Windows MSVC / WSL `dotrs-debian` (glibc) / WSL `dotrs-alpine` (musl) の 3 環境すべてで、ソースコード機械品質監査・Phase 1 ライブラリビルド計測（上限 5.000 秒）・Phase 2 テストスイートビルド・Phase 3 `link-probe` ビルドと非リンク監査・テストスイート全件実行を行います。

## 起動オプション

```sh
dotrs-audio-cli                          # 対話シェル起動 (audio> )
dotrs-audio-cli --headless               # 仮想メモリ出力によるヘッドレス起動
dotrs-audio-cli -c "<cmd1; cmd2; ...>"   # ワンライナー実行
dotrs-audio-cli --script <path>          # スクリプトファイル順次実行
dotrs-audio-cli --version                # バージョン表示
dotrs-audio-cli --help                   # 起動ヘルプ表示
```

## 全 27 コマンド一覧

| コマンド | 説明 |
| :--- | :--- |
| `help [cmd]` | ヘルプ一覧または個別コマンド説明を表示 |
| `devices` | 再生／録音デバイス一覧を表示 |
| `in <none\|mic [idx]\|loopback [idx]\|memory [Hz]>` | 入力ルートを設定 |
| `out <speaker [idx]\|file <p> [opts]\|both <p> [opts]\|memory\|null>` | 出力ルートを設定 |
| `backend <drive\|winshare\|linux\|frames\|fallback> <val>` | 2 層 OS バックエンド詳細設定を変更 |
| `format <8000..=192000> <1..=8>` | マスターサンプルレート・チャンネル数を設定（停止中） |
| `bgm <load <path> [--loop] [--midi gm\|nes]\|clear>` | BGM ファイル読込または消去（稼働中切替可） |
| `synth [load <path>]` | ニーモニック波形エディタ対話モード起動または読込 |
| `start` | 3 バスリアルタイムミキシングエンジンを起動 |
| `stop` | 録音中ファイルがあれば安全に `finalize` して停止 |
| `pause` | 出力を一時停止 |
| `resume` | 一時停止中の出力を再開 |
| `rec <start <path> [opts]\|stop>` | 再生継続中のまま途中録音を開始／確定 |
| `mic <on\|off>` | マイク入力のライブ ON/OFF 切替（64f 脱クリック） |
| `vol <master\|bgm\|mic\|synth> <0.0..=2.0>` | マスターまたは各バス音量を調整 |
| `pan <bgm\|mic\|synth> <-1.0..=1.0>` | 各バスのステレオ定位を調整 |
| `seek <seconds\|frame:N>` | 再生中 BGM のシーク |
| `tempo <0.25..=4.0>` | 再生テンポ倍率を変更 |
| `fire <1..=8\|preset> [--vol V] [--pan P] [--pitch S]` | スロット波形または内蔵 SE を重ね撃ち発音（最大 16 音） |
| `wait <ms\|bgm-end>` | 指定ミリ秒または BGM 終端／1 周ループ完了待機 |
| `status` | 設定・エンジン状態・録音状態のサマリーを表示 |
| `meter [1..=100]` | 4 バス Peak/RMS dBFS ASCII バー・リミッタ・クリップ統計を表示 |
| `info <path>` | 全 11 系統コンテナの詳細メタデータ解析 |
| `convert <in> <out> [--rate N] [--channels N] [opts]` | 全 11 系統相互変換（リサンプル/ch/`.wvc`/SMF 対応） |
| `bench [path]` | 全 15 ターゲット一斉ベンチマーク比較 |
| `doctor` | 実機非依存ヘッドレス自己診断（全 5 カテゴリ） |
| `quit` / `exit` | エンジン停止・録音確定後に CLI を終了 |

共通コーデックオプション `[opts]`：`--enc <fmt>`, `--bitrate <kbps>`, `--wvc`, `--midi <gm|nes>`, `--quality <q>`。

## ニーモニック波形エディタ文法

`synth` でエディタモード（`synth> `）に入ります。引数必須命令は**コロン直後に空白必須**です。

| 命令 | 書式例 |
| :--- | :--- |
| `CFG:` | `CFG:  rate=48000 ch=2 master=0.85 dac=nonlinear` |
| `OSC:` | `OSC:  sine A4 0.2s amp=0.6` / `pulse` / `saw` / `tri` / `white` / `pink` |
| `NES:` | `NES:  pulse C5 0.15s duty=25` / `tri` / `noise` / `dpcm` |
| `SFX:` | `SFX:  laser seed=42 dur=0.1s`（`blip`, `chime`, `sweep_up`, `sweep_down`, `impact`, `noise_burst`, `alert`） |
| `MML:` | `MML:  p1 t140 o4 l8 cdefg`（`p1`, `p2`, `tri`, `noise`, `dpcm`, `s1..s8`） |
| `ENV:` | `ENV:  attack=0.01s decay=0.05s sustain=0.6 release=0.08s` |
| `FLT:` | `FLT:  lpf 1800 q=0.7`（`lpf`, `hpf`, `bpf`） |
| `LFO:` | `LFO:  vibrato 6.0 0.3`（`vibrato`, `tremolo`, `bend`） |
| `MIX:` | `MIX:  after vol=0.8 pan=-0.2 pitch=0` |
| 制御 | `LIST:`, `UNDO:`, `CLR:`, `HELP:`, `END:`, `QUIT:` |

`END:` で合成完了メニューに入り、`slot <1..8>`, `track [--loop]`, `preview`, `save <path> [opts]`, `split <dir> <ext>`, `script <path>`, `edit`, `done` を実行できます。

## 使用例

### 1. 3 バス同時録音合成（`out both`）

```text
audio> in memory 880
audio> bgm load bgm.ogg --loop
audio> out both record.flac
audio> start
audio> mic on
audio> fire chime
audio> wait 500
audio> meter 2
audio> stop
```

### 2. マルチボイス波形作成とライブ発音

```text
audio> synth
synth> OSC:  sine 440Hz 0.2s amp=0.5
synth> NES:  pulse C5 0.15s duty=25
synth> SFX:  blip seed=7 dur=0.1s
synth> END:
menu> slot 1
menu> done
audio> out memory
audio> start
audio> fire 1 --vol 0.9 --pan 0.2 --pitch 3
audio> wait 300
audio> stop
```

### 3. WavPack ハイブリッド `.wv` + `.wvc` 相互変換

```text
audio> convert input.wav output.wv --enc hybrid --bitrate 192 --wvc
audio> info output.wv
audio> convert output.wv restored.flac
```

### 4. 再生継続中の途中録音（`rec start` / `rec stop`）

```text
audio> out memory
audio> in memory 550
audio> start
audio> mic on
audio> rec start take1.m4a
audio> wait 500
audio> rec stop
audio> wait 200
audio> stop
```

## ライセンス

本ソフトウェアは **`MITNC-1.0 OR Commercial`** のデュアルライセンスで提供されます。

1. **MIT + NO CLAUDE License (Version 1.0 / MITNC-1.0)** — 全文は [LICENSE-MITNC](LICENSE-MITNC) を参照してください。
2. **個別商用ライセンス** — 契約および問い合わせ窓口は [LICENSE-COMMERCIAL](LICENSE-COMMERCIAL) を参照してください。

選択条件の概要は [LICENSE](LICENSE) を参照してください。

> **注意**：本ソフトウェアは標準 MIT ライセンスでは提供されません。MITNC-1.0 の除外対象に該当する組織・用途・システムでの利用、または非 OSI 条項および下流保持義務を回避した商用・プロプライエタリ組み込みには個別商用ライセンスが必要です。

## 外部 Pull Request 非受付について

単独著作権の明確な保持およびライセンス運用の整合性維持のため、**外部からの Pull Request は一切受け付けていません**。

## 商標免責

本プロジェクトは独立したソフトウェアであり、Microsoft Corporation、Google LLC、Anthropic, PBC その他いかなる企業・団体とも提携、推奨、後援関係にありません。記載されている会社名・製品名・サービス名は各社の商標または登録商標です。
