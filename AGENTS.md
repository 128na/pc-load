# pc-load の作業ガイド

CPU・GPU・メモリ・ディスクの負荷を、通知領域のアイコンと CLI で返す Windows 11 用の小さなアプリ。使い方・出力の意味・設置は `README.md`。

## 決まり

- 文書・コミットメッセージ・コードのコメントは日本語。
- 入れない物: 「ローカルかクラウドか」の判定、特定のプロジェクト向けの項目（描画の枠の数など）。アプリは負荷を返すだけにする。
- 管理者権限を要る方法を足さない。常駐は軽く保つ（変えたら README の「常駐の負荷」を測り直す）。
- CLI の JSON は Claude などが読む。キーを消す・意味を変えるときは `schema` を上げ、README の表も直す。足すだけなら上げない。
- 記録の欠け・測れない項目を 0 として扱わない。
- 設定と記録は `~\.pc-load\` に置く。AppData は、Claude のデスクトップ アプリの中から書くと別の写しになるので使わない。

## 作り

| ファイル | 役割 |
| --- | --- |
| `src/stats.rs` | 段階の判定と期間の集計（OS に触れない） |
| `src/report.rs` | CLI の JSON と表の組み立て（OS に触れない） |
| `src/icon.rs`・`src/tip.rs` | アイコンの絵と、触れたときの文（OS に触れない） |
| `src/startup.rs` | スタートアップの登録と解除（`HKCU`） |
| `src/agent.rs` | AI の分のプロセスの見分けと、CPU・メモリの内訳（OS に触れない） |
| `src/store.rs` | 記録の追記・読み出し・古い分の削除 |
| `src/config.rs`・`config.default.toml` | 設定。初めの値は両方にあり、一致をテストで確かめる |
| `src/sampler.rs`・`sys.rs`・`nvml.rs`・`procs.rs`・`gpu_procs.rs` | 計測（Win32・NVML・パフォーマンス カウンター） |
| `src/bin/` | `pc-load`（CLI）と `pc-load-tray`（常駐） |

## 確かめ方

```powershell
cargo test
cargo clippy
cargo run --release --example icon_preview -- 出力先.bmp   # アイコンの見本
.\scripts\install.ps1                                      # ビルドして D:\bin と入れ替える
.\scripts\package.ps1                                      # 配布用の zip を target\dist に作る
```

- ビルドは 4 並列に抑えてある（`.cargo/config.toml`）。この PC では描画などが同時に動くので、全コアを使う試験をしない。
- 計測を変えたら、`Get-Counter '\PhysicalDisk(*)\% Idle Time','\Processor Information(_Total)\% Processor Time'` と `nvidia-smi` に突き合わせる。
