# SPDX-License-Identifier: GPL-3.0-or-later
# ELab release build & SHA256SUMS generator (developer PC: build + test only).
param(
    [switch]$SkipTests
)
$ErrorActionPreference = 'Stop'

# cargo PATH'te yoksa rustup'ın varsayılan konumunu ekle (bazı PC'lerde kabuk PATH'i boş geliyor).
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    $cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
    if (Test-Path (Join-Path $cargoBin 'cargo.exe')) {
        $env:Path = "$cargoBin;$env:Path"
        Write-Output "cargo PATH'te yoktu; eklendi: $cargoBin"
    } else {
        throw "cargo bulunamadı. Rust toolchain kurulu mu? ($cargoBin)"
    }
}

# Native komutlar PowerShell'de hata fırlatmaz; çıkış kodunu elle denetlemezsek
# başarısız derleme "başarılı" görünüp eski exe'ler dist/'e kopyalanır (sahte başarı).
function Invoke-Cargo {
    param([string[]]$CargoArgs)
    & cargo @CargoArgs
    if ($LASTEXITCODE -ne 0) {
        throw "cargo $($CargoArgs -join ' ') başarısız (çıkış kodu $LASTEXITCODE)."
    }
}

if ([string]::IsNullOrWhiteSpace($env:ELAB_UPDATE_PUBKEY_HEX) -or $env:ELAB_UPDATE_PUBKEY_HEX.Trim() -notmatch '^[0-9a-fA-F]{64}$') {
    Write-Warning 'ELAB_UPDATE_PUBKEY_HEX tanımlı değil (veya 64 hex değil). Derlenen ikililer otomatik güncellemeyi reddeder (fail-closed).'
}

if (-not $SkipTests) {
    Invoke-Cargo @('test', '--workspace', '--locked')
}

Invoke-Cargo @('build', '--workspace', '--release', '--locked')

$outDir = Join-Path $PSScriptRoot 'dist'
New-Item -ItemType Directory -Force -Path $outDir | Out-Null

# epkg.exe de yayınlanır: okulda/çevrimdışı bir PC'de .epkg imzası bununla doğrulanır.
$bins = @('ELab.exe', 'elabctl.exe', 'elab-client.exe', 'elab-updater.exe', 'netcheck.exe', 'epkg.exe')
$targetDir = if (-not [string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) { $env:CARGO_TARGET_DIR } else { Join-Path $PSScriptRoot 'target' }
$hashes = @()
foreach ($b in $bins) {
    $src = Join-Path $targetDir "release\$b"
    if (-not (Test-Path $src)) {
        throw "Derleme çıktısı yok: $src"
    }
    $dst = Join-Path $outDir $b
    Copy-Item $src $dst -Force
    $h = (Get-FileHash $dst -Algorithm SHA256).Hash.ToLowerInvariant()
    $hashes += "$h  $b"
}
[System.IO.File]::WriteAllLines(
    (Join-Path $outDir 'SHA256SUMS'),
    [string[]]$hashes,
    [System.Text.UTF8Encoding]::new($false)
)
Write-Output "Build tamamlandı: $outDir"
