# Builds the speech engine (crates/omnimark-audio) and puts it where Tauri picks up bundled
# programs: src-tauri/binaries/omnimark-transcriber-<target>.exe.
# With -Gpu it builds the second program instead, for graphics cards (Vulkan):
# omnimark-transcriber-gpu-<target>.exe. That needs VULKAN_SDK (see fetch-vulkan-sdk.ps1) and, if the
# path of this repository is long, a short -TargetDir such as C:\omnimark-gpu.
# Needs CMake and libclang (LLVM): see CONTRIBUTING.md.
param([switch]$Gpu, [string]$TargetDir)
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$VsCMake = 'Common7\IDE\CommonExtensions\Microsoft\CMake'

if (-not (Get-Command cmake -ErrorAction SilentlyContinue) -and -not $env:CMAKE) {
    # Visual Studio Build Tools ship a CMake that is not on PATH.
    if (Test-Path $vswhere) {
        $env:CMAKE = & $vswhere -latest -products * -find "$VsCMake\CMake\bin\cmake.exe" | Select-Object -First 1
    }
    if (-not $env:CMAKE) { throw 'CMake was not found' }
}

$Name = 'omnimark-transcriber'
# The static C runtime spares users a separate Visual C++ installation. The flag forces a rebuild
# of every crate, so this build has its own target folder.
if (-not $TargetDir) { $TargetDir = Join-Path $Root $(if ($Gpu) { 'target\gpu' } else { 'target\helper' }) }
$Features = @()
$Changed = @{ RUSTFLAGS = '-C target-feature=+crt-static' }
if ($Gpu) {
    if (-not $env:VULKAN_SDK -or -not (Test-Path "$env:VULKAN_SDK\Bin\glslc.exe")) {
        throw 'VULKAN_SDK is not set to a Vulkan SDK; see scripts/fetch-vulkan-sdk.ps1'
    }
    $Name = 'omnimark-transcriber-gpu'
    # The build adds up to 215 characters, and Windows allows 260 for the compiler.
    if ($TargetDir.Length -gt 40) { throw "$TargetDir is too long; pass a short folder with -TargetDir" }
    $Features = '--features', 'vulkan'
    # The shader compiler is a project inside the project. MSBuild nests its folders beyond the
    # 260 characters Windows allows; Ninja, also part of Visual Studio, does not. It needs the
    # environment of the compiler.
    $vs = & $vswhere -latest -products * -property installationPath
    cmd /c "`"$vs\VC\Auxiliary\Build\vcvars64.bat`" >nul 2>&1 && set" | ForEach-Object {
        if ($_ -match '^([^=]+)=(.*)$' -and [Environment]::GetEnvironmentVariable($matches[1]) -ne $matches[2]) {
            $Changed[$matches[1]] = $matches[2]
        }
    }
    $Changed['PATH'] = "$vs\$VsCMake\Ninja;$vs\$VsCMake\CMake\bin;$($Changed['PATH'])"
    $Changed['CMAKE_GENERATOR'] = 'Ninja'
    # Without these two, whisper.cpp gets the other C runtime.
    $Changed['CMAKE_POLICY_DEFAULT_CMP0091'] = 'NEW'
    $Changed['CMAKE_MSVC_RUNTIME_LIBRARY'] = 'MultiThreaded'
}

# For anyone who runs this from an open PowerShell window: everything is put back at the end.
$Before = @{}
Push-Location $Root
try {
    foreach ($Key in $Changed.Keys) {
        $Before[$Key] = [Environment]::GetEnvironmentVariable($Key)
        [Environment]::SetEnvironmentVariable($Key, $Changed[$Key])
    }
    cargo build --release -p omnimark-audio @Features --target-dir $TargetDir
    if ($LASTEXITCODE -ne 0) { throw 'building the speech engine failed' }

    $Out = Join-Path $Root 'src-tauri\binaries'
    New-Item -ItemType Directory -Force $Out | Out-Null
    $Target = (rustc --print host-tuple).Trim()
    $Dest = Join-Path $Out "$Name-$Target.exe"
    Copy-Item "$TargetDir\release\omnimark-audio.exe" $Dest -Force
    & $Dest --version
    if ($LASTEXITCODE -ne 0) { throw 'the speech engine does not start' }
    Write-Host "speech engine ready: $Dest"
} finally {
    foreach ($Key in $Before.Keys) { [Environment]::SetEnvironmentVariable($Key, $Before[$Key]) }
    Pop-Location
}
