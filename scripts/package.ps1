# 配布用の zip を target\dist に作る。Releases に添付する物はこれで作る。
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$dist = Join-Path $root 'target\dist'
$names = 'pc-load.exe', 'pc-load-tray.exe'
(Get-Process -Id $PID).PriorityClass = 'BelowNormal'

Push-Location $root
try {
    $meta = cargo metadata --format-version 1 --locked --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json
    if ($LASTEXITCODE) { throw '依存の一覧を取れない' }
    $version = ($meta.packages | Where-Object name -EQ 'pc-load').version

    # そのままビルドすると、利用者名の入ったパスが exe に残るので置き換える。
    # この環境変数は .cargo\config.toml の rustflags を上書きするので、crt-static もここで付ける
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
    $before = $env:CARGO_ENCODED_RUSTFLAGS
    $env:CARGO_ENCODED_RUSTFLAGS = @(
        '-Ctarget-feature=+crt-static', "--remap-path-prefix=$cargoHome=cargo", "--remap-path-prefix=$root=pc-load"
    ) -join [char]0x1f
    try { cargo build --release --locked --bins --target-dir (Join-Path $dist 'build') }
    finally { $env:CARGO_ENCODED_RUSTFLAGS = $before }
    if ($LASTEXITCODE) { throw 'ビルドに失敗した' }

    $stage = Join-Path $dist "pc-load-v$version"
    if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
    New-Item -ItemType Directory $stage | Out-Null
    foreach ($n in $names) {
        $exe = Join-Path $dist "build\release\$n"
        $bytes = [IO.File]::ReadAllBytes($exe)
        foreach ($e in [Text.Encoding]::UTF8, [Text.Encoding]::Unicode) {
            if ($e.GetString($bytes).IndexOf($env:USERNAME, [StringComparison]::OrdinalIgnoreCase) -ge 0) {
                throw "$n に利用者名が残っている"
            }
        }
        Copy-Item $exe $stage
    }

    # exe に入る依存のライセンスをまとめる。無い物があれば止める
    $used = cargo tree --locked --prefix none --edges normal,no-proc-macro --target x86_64-pc-windows-msvc --format '{p}' |
        ForEach-Object { ($_ -split ' ')[0..1] -join ' ' } | Sort-Object -Unique
    $text = @('pc-load の exe に含まれるソフトウェアのライセンス', '')
    foreach ($p in $meta.packages | Where-Object { $_.name -ne 'pc-load' -and $used -contains "$($_.name) v$($_.version)" }) {
        $files = Get-ChildItem (Split-Path $p.manifest_path) -File | Where-Object Name -Match '^(LICEN[SC]E|COPYING|NOTICE)'
        $mit = $files | Where-Object Name -Match 'MIT'
        if ($mit) { $files = @($mit) + @($files | Where-Object Name -Match '^NOTICE') }
        if (-not $files) { throw "ライセンスの文が無い: $($p.name)" }
        $text += ('=' * 70), "$($p.name) $($p.version) ($($p.license))", $p.repository, ''
        $text += $files | ForEach-Object { [IO.File]::ReadAllText($_.FullName).Trim(), '' }
    }
    $rust = Join-Path (rustc --print sysroot) 'share\doc\rust\licenses\MIT.txt'
    $text += ('=' * 70), 'Rust standard library (MIT OR Apache-2.0)', 'https://github.com/rust-lang/rust', ''
    $text += [IO.File]::ReadAllText($rust).Trim() -replace 'Copyright \(c\) <year> <copyright holders>', 'Copyright (c) The Rust Project Contributors'
    [IO.File]::WriteAllText((Join-Path $stage 'THIRD-PARTY-LICENSES.txt'), ($text -join "`r`n") + "`r`n")
    Copy-Item LICENSE (Join-Path $stage 'LICENSE.txt')
    Copy-Item README.md $stage

    $zip = "$stage-windows-x64.zip"
    if (Test-Path $zip) { Remove-Item $zip }
    Compress-Archive $stage $zip
    $zip
    "SHA-256: $((Get-FileHash $zip).Hash.ToLower())"
} finally { Pop-Location }
