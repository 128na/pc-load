# ビルドして D:\bin に置き、常駐を始める。作り直しのときも同じ（常駐を止めて入れ替える）。
# 自動起動の登録は autostart.ps1 に分けてある。
param([string]$Dest = 'D:\bin')
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$out = Join-Path $root 'target\release'
$names = 'pc-load.exe', 'pc-load-tray.exe'

# ほかの作業を遅くしないよう、優先度を下げてビルドする
(Get-Process -Id $PID).PriorityClass = 'BelowNormal'
Push-Location $root
try {
    cargo build --release --locked
    if ($LASTEXITCODE) { throw 'ビルドに失敗した。設置済みの物はそのまま' }
} finally { Pop-Location }

# 今回ビルドした CLI で止める（設置済みの版が古くても、止め方は同じ）
& (Join-Path $out 'pc-load.exe') stop
if ($LASTEXITCODE) { throw '常駐を止められない。設置済みの物はそのまま' }

try {
    foreach ($n in $names) {
        # ほかのセッションが CLI を呼んでいる間は書き換えられないので、少し待ってやり直す
        for ($i = 1; ; $i++) {
            try { Copy-Item (Join-Path $out $n) (Join-Path $Dest $n) -Force; break }
            catch { if ($i -ge 20) { throw }; Start-Sleep -Milliseconds 500 }
        }
    }
} finally {
    # 入れ替えに失敗しても常駐は戻す。エクスプローラーから起動させるので、
    # このスクリプトを呼んだアプリを閉じても残り、環境も引き継がない
    explorer.exe (Join-Path $Dest 'pc-load-tray.exe')
}
foreach ($i in 1..50) {
    if (Get-Process pc-load-tray -ErrorAction SilentlyContinue) { "設置して常駐を始めた: $Dest"; exit 0 }
    Start-Sleep -Milliseconds 200
}
throw '常駐が始まらない'
