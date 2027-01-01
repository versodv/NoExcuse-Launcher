param(
    [string]$MingwBin = (Join-Path $env:USERPROFILE ".gemini\antigravity\scratch\toolchain\w64devkit\bin"),
    [string]$WixBin = "",
    [switch]$LegacyCpp
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $root

if ($MingwBin -ne "" -and (Test-Path $MingwBin)) {
    $env:PATH = "$MingwBin;$env:PATH"
}

New-Item -ItemType Directory -Force -Path "$root\build", "$root\dist" | Out-Null

$verHeader = Get-Content "$root\src\version.h" -Raw
if ($verHeader -notmatch '#define\s+NE_LAUNCHER_VER_STR\s+"([^"]+)"') {
    throw "Could not parse NE_LAUNCHER_VER_STR from src/version.h"
}
$launcherVer = $Matches[1]
$msiVer = if ($launcherVer -match '^(\d+\.\d+\.\d+)') { $Matches[1] } else { "2.2.0" }
$setupMsiName = "NoExcuseLauncher-Setup-v$launcherVer.msi"

if ($LegacyCpp) {
    Write-Host "=== [1/4] Compiling legacy C++ resources (icon + embedded UI + version info v$launcherVer) ==="
    Push-Location "$root\src"
    windres launcher.rc -O coff -o "$root\build\launcher_res.o"
    if ($LASTEXITCODE -ne 0) { Pop-Location; throw "windres failed ($LASTEXITCODE)" }
    Pop-Location

    Write-Host "=== [2/4] Compiling legacy C++ NoExcuseLauncher.exe ==="
    g++ -std=c++17 -O2 -s -mwindows -municode -static -static-libgcc -static-libstdc++ `
        -Isrc src\launcher_main.cpp build\launcher_res.o `
        -lws2_32 -lwinhttp -lbcrypt -ldxgi -lversion -lole32 -lshell32 -lcomdlg32 -luuid -ldwmapi -lgdi32 -luser32 `
        -o dist\NoExcuseLauncher.exe
    if ($LASTEXITCODE -ne 0) { throw "g++ failed ($LASTEXITCODE)" }
} else {
    $cargoToml = Get-Content "$root\launcher-rs\Cargo.toml" -Raw
    if ($cargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
        $rustVer = $Matches[1]
        if ($rustVer -ne $launcherVer) {
            throw "Version mismatch: launcher-rs/Cargo.toml ($rustVer) vs src/version.h ($launcherVer)"
        }
    }

    Write-Host "=== [1/4] Building native Rust NoExcuseLauncher.exe (v$launcherVer, release) ==="
    Push-Location "$root\launcher-rs"
    cargo build --release
    if ($LASTEXITCODE -ne 0) { Pop-Location; throw "cargo build --release failed ($LASTEXITCODE)" }
    Pop-Location

    $rustExe = "$root\launcher-rs\target\release\NoExcuseLauncher.exe"
    if (-not (Test-Path $rustExe)) {
        throw "Expected Rust binary not found: $rustExe"
    }
    Write-Host "=== [2/4] Staging native Rust NoExcuseLauncher.exe into dist\ ==="
    Copy-Item $rustExe "$root\dist\NoExcuseLauncher.exe" -Force
}

Copy-Item "$root\assets\noexcuse.ico" "$root\dist\noexcuse.ico" -Force
Copy-Item "$root\scripts\install_launcher.ps1", "$root\scripts\Install_NoExcuse_Launcher.bat" "$root\dist\" -Force

# Locate WiX Toolset v3.14 (candle.exe + light.exe)
$wixCandidates = @(
    $WixBin,
    (Join-Path $env:LOCALAPPDATA "NoExcuse-Tools\wix314"),
    "C:\Program Files (x86)\WiX Toolset v3.14\bin",
    "C:\Program Files (x86)\WiX Toolset v3.11\bin"
)
$resolvedWix = ""
foreach ($c in $wixCandidates) {
    if ($c -and (Test-Path (Join-Path $c "candle.exe")) -and (Test-Path (Join-Path $c "light.exe"))) {
        $resolvedWix = $c
        break
    }
}
if (!$resolvedWix) {
    $cmd = Get-Command candle.exe -ErrorAction SilentlyContinue
    if ($cmd) { $resolvedWix = Split-Path $cmd.Source -Parent }
}
if (!$resolvedWix) {
    throw "WiX Toolset v3 (candle.exe/light.exe) not found. Install WiX 3.14 or pass -WixBin."
}

$candle = Join-Path $resolvedWix "candle.exe"
$light  = Join-Path $resolvedWix "light.exe"

Write-Host "`n=== [3/4] Compiling WiX MSI object (v$msiVer) ==="
& $candle -nologo -arch x64 -ext WixUtilExtension `
    "-dProductVersion=$msiVer" `
    "-dExePath=$root\dist\NoExcuseLauncher.exe" `
    "-dIconPath=$root\dist\noexcuse.ico" `
    -out "$root\build\NoExcuseLauncher.wixobj" `
    "$root\installer\NoExcuseLauncher.wxs"
if ($LASTEXITCODE -ne 0) { throw "WiX candle.exe failed ($LASTEXITCODE)" }

Write-Host "=== [4/4] Linking Windows Installer package $setupMsiName ==="
# Suppress ICE91 (per-user files in LocalAppDataFolder are intentional for non-admin installs)
& $light -nologo -ext WixUtilExtension -sice:ICE91 `
    -out "$root\dist\$setupMsiName" `
    "$root\build\NoExcuseLauncher.wixobj"
if ($LASTEXITCODE -ne 0) { throw "WiX light.exe failed ($LASTEXITCODE)" }

$objdump = Get-Command objdump.exe -ErrorAction SilentlyContinue
if ($objdump) {
    Write-Host "`n=== Auditing binary DLL imports ==="
    $binPath = "$root\dist\NoExcuseLauncher.exe"
    $deps = (& $objdump.Source -p $binPath | Select-String "DLL Name:") -replace '^\s*DLL Name:\s*', '' | ForEach-Object { $_.Trim() }
    Write-Host ("  {0} -> {1}" -f "NoExcuseLauncher.exe", ($deps -join ", "))
    foreach ($d in $deps) {
        if ($d -match "(?i)winpthread|libstdc|libgcc|msys-|cygwin|webview2") {
            throw "Forbidden runtime dependency in NoExcuseLauncher.exe: $d"
        }
    }
    Write-Host "[AUDIT PASS] Zero MinGW/pthread/WebView2 runtime dependencies." -ForegroundColor Green
}

foreach ($binName in @("NoExcuseLauncher.exe", $setupMsiName)) {
    $f = Get-Item "$root\dist\$binName"
    $hash = (Get-FileHash $f.FullName -Algorithm SHA256).Hash.ToLower()
    Write-Host ("`nBUILD OK: {0} ({1} B, SHA-256: {2})" -f $f.FullName, $f.Length, $hash) -ForegroundColor Cyan
}
