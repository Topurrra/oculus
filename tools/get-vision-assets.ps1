# Owner-run Windows x64 asset setup. No pip, PATH changes, camera, or executable library loading.
[CmdletBinding()]
param()
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT -or
    [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString() -ne 'X64') {
    throw 'This helper is for Windows x64. See docs/vision.md for Apple Silicon.'
}
$base = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\assets\local'))
$dest = Join-Path $base 'vision-win-x64'
if ([IO.Directory]::Exists($dest) -or [IO.File]::Exists($dest)) {
    throw "Assets already exist at $dest. Nothing was replaced."
}
[void][IO.Directory]::CreateDirectory($base)
$stage = Join-Path $base ('.vision-' + [guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($stage)
$wheel = Join-Path $stage 'runtime.whl'
$model = Join-Path $stage 'face_landmarker.task'
$dll = Join-Path $stage 'libmediapipe.dll'
try {
    Invoke-WebRequest -UseBasicParsing -Uri 'https://files.pythonhosted.org/packages/5b/f6/763477e9aeed98accc984ed6ee3f11a21a0c5fd1d1c6586b8d07067748ff/mediapipe-0.10.35-py3-none-win_amd64.whl' -OutFile $wheel
    Invoke-WebRequest -UseBasicParsing -Uri 'https://storage.googleapis.com/mediapipe-models/face_landmarker/face_landmarker/float16/1/face_landmarker.task' -OutFile $model
    if ((Get-FileHash -LiteralPath $wheel -Algorithm SHA256).Hash -ne 'b08f001cf3c3cd0d88d9ed68f3368dc8a4913f568281a93117f083115aa672ba') { throw 'Runtime SHA-256 mismatch.' }
    if ((Get-FileHash -LiteralPath $model -Algorithm SHA256).Hash -ne '64184e229b263107bc2b804c6625db1341ff2bb731874b0bcc2fe6544e0bc9ff') { throw 'Model SHA-256 mismatch.' }
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::OpenRead($wheel)
    try {
        $member = $zip.GetEntry('mediapipe/tasks/c/libmediapipe.dll')
        if ($null -eq $member -or $member.Length -le 0) { throw 'Pinned runtime wheel did not contain expected DLL.' }
        [IO.Compression.ZipFileExtensions]::ExtractToFile($member, $dll, $false)
    } finally { $zip.Dispose() }
    [IO.File]::Delete($wheel)
    [IO.Directory]::Move($stage, $dest)
    Write-Output "Vision assets ready at $dest. See docs/vision.md to set this terminal's two environment variables."
} finally {
    # Only known files created inside this invocation's fresh, private staging folder.
    foreach ($owned in @($wheel, $model, $dll)) {
        if ([IO.File]::Exists($owned)) { [IO.File]::Delete($owned) }
    }
    if ([IO.Directory]::Exists($stage)) { [IO.Directory]::Delete($stage, $false) }
}
