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
    if (-not (Test-Path -LiteralPath (Join-Path $root "Cargo.toml"))) {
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
        if ($candidate -and (Test-Path -LiteralPath $candidate)) { return $candidate }
    }

    Write-Host "error: WiX CLI (wix) was not found." -ForegroundColor Red
    Write-Host "Install the pinned toolchain, then re-run this script:" -ForegroundColor Yellow
    Write-Host "  dotnet tool update --global wix --version $WixVersion"
    Write-Host "  wix extension add -g WixToolset.UI.wixext/$WixVersion"
    exit 1
}

function Get-CargoVersion {
    $cargoToml = Join-Path $RepoRoot "Cargo.toml"
    $inPackage = $false
    foreach ($line in Get-Content -LiteralPath $cargoToml) {
        $trimmed = $line.Trim()
        if ($trimmed -match '^\[package\]\s*(#.*)?$') { $inPackage = $true; continue }
        if ($inPackage -and $trimmed.StartsWith("[")) { $inPackage = $false }
        if ($inPackage -and $trimmed -match '^version\s*=\s*"([^"]+)"') {
            return $Matches[1]
        }
    }
    throw "Could not read [package] version from $cargoToml"
}

function Get-NormalizedVersion([string]$tag) {
    if ($tag -notmatch '^v?(\d+)\.(\d+)\.(\d+)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$') {
        throw "Illegal tag '$tag': expected SemVer-like tag starting with Major.Minor.Build (e.g. v0.1.0 or v0.2.0-rc.1)."
    }
    $major = [int]$Matches[1]
    $minor = [int]$Matches[2]
    $build = [int]$Matches[3]
    if ($major -gt 255 -or $minor -gt 255 -or $build -gt 65535) {
        throw "Illegal tag '$tag': MSI Package Version requires Major<=255, Minor<=255, Build<=65535 (got $major.$minor.$build)."
    }
    return "$major.$minor.$build"
}

function Add-PathEntry([string]$entry) {
    if ([string]::IsNullOrWhiteSpace($entry)) { return }
    $parts = @($env:PATH -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    $normalized = $entry.TrimEnd('\')
    $exists = $parts | Where-Object { $_.TrimEnd('\') -ieq $normalized }
    if (-not $exists) {
        $env:PATH = (@($parts) + $entry) -join ';'
    }
}

$RepoRoot = Get-RepoRoot
$OriginalPath = $env:PATH
Push-Location -LiteralPath $RepoRoot
try {
    if ([string]::IsNullOrWhiteSpace($Tag)) {
        $Tag = "v$(Get-CargoVersion)"
    }
    $ProductVersion = Get-NormalizedVersion $Tag

    $Wix = Resolve-Wix

    # Ensure dotnet tools and dotnet SDK are visible to child processes without duplicating entries.
    Add-PathEntry (Join-Path $env:USERPROFILE ".dotnet\tools")
    Add-PathEntry "C:\Program Files\dotnet"

    Write-Host "Using wix: $Wix"
    & $Wix --version
    if ($LASTEXITCODE -ne 0) { throw "wix --version failed with exit code $LASTEXITCODE" }

    # Ensure the exact pinned UI extension version is registered (avoid 2>&1 for PS 5.1 safety).
    $extLines = @(& $Wix extension list -g)
    if ($LASTEXITCODE -ne 0) { throw "wix extension list -g failed with exit code $LASTEXITCODE" }
    $extList = $extLines -join "`n"
    $extPattern = "(?m)WixToolset\.UI\.wixext\s+$([regex]::Escape($WixVersion))(?:\s|$)"
    if ($extList -notmatch $extPattern) {
        Write-Host "error: WixToolset.UI.wixext $WixVersion is not installed (found: $($extList.Trim()))." -ForegroundColor Red
        Write-Host "Install the pinned extension, then re-run this script:" -ForegroundColor Yellow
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
        "-ext", "WixToolset.UI.wixext/$WixVersion",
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
    $env:PATH = $OriginalPath
    Pop-Location
}
