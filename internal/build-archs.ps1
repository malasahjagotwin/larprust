# Build multi-arch worker binaries and name them dlr.<arch> for distribution
# (coordinator /dl/<name> + Colab push). Run from the internal/ directory.
#
# Usage:  pwsh build-archs.ps1
#
# Tier-2 targets use plain zigbuild; MIPS (low-tier) builds std from source
# on nightly. Each successful build is copied to ..\bin\dlr.<arch>.

$ErrorActionPreference = "SilentlyContinue"
# target -> [output name, needs nightly build-std?]
$targets = [ordered]@{
    "x86_64-unknown-linux-musl"      = @("dlr.x86_64", $false)
    "aarch64-unknown-linux-musl"     = @("dlr.aarch64", $false)
    "armv7-unknown-linux-musleabihf" = @("dlr.arm7", $false)
    "mipsel-unknown-linux-musl"      = @("dlr.mpsl", $true)
    "mips-unknown-linux-musl"        = @("dlr.mips", $true)
}
$out = Join-Path $PSScriptRoot "..\bin"
New-Item -ItemType Directory -Force -Path $out | Out-Null

foreach ($t in $targets.Keys) {
    $name = $targets[$t][0]
    $std  = $targets[$t][1]
    Write-Host "building $t -> $name ..."
    if ($std) {
        & cargo +nightly zigbuild --release --target $t -Z build-std=std,panic_abort 2>$null | Out-Null
    } else {
        & cargo zigbuild --release --target $t 2>$null | Out-Null
    }
    $bin = "target\$t\release\internal"
    if (Test-Path $bin) {
        Copy-Item $bin (Join-Path $out $name) -Force
        $sz = [math]::Round((Get-Item (Join-Path $out $name)).Length / 1KB)
        Write-Host "  OK -> $name (${sz}KB)"
    } else {
        Write-Host "  SKIP (no std for $t)"
    }
}
Write-Host "done. binaries in $out"