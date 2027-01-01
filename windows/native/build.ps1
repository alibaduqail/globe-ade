# Run with 64-bit PowerShell on Windows. Builds and packages GlobeNative.exe with the .NET 10 SDK.
[CmdletBinding()]
param([switch]$Test, [switch]$Package, [switch]$SkipBuild)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ([Environment]::OSVersion.Platform -ne 'Win32NT' -or -not [Environment]::Is64BitProcess) {
    throw 'Use 64-bit PowerShell on Windows.'
}

$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$work = Join-Path $root 'target\windows-native'
$publishDir = Join-Path $work 'publish'
$dist = Join-Path $root 'target\dist'
$program = Join-Path $publishDir 'GlobeNative.exe'
$manifest = [IO.File]::ReadAllText((Join-Path $root 'Cargo.toml'))
if ($manifest -notmatch '(?m)^version\s*=\s*"((\d+\.\d+\.\d+)(?:[-+][A-Za-z0-9.+-]+)?)"') {
    throw 'Cannot read the Globe workspace version.'
}
$version = $Matches[1]
$fileVersion = $Matches[2] + '.0'

$dotnet = Get-Command dotnet -ErrorAction SilentlyContinue
if ($null -eq $dotnet) {
    throw 'Install the .NET 10 SDK (x64) before running build.ps1.'
}
$sdkVersionText = (& dotnet --version).Trim()
if ($LASTEXITCODE -ne 0 -or $sdkVersionText -notmatch '^(\d+)\.') {
    throw "Cannot determine the .NET SDK version ($sdkVersionText)."
}
if ([int]$Matches[1] -lt 10) {
    throw "Requires .NET 10 SDK or newer; found $sdkVersionText."
}

[void][IO.Directory]::CreateDirectory($work)

function Write-GlobeIcon([string]$IconPath) {
    # A single 256px PNG entry. The zero width and height bytes mean 256.
    $png = [IO.File]::ReadAllBytes((Join-Path $root 'assets\icons\deep-jade.png'))
    $header = [byte[]](0, 0, 1, 0, 1, 0, 0, 0, 0, 0, 1, 0, 32, 0)
    [IO.File]::WriteAllBytes($IconPath, ($header + [BitConverter]::GetBytes([int]$png.Length) +
        [BitConverter]::GetBytes([int]22) + $png))
}

function Find-WebView2PackageDir {
    $candidates = @()
    if ($env:NUGET_PACKAGES) {
        $candidates += $env:NUGET_PACKAGES
    }
    if ($env:USERPROFILE) {
        $candidates += (Join-Path $env:USERPROFILE '.nuget\packages')
    }
    foreach ($base in $candidates) {
        $pkg = Join-Path $base 'microsoft.web.webview2\1.0.4443.33'
        if ([IO.Directory]::Exists($pkg)) {
            return $pkg
        }
    }
    return $null
}

function Write-ThirdPartyNotices([string]$OutPath) {
    $pkg = Find-WebView2PackageDir
    if ($null -eq $pkg) {
        throw 'Cannot locate restored Microsoft.Web.WebView2 1.0.4443.33 package notices.'
    }
    $parts = New-Object System.Collections.Generic.List[string]
    foreach ($name in @('LICENSE.txt', 'NOTICE.txt')) {
        $file = Join-Path $pkg $name
        if ([IO.File]::Exists($file)) {
            $parts.Add([IO.File]::ReadAllText($file))
        }
    }
    if ($parts.Count -eq 0) {
        throw 'Microsoft.Web.WebView2 package did not contain LICENSE.txt or NOTICE.txt.'
    }
    [IO.File]::WriteAllText($OutPath, ($parts -join "`r`n`r`n"))
}

function Invoke-CliCheck([string]$ExePath, [string[]]$CliArgs, [string]$ForbiddenText, [int]$ExpectedCode = 1) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $ExePath
    foreach ($arg in $CliArgs) { $psi.ArgumentList.Add($arg) }
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $proc = [System.Diagnostics.Process]::Start($psi)
    try {
        $stdout = $proc.StandardOutput.ReadToEndAsync()
        $stderr = $proc.StandardError.ReadToEndAsync()
        if (-not $proc.WaitForExit(15000)) {
            $proc.Kill()
            throw 'GlobeNative.exe CLI check timed out.'
        }
        if ($ForbiddenText -and (($stdout.Result + $stderr.Result).IndexOf($ForbiddenText, [StringComparison]::OrdinalIgnoreCase) -ge 0)) {
            throw 'GlobeNative.exe CLI error output leaked a pairing token.'
        }
        if ($proc.ExitCode -ne $ExpectedCode) {
            $check = $CliArgs[1]
            if ($check -eq '--check-version') {
                $info = [Diagnostics.FileVersionInfo]::GetVersionInfo($ExePath)
                Write-Host "Published file $($info.FileVersion), product $($info.ProductVersion), managed version $($stdout.Result.Trim())"
            }
            throw "Expected exit code $ExpectedCode from GlobeNative.exe $check, got $($proc.ExitCode)."
        }
    } finally {
        $proc.Dispose()
    }
}

