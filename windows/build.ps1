# Run with 64-bit PowerShell on Windows. Uses the Windows .NET Framework compiler.
[CmdletBinding()]
param([switch]$Test, [switch]$Package, [switch]$SkipBuild)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ([Environment]::OSVersion.Platform -ne 'Win32NT' -or -not [Environment]::Is64BitProcess) {
    throw 'Use 64-bit PowerShell on Windows.'
}

$root = Split-Path -Parent $PSScriptRoot
$work = Join-Path $root 'target\windows'
$dist = Join-Path $root 'target\dist'
$program = Join-Path $work 'Globe.exe'
$compiler = Join-Path ([Environment]::GetFolderPath('Windows')) 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
$manifest = [IO.File]::ReadAllText((Join-Path $root 'Cargo.toml'))
if ($manifest -notmatch '(?m)^version\s*=\s*"((\d+\.\d+\.\d+)(?:[-+][A-Za-z0-9.+-]+)?)"') {
    throw 'Cannot read the Globe workspace version.'
}
$version = $Matches[1]
$fileVersion = $Matches[2] + '.0'
[void][IO.Directory]::CreateDirectory($work)

function Build-Launcher([string]$Output, [string]$Entry, [string]$Kind, [string[]]$Sources) {
    $icon = Join-Path $work 'Globe.ico'
    # A single 256px PNG entry. The zero width and height bytes mean 256.
    $png = [IO.File]::ReadAllBytes((Join-Path $root 'assets\icons\deep-jade.png'))
    $header = [byte[]](0,0,1,0,1,0,0,0,0,0,1,0,32,0)
    [IO.File]::WriteAllBytes($icon, ($header + [BitConverter]::GetBytes([int]$png.Length) +
        [BitConverter]::GetBytes([int]22) + $png))

    $metadata = Join-Path $work 'Version.cs'
    [IO.File]::WriteAllText($metadata, @"
using System.Reflection;
[assembly: AssemblyVersion("$fileVersion")]
[assembly: AssemblyFileVersion("$fileVersion")]
[assembly: AssemblyInformationalVersion("$version")]
"@)
    $flags = @(
        '/nologo', '/optimize+', '/warnaserror+', '/codepage:65001', '/platform:x64',
        "/target:$Kind", "/main:Globe.$Entry", "/out:$Output", "/win32icon:$icon",
        '/resource:wsl.py,Globe.wsl.py',
        '/reference:System.Windows.Forms.dll', '/reference:System.Drawing.dll',
        'Launcher.cs', 'Program.cs', 'Shortcut.cs', $metadata
    )
    & $compiler @flags @Sources
    if ($LASTEXITCODE -ne 0) { throw "Could not compile $Entry." }
}

Push-Location -LiteralPath $PSScriptRoot
try {
    if (-not $SkipBuild) { Build-Launcher $program 'Program' 'winexe' @() }
    if (-not [IO.File]::Exists($program) -or
        [Diagnostics.FileVersionInfo]::GetVersionInfo($program).ProductVersion -ne $version) {
        throw "Build Globe.exe for $version before packaging."
    }
    if ($Test) {
        $tests = Join-Path $work 'LauncherTests.exe'
        Build-Launcher $tests 'LauncherTests' 'exe' @('LauncherTests.cs')
        & $tests
        if ($LASTEXITCODE -ne 0) { throw 'Windows launcher tests failed.' }
    }
    if ($Package) {
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [void][IO.Directory]::CreateDirectory($dist)
        $archive = Join-Path $dist "globe-$version-windows-x86_64.zip"
        $temporary = Join-Path $dist ([IO.Path]::GetRandomFileName())
        $files = [ordered]@{
            'Globe.exe' = $program
            'LICENSE' = Join-Path $root 'LICENSE'
            'README.txt' = Join-Path $root 'docs\windows.md'
        }
        try {
            $zip = [IO.Compression.ZipFile]::Open($temporary, [IO.Compression.ZipArchiveMode]::Create)
            try {
                foreach ($name in $files.Keys) {
                    [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $files[$name], $name)
                }
            } finally { $zip.Dispose() }
            $zip = [IO.Compression.ZipFile]::OpenRead($temporary)
            try {
                if ($zip.Entries.Count -ne $files.Count) { throw 'Unexpected Windows package contents.' }
                foreach ($name in $files.Keys) {
                    $stream = $zip.GetEntry($name).Open()
                    try { $packaged = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash }
                    finally { $stream.Dispose() }
                    if ($packaged -ne (Get-FileHash -LiteralPath $files[$name] -Algorithm SHA256).Hash) {
                        throw "The packaged $name does not match its source."
                    }
                }
            } finally { $zip.Dispose() }
            if ([IO.File]::Exists($archive)) { [IO.File]::Replace($temporary, $archive, $null) }
            else { [IO.File]::Move($temporary, $archive) }
            Write-Output $archive
        } finally { [IO.File]::Delete($temporary) }
    }
} finally { Pop-Location }
