<#
.SYNOPSIS
Builds Cairn's Windows packages into dist\: a portable zip and, where Inno Setup 6 is installed, a
per-user installer.

.DESCRIPTION
Both hold the same files: cairn.exe, its helper programs beside it, where Cairn looks for them, and
the licences of the crates in them. Runs in Windows PowerShell 5.1 and in PowerShell 7.

.PARAMETER RequireInstaller
Fail if Inno Setup isn't there, instead of making the zip only. The release workflow sets it.

.PARAMETER Jobs
Passed to cargo as -j.
#>
param(
    [switch]$RequireInstaller,
    [int]$Jobs = 0
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$dist = Join-Path $root 'dist'
$target = 'x86_64-pc-windows-msvc'

function Invoke-Native([string]$Program, [string[]]$Arguments) {
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program failed with exit code $LASTEXITCODE" }
}

# The newest x64 copy of a Windows SDK tool.
function Find-SdkTool([string]$Name) {
    $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    $tool = Get-ChildItem (Join-Path $kits "10.*\x64\$Name") -ErrorAction SilentlyContinue |
        Sort-Object { [version]$_.Directory.Parent.Name } | Select-Object -Last 1
    if (-not $tool) { throw "no $Name in the Windows SDK at $kits" }
    $tool.FullName
}

function Find-InnoSetup {
    $places = (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe')
    $places | Where-Object { Test-Path $_ } | Select-Object -First 1
}

Push-Location $root
try {
    # Every program in a crate's src\bin named cairn-* is a helper that ships beside the app.
    $helpers = @(Get-ChildItem 'crates\*\src\bin\cairn-*.rs')
    if ($helpers.Count -eq 0) { throw 'no helper programs found under crates\*\src\bin' }
    $programs = @('cairn') + @($helpers | ForEach-Object { $_.BaseName })
    $packages = @('cairn-app') +
        @($helpers | ForEach-Object { 'cairn-' + $_.Directory.Parent.Parent.Name } | Sort-Object -Unique)

    $build = @('build', '--release', '--locked', '--target', $target)
    foreach ($package in $packages) { $build += '-p', $package }
    foreach ($program in $programs) { $build += '--bin', $program }
    if ($Jobs -gt 0) { $build += '-j', "$Jobs" }
    # The C runtime goes into the programs, so that a machine without Microsoft's redistributable
    # can run them.
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = '-C target-feature=+crt-static'
    Invoke-Native 'cargo' $build

    $metadata = & cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
    $version = ($metadata.packages | Where-Object { $_.name -eq 'cairn-app' }).version
    $built = Join-Path $metadata.target_directory "$target\release"

    $name = "Cairn-$version-windows-x64"
    $stage = Join-Path $dist $name
    if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
    New-Item -ItemType Directory -Force $stage | Out-Null
    foreach ($program in $programs) { Copy-Item (Join-Path $built "$program.exe") $stage }

    # Merged into GPUI's manifest. A second manifest can't be linked in (crates\app\build.rs).
    $exe = Join-Path $stage 'cairn.exe'
    Invoke-Native (Find-SdkTool 'mt.exe') @('-nologo', "-inputresource:$exe;#1",
        '-manifest', (Join-Path $PSScriptRoot 'longpaths.manifest'), "-outputresource:$exe;#1")

    Invoke-Native 'python' @('packaging\notices.py',
        (Join-Path $stage 'THIRD-PARTY-LICENCES.txt'), $target)

    $zip = Join-Path $dist "$name.zip"
    if (Test-Path $zip) { Remove-Item -Force $zip }
    Compress-Archive -Path $stage -DestinationPath $zip -CompressionLevel Optimal

    # What a crash report's addresses mean. Not in the packages: it's bigger than all of them.
    $symbols = Join-Path $dist "$name-symbols.zip"
    if (Test-Path $symbols) { Remove-Item -Force $symbols }
    Compress-Archive -Path (Join-Path $built 'cairn.pdb') -DestinationPath $symbols

    $inno = Find-InnoSetup
    if ($inno) {
        Invoke-Native $inno @('/Qp', "/DVersion=$version", "/DStage=$stage", "/DOutput=$dist",
            (Join-Path $PSScriptRoot 'cairn.iss'))
    } elseif ($RequireInstaller) {
        throw 'Inno Setup 6 is not installed'
    } else {
        Write-Warning 'No installer was made: Inno Setup 6 is not installed.'
    }

    & (Join-Path $PSScriptRoot 'check.ps1') -Version $version -RequireInstaller:$RequireInstaller
} finally {
    Pop-Location
}