Push-Location -LiteralPath $PSScriptRoot
try {
    $icon = Join-Path $work 'Globe.ico'
    Write-GlobeIcon $icon

    if (-not $SkipBuild) {
        if ([IO.Directory]::Exists($publishDir)) {
            [IO.Directory]::Delete($publishDir, $true)
        }
        & dotnet publish (Join-Path $PSScriptRoot 'GlobeNative\GlobeNative.csproj') `
            -c Release -r win-x64 --self-contained true `
            -o $publishDir `
            -p:PublishSingleFile=true `
            -p:IncludeNativeLibrariesForSelfExtract=true `
            -p:IncludeAllContentForSelfExtract=true `
            -p:DebugType=none `
            -p:DebugSymbols=false `
            "-p:Version=$version" `
            "-p:FileVersion=$fileVersion" `
            "-p:AssemblyVersion=$fileVersion" `
            "-p:InformationalVersion=$version" `
            "-p:ApplicationIcon=$icon"
        if ($LASTEXITCODE -ne 0) { throw 'Could not publish GlobeNative.exe.' }
    }

    if (-not [IO.File]::Exists($program)) {
        throw "Build GlobeNative.exe for $version before testing or packaging."
    }
    # The PE metadata can describe the bundled .NET apphost. Read the exact
    # informational version of the managed application inside it.
    Write-Host "Verifying Globe ADE $version ($fileVersion)"
    Invoke-CliCheck $program @('--quiet', '--check-version', $version) '' 0

    if ($Test) {
        Invoke-CliCheck $program @('--quiet', '--check-version', 'invalid') ''
        # Policy tests, then the local engine: recorded Claude Code sessions and a
        # scripted Codex app server, each run as a real child process.
        $env:GLOBE_NATIVE_FIXTURES = Join-Path $root 'fixtures\claude-code'
        & dotnet run --project (Join-Path $PSScriptRoot 'GlobeNative.Tests\GlobeNative.Tests.csproj') -c Release
        if ($LASTEXITCODE -ne 0) { throw 'Globe native policy or local engine tests failed.' }

        $sampleToken = '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef'
        Invoke-CliCheck $program @('--quiet', '--origin', 'http://evil.example') ''
        Invoke-CliCheck $program @('--quiet', '--origin', "https://studio.ts.net:8443/pair#token=$sampleToken") $sampleToken
        Invoke-CliCheck $program @('--quiet', '--project', (Join-Path $work ([IO.Path]::GetRandomFileName()))) ''
        Invoke-CliCheck $program @('--quiet', '--project', 'relative\folder') ''
        Invoke-CliCheck $program @('--quiet', '--project', $root, '--origin', 'https://studio.ts.net:8443') ''
        # Repeat the native loader probe on the EXE alone. A loose DLL left
        # beside the published file would be missing from the downloaded ZIP.
        $verify = Join-Path $work ([IO.Path]::GetRandomFileName())
        [void][IO.Directory]::CreateDirectory($verify)
        try {
            $standalone = Join-Path $verify 'GlobeNative.exe'
            [IO.File]::Copy($program, $standalone)
            Invoke-CliCheck $standalone @('--quiet', '--check-loader') '' 0
        } finally { [IO.Directory]::Delete($verify, $true) }
    }

    if ($Package) {
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [void][IO.Directory]::CreateDirectory($dist)
        $notices = Join-Path $work 'THIRD_PARTY_NOTICES.txt'
        Write-ThirdPartyNotices $notices

        $archive = Join-Path $dist "globe-$version-windows-native-x86_64.zip"
        $temporary = Join-Path $dist ([IO.Path]::GetRandomFileName())
        $files = [ordered]@{
            'GlobeNative.exe' = $program
            'LICENSE' = Join-Path $root 'LICENSE'
            'README.txt' = Join-Path $root 'docs\windows-native.md'
            'THIRD_PARTY_NOTICES.txt' = $notices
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
                if ($zip.Entries.Count -ne $files.Count) { throw 'Unexpected Windows native package contents.' }
                foreach ($name in $files.Keys) {
                    $entry = $zip.GetEntry($name)
                    if ($null -eq $entry) { throw "Missing expected entry $name in archive." }
                    $stream = $entry.Open()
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
        } finally {
            if ([IO.File]::Exists($temporary)) { [IO.File]::Delete($temporary) }
        }
    }
} finally { Pop-Location }
