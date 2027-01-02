#requires -Version 7.0
<#
.SYNOPSIS
Read only the selected command names from an existing fsh setup directory.
.EXAMPLE
./Get-Selection.ps1 "C:\Programs\fsh" | Set-Content tools.txt -Encoding ascii
#>
param([Parameter(Mandatory, Position=0)][string]$InstallDir)
$ErrorActionPreference = 'Stop'
$state = @(Get-Content -LiteralPath (Join-Path $InstallDir '.fsh-install') -Encoding utf8)
if ($state.Count -eq 0 -or !$state[0].StartsWith('fsh1 ')) { throw 'Invalid installation record' }
$names = @(foreach ($line in $state | Select-Object -Skip 1) {
    if ($line.StartsWith('bin\')) {
        if ($line -cnotmatch '^bin\\(fsh-(?:tools|checks|text|system|xz|bz|archive|zstd)|[a-z0-9]+)\.exe\|(?:[A-F0-9]{2}-){31}[A-F0-9]{2}$') {
            throw 'Invalid command record'
        }
        if (!$Matches[1].StartsWith('fsh-')) { $Matches[1] }
    }
})
if ($names.Count) { ($names | Sort-Object -Unique) -join ',' } else { 'none' }
