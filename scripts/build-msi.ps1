<#
.SYNOPSIS
    Build Termc Windows MSI installer (per-user / per-machine).

.DESCRIPTION
    Builds target/release/termc.exe (unless -SkipCargoBuild is set), then
    compiles wix/Termc.wxs into dist/termc-<tag>-x86_64-pc-windows-msvc.msi.

.PARAMETER Tag
    Release tag, e.g. v0.1.0. Defaults to "v" + version from Cargo.toml.

.PARAMETER OutputDir
    Output directory. Defaults to "dist" under the repo root.

.PARAMETER SkipCargoBuild
    Reuse an existing target/release/termc.exe instead of running cargo build.
#>
[CmdletBinding()]
param(
    [string]$Tag = "",
    [string]$OutputDir = "dist",
    [switch]$SkipCargoBuild
)

$ErrorActionPreference = "Stop"

# Keep the WiX version pinned so CI (release.yml) and local builds stay identical.
$WixVersion = "5.0.2"

function Get-RepoRoot {
    $root = Split-Path -Parent $PSScriptRoot
    if (-not (Test-Path (Join-Path $root "Cargo.toml"))) {
        throw "Cannot locate repository root (Cargo.toml not found) from $PSScriptRoot"
    }
    return $root
}

function Resolve-Wix {
    $candidates = @()
    $cmd = Get-Command wix -ErrorAction SilentlyContinue
    if ($cmd) { $candidates += $cmd.Source }
    $candidates += (Join-Path $env:USERPROFILE ".dotnet\tools\wix.exe")

    foreach ($candidate in $candidates) {
        if ($candidate -and (Test-Path $candidate)) { return $candidate }
    }

    Write-Host "error: WiX CLI (wix) was not found." -ForegroundColor Red
    Write-Host "Install the pinned toolchain, then re-run this script:" -ForegroundColor Yellow
    Write-Host "  dotnet tool install --global wix --version $WixVersion"
    Write-Host "  wix extension add -g WixToolset.UI.wixext/$WixVersion"
    exit 1
}

function Get-CargoVersion {
    $cargoToml = Join-Path $RepoRoot "Cargo.toml"
    $inPackage = $false
    foreach ($line in Get-Content -LiteralPath $cargoToml) {
        $trimmed = $line.Trim()
        if ($trimmed -eq "[package]") { $inPackage = $true; continue }
        if ($inPackage -and $trimmed.StartsWith("[") -and $trimmed -ne "[package]") { $inPackage = $false }
        if ($inPackage -and $trimmed -match '^version\s*=\s*"([^"]+)"') {
            return $Matches[1]
        }
    }
    throw "Could not read [package] version from $cargoToml"
}

function Get-NormalizedVersion([string]$tag) {
    if ($tag -notmatch '^v?(\d+\.\d+\.\d+)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$') {
        throw "Illegal tag '$tag': expected SemVer-like tag starting with Major.Minor.Build (e.g. v0.1.0 or v0.2.0-rc.1)."
    }
    return $Matches[1]
}

$RepoRoot = Get-RepoRoot
Push-Location -LiteralPath $RepoRoot
try {

if ([string]::IsNullOrWhiteSpace($Tag)) {
    $Tag = "v$(Get-CargoVersion)"
}
$ProductVersion = Get-NormalizedVersion $Tag

$Wix = Resolve-Wix

# Refresh PATH for child processes (cargo / dotnet tools).
$env:PATH = "$env:PATH;$env:USERPROFILE\.dotnet\tools;C:\Program Files\dotnet"

Write-Host "Using wix: $Wix"
& $Wix --version
if ($LASTEXITCODE -ne 0) { throw "wix --version failed with exit code $LASTEXITCODE" }

# Ensure the UI extension is registered.
$extList = & $Wix extension list -g 2>&1 | Out-String
if ($extList -notmatch 'WixToolset\.UI\.wixext\s+5\.') {
    Write-Host "WixToolset.UI.wixext is not installed. Run:" -ForegroundColor Yellow
    Write-Host "  wix extension add -g WixToolset.UI.wixext/$WixVersion"
    exit 1
}

$ExePath = Join-Path $RepoRoot "target\release\termc.exe"

if (-not $SkipCargoBuild) {
    Write-Host "==> cargo build --release --locked"
    cargo build --release --locked
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
}

if (-not (Test-Path -LiteralPath $ExePath)) {
    throw "Required binary not found: $ExePath (run without -SkipCargoBuild first)"
}

$OutDir = if ([System.IO.Path]::IsPathRooted($OutputDir)) { $OutputDir } else { Join-Path $RepoRoot $OutputDir }
if (-not (Test-Path -LiteralPath $OutDir)) {
    New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
}

$MsiName = "termc-$Tag-x86_64-pc-windows-msvc.msi"
$MsiPath = Join-Path $OutDir $MsiName

$wxs = Join-Path $RepoRoot "wix\Termc.wxs"
$licenseRtf = Join-Path $RepoRoot "wix\License.rtf"
$iconPath = Join-Path $RepoRoot "assets\icon.ico"
$licensePath = Join-Path $RepoRoot "LICENSE"
$readmePath = Join-Path $RepoRoot "README.md"

$buildArgs = @(
    "build",
    "-arch", "x64",
    "-ext", "WixToolset.UI.wixext",
    "-pdbtype", "none",
    "-d", "ProductVersion=$ProductVersion",
    "-d", "ExePath=$ExePath",
    "-d", "LicensePath=$licensePath",
    "-d", "ReadmePath=$readmePath",
    "-d", "IconPath=$iconPath",
    "-d", "LicenseRtfPath=$licenseRtf",
    "-out", $MsiPath,
    $wxs
)

Write-Host "==> wix build (ProductVersion=$ProductVersion) -> $MsiPath"
& $Wix @buildArgs
if ($LASTEXITCODE -ne 0) { throw "wix build failed with exit code $LASTEXITCODE" }

Write-Host "==> Built: $MsiPath ($((Get-Item -LiteralPath $MsiPath).Length) bytes)"
} finally {
    Pop-Location
}
