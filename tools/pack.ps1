# Builds a Velopack release of irHub into target/releases
#   pwsh tools/pack.ps1                  # asks for version
#   pwsh tools/pack.ps1 -Version 2.0.0   # or 2.0.0-beta.1 for pre-release

param(
    [string]$Version,
    [string]$Channel = "win",
    [switch]$NoDownload
)
$ErrorActionPreference = "Stop"
Set-Location (Split-Path -Parent $PSScriptRoot)

if (-not $Version) { $Version = Read-Host "Version to pack (e.g. 2.0.0 or 2.0.0-beta.1)" }
$Version = $Version.Trim() -replace '^v', ''
if ($Version -notmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?$') {
    throw "'$Version' is not a version like 2.0.0 or 2.0.0-beta.1"
}
$prerelease = $Version.Contains("-")

$env:IRHUB_VERSION = $Version
cargo build -p irhub-app --release --locked
if ($LASTEXITCODE -ne 0) { throw "release build failed" }

$publish = "target/publish"
$releases = "target/releases"
Remove-Item $publish, $releases -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory $publish, $releases | Out-Null
Copy-Item target/release/irHub.exe $publish

if (-not $NoDownload) {
    $download = @("download", "github", "--repoUrl", "https://github.com/Marijn17s/irHub",
        "--channel", $Channel, "--outputDir", $releases)
    if ($prerelease) { $download += "--pre" }
    if ($env:GITHUB_TOKEN) { $download += @("--token", $env:GITHUB_TOKEN) }
    vpk @download
    if ($LASTEXITCODE -ne 0) {
        Write-Warning "Couldn't download the previous release; packing without a delta package."
    }
}

vpk pack `
    --packId irHub `
    --packVersion $Version `
    --packDir $publish `
    --mainExe irHub.exe `
    --packTitle irHub `
    --packAuthors irHub `
    --icon crates/irhub-app/assets/logo.ico `
    --releaseNotes RELEASENOTES.md `
    --shortcuts StartMenuRoot `
    --channel $Channel `
    --outputDir $releases
if ($LASTEXITCODE -ne 0) { throw "vpk pack failed" }
Write-Host "irHub $Version is in $releases" -ForegroundColor Green
