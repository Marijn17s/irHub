# Quality gate
#   pwsh tools/gate.ps1
# Ends with "PASS" or "FAIL: <step>"

$ErrorActionPreference = "Stop"
Set-Location (Split-Path -Parent $PSScriptRoot)

function Step([string]$Name, [scriptblock]$Command) {
    Write-Host "==> $Name" -ForegroundColor Cyan
    & $Command
    if ($LASTEXITCODE -ne 0) {
        Write-Host "FAIL: $Name" -ForegroundColor Red
        exit 1
    }
}

Step "format" { cargo fmt --all -- --check }
Step "clippy" { cargo clippy --workspace --all-targets --locked -- -D warnings }
# The platform's integration tests launch this disposable process
Step "build test dummy" { cargo build -p test-dummy --locked }
Step "tests" { cargo test --workspace --locked }

# UI convention: pages and dialogs use Theme tokens
Write-Host "==> ui tokens" -ForegroundColor Cyan
$literal = Get-ChildItem crates/irhub-app/ui/pages, crates/irhub-app/ui/dialogs -Filter *.slint -Recurse |
    Select-String -Pattern '#[0-9a-fA-F]{3,8}\b'
if ($literal) {
    $literal | ForEach-Object { Write-Host "  $($_.Path):$($_.LineNumber): $($_.Line.Trim())" }
    Write-Host "FAIL: ui tokens (use Theme colors instead of literals)" -ForegroundColor Red
    exit 1
}
# Menus use components/menu.slint. Only the tray menu in app.slint is native
$native = Get-ChildItem crates/irhub-app/ui -Filter *.slint -Recurse |
    Where-Object Name -ne 'app.slint' |
    Select-String -Pattern 'ContextMenuArea|MenuItem\s*\{'
if ($native) {
    $native | ForEach-Object { Write-Host "  $($_.Path):$($_.LineNumber): $($_.Line.Trim())" }
    Write-Host "FAIL: ui tokens (use MenuPanel/MenuRow in a PopupWindow instead of native menus)" -ForegroundColor Red
    exit 1
}

Write-Host "PASS" -ForegroundColor Green
