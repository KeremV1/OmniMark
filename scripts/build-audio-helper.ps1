# Builds the speech engine (crates/omnimark-audio) and puts it where Tauri picks up bundled
# programs: src-tauri/binaries/omnimark-transcriber-<target>.exe.
# Needs CMake and libclang (LLVM): see CONTRIBUTING.md.
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot

if (-not (Get-Command cmake -ErrorAction SilentlyContinue) -and -not $env:CMAKE) {
    # Visual Studio Build Tools ship a CMake that is not on PATH.
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    if (Test-Path $vswhere) {
        $env:CMAKE = & $vswhere -latest -products * -find 'Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe' | Select-Object -First 1
    }
    if (-not $env:CMAKE) { throw 'CMake was not found' }
}

# The static C runtime spares users a separate Visual C++ installation. The flag forces a rebuild
# of every crate, so this build has its own target folder.
$OldRustFlags = $env:RUSTFLAGS
Push-Location $Root
try {
    $env:RUSTFLAGS = '-C target-feature=+crt-static'
    cargo build --release -p omnimark-audio --target-dir target/helper
    if ($LASTEXITCODE -ne 0) { throw 'building the speech engine failed' }

    $Out = Join-Path $Root 'src-tauri\binaries'
    New-Item -ItemType Directory -Force $Out | Out-Null
    $Target = (rustc --print host-tuple).Trim()
    $Dest = Join-Path $Out "omnimark-transcriber-$Target.exe"
    Copy-Item 'target\helper\release\omnimark-audio.exe' $Dest -Force
    & $Dest --version
    if ($LASTEXITCODE -ne 0) { throw 'the speech engine does not start' }
    Write-Host "speech engine ready: $Dest"
} finally {
    # For anyone who runs this from an open PowerShell window.
    $env:RUSTFLAGS = $OldRustFlags
    Pop-Location
}
