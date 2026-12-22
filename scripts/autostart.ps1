# ログイン時の自動起動（ユーザー単位の HKCU の Run）。
# パッケージ版のアプリ（Claude のデスクトップ版など）の中から書くと、そのアプリだけの写しに
# なることがある。普通のターミナルで実行する。
param([ValidateSet('status', 'on', 'off')][string]$Action = 'status', [string]$Exe = 'D:\bin\pc-load-tray.exe')
$ErrorActionPreference = 'Stop'
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$name = 'pc-load-tray'
switch ($Action) {
    'on' {
        if (-not (Test-Path $Exe)) { throw "見つからない: $Exe" }
        Set-ItemProperty $key $name "`"$Exe`""
    }
    'off' { Remove-ItemProperty $key $name -ErrorAction SilentlyContinue }
}
$v = (Get-ItemProperty $key).$name
if ($v) { "自動起動: あり  $v" } else { '自動起動: なし' }
