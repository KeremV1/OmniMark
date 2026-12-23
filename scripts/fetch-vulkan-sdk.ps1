# Unpacks a pinned Vulkan SDK into a folder, without touching the registry or PATH. Only needed to
# build the speech engine for graphics cards; users need nothing but their graphics driver.
# Usage: fetch-vulkan-sdk.ps1 <folder>     Then set VULKAN_SDK to that folder.
param([Parameter(Mandatory = $true)][string]$Folder)
$ErrorActionPreference = 'Stop'
# Newer versions refuse a shader of the whisper.cpp in whisper-rs-sys 0.15, and the build says so
# only in the linker step. Try a newer one together with a newer whisper-rs.
$Version = '1.4.341.1'
$Sha256 = 'bcf2d75aa9556889ab974858666e20b3655b6055a0db704ccb47279ff33b5bfe'

if (Test-Path (Join-Path $Folder 'Bin\glslc.exe')) { Write-Host "Vulkan SDK already in $Folder"; exit 0 }
$Name = "vulkansdk-windows-X64-$Version.exe"
$Setup = Join-Path ([IO.Path]::GetTempPath()) $Name
$ProgressPreference = 'SilentlyContinue'
Invoke-WebRequest -UseBasicParsing "https://sdk.lunarg.com/sdk/download/$Version/windows/$Name" -OutFile $Setup
try {
    if ((Get-FileHash $Setup -Algorithm SHA256).Hash -ne $Sha256) { throw "$Name has an unexpected SHA-256" }
    $Arguments = '--root', "`"$Folder`"", '--accept-licenses', '--default-answer', '--confirm-command', 'install', 'copy_only=1'
    $Process = Start-Process $Setup -ArgumentList $Arguments -PassThru -Wait
    if ($Process.ExitCode -ne 0) { throw "the Vulkan SDK setup failed ($($Process.ExitCode))" }
} finally {
    Remove-Item $Setup -Force -ErrorAction SilentlyContinue
}
if (-not (Test-Path (Join-Path $Folder 'Bin\glslc.exe'))) { throw "no glslc in $Folder" }
Write-Host "Vulkan SDK $Version ready: $Folder"
