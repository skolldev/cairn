<#
.SYNOPSIS
Checks the packages in dist\ as a user gets them: unpacks the zip, and with -Install also installs
and uninstalls Cairn on this machine. package.ps1 runs it without -Install.
#>
param(
    [Parameter(Mandatory)][string]$Version,
    [switch]$RequireInstaller,
    [switch]$Install
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$name = "Cairn-$Version-windows-x64"
$zip = Join-Path $root "dist\$name.zip"
$setup = Join-Path $root "dist\$name-setup.exe"
$helpers = @(Get-ChildItem (Join-Path $root 'crates\*\src\bin\cairn-*.rs') | ForEach-Object { $_.BaseName })

function Assert-That([bool]$Condition, [string]$Problem) {
    if (-not $Condition) { throw "check failed: $Problem" }
}

function Test-Program([string]$Folder) {
    foreach ($file in @('cairn') + $helpers) {
        Assert-That (Test-Path (Join-Path $Folder "$file.exe")) "$file.exe is missing from $Folder"
    }
    Assert-That (Test-Path (Join-Path $Folder 'THIRD-PARTY-LICENCES.txt')) 'the licences are missing'

    $exe = Join-Path $Folder 'cairn.exe'
    $info = (Get-Item $exe).VersionInfo
    Assert-That ($info.ProductName -eq 'Cairn') "ProductName is '$($info.ProductName)'"
    Assert-That ($info.ProductVersion -eq $Version) "ProductVersion is '$($info.ProductVersion)'"

    $bytes = [IO.File]::ReadAllBytes($exe)
    $text = [Text.Encoding]::GetEncoding(28591).GetString($bytes)
    Assert-That ($text.Contains('longPathAware')) 'the manifest lacks longPathAware'
    Assert-That ($text.Contains('PerMonitorV2')) "GPUI's part of the manifest is gone"
    $header = [BitConverter]::ToInt32($bytes, 0x3c)
    # 2 is a windowed program, and 3 one that Windows opens a console for.
    $subsystem = [BitConverter]::ToUInt16($bytes, $header + 0x5c)
    Assert-That ($subsystem -eq 2) "cairn.exe has subsystem $subsystem, so it opens a console window"
    Add-Type -AssemblyName System.Drawing
    Assert-That ($null -ne [Drawing.Icon]::ExtractAssociatedIcon($exe)) 'cairn.exe has no icon'

    foreach ($file in @('cairn') + $helpers) {
        $text = [Text.Encoding]::GetEncoding(28591).GetString(
            [IO.File]::ReadAllBytes((Join-Path $Folder "$file.exe")))
        Assert-That ($text -notmatch '(?i)(vcruntime|msvcp)\d+[_\d]*\.dll') `
            "$file.exe needs Microsoft's C runtime installed"
    }
    # A helper that can't start exits with a negative NTSTATUS, such as a missing DLL's.
    foreach ($helper in $helpers) {
        $null | & (Join-Path $Folder "$helper.exe") | Out-Null
        Assert-That ($LASTEXITCODE -ge 0) "$helper.exe doesn't start ($LASTEXITCODE)"
    }
    # cairn-askpass refuses with 1 by design, and a CI step ends with the last program's code.
    $global:LASTEXITCODE = 0
}

$unpacked = Join-Path ([IO.Path]::GetTempPath()) "cairn-check-$([guid]::NewGuid())"
try {
    Expand-Archive -Path $zip -DestinationPath $unpacked
    Test-Program (Join-Path $unpacked $name)
    Write-Host "ok: $name.zip"
} finally {
    if (Test-Path $unpacked) { Remove-Item -Recurse -Force $unpacked }
}

if ($RequireInstaller -or $Install) {
    Assert-That (Test-Path $setup) "$setup is missing"
}
if (-not $Install) { return }

$app = Join-Path $env:LOCALAPPDATA 'Programs\Cairn'
Assert-That (-not (Test-Path $app)) "Cairn is already installed in $app"
$shortcut = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Cairn.lnk'
$menu = 'HKCU:\Software\Classes\Directory\shell\Cairn\command'
$quiet = '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART'
function Get-UserPath { @([Environment]::GetEnvironmentVariable('Path', 'User') -split ';' | Where-Object { $_ }) }
$pathBefore = (Get-UserPath) -join ';'

$run = Start-Process $setup -ArgumentList ($quiet + '/TASKS=contextmenu,addtopath') -Wait -PassThru
Assert-That ($run.ExitCode -eq 0) "the installer exited with $($run.ExitCode)"
Test-Program $app
Assert-That (Test-Path $shortcut) 'there is no Start menu entry'
Assert-That ((Get-ItemProperty $menu).'(default)' -eq "`"$app\cairn.exe`" `"%V`"") 'Open in Cairn is wrong'
Assert-That ((Get-UserPath) -contains $app) 'Cairn is not on PATH'

$run = Start-Process (Join-Path $app 'unins000.exe') -ArgumentList $quiet -Wait -PassThru
Assert-That ($run.ExitCode -eq 0) "the uninstaller exited with $($run.ExitCode)"
# The uninstaller deletes itself from a second process, just after it returns.
for ($i = 0; (Test-Path $app) -and $i -lt 50; $i++) { Start-Sleep -Milliseconds 200 }
Assert-That (-not (Test-Path $app)) "$app is still there"
Assert-That (-not (Test-Path $shortcut)) 'the Start menu entry is still there'
Assert-That (-not (Test-Path $menu)) 'Open in Cairn is still there'
Assert-That (((Get-UserPath) -join ';') -eq $pathBefore) "PATH isn't what it was before"
Write-Host "ok: $name-setup.exe"
