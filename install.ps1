#requires -Version 7.0
[CmdletBinding()]
param(
    [ValidateSet('Install', 'Rollback', 'Uninstall')][string]$Action = 'Install',
    [string]$Executable,
    [ValidatePattern('^[a-fA-F0-9]{64}$')][string]$Sha256,
    [ValidatePattern('^[a-fA-F0-9]{64}$')][string]$AdoptExistingSha256,
    [switch]$AddToPath,
    [switch]$TerminalProfile,
    [switch]$EnableBash,
    [string]$SandboxRoot,
    [ValidateSet('BeforeReplace', 'AfterReplace')][string]$TestPause
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'This installer requires Windows.' }
if ($TestPause -and -not $SandboxRoot) { throw 'TestPause requires SandboxRoot.' }
if ($Action -eq 'Install' -and (-not $Executable -or -not $Sha256)) {
    throw 'Install requires -Executable and -Sha256 from the candidate manifest.'
}
if ($Action -ne 'Install' -and ($Executable -or $Sha256 -or $AdoptExistingSha256 -or
        $AddToPath -or $TerminalProfile -or $EnableBash)) {
    throw 'Executable, checksum and integration options are only accepted with Install.'
}

$base = if ($SandboxRoot) { [IO.Path]::GetFullPath($SandboxRoot) } else { $env:LOCALAPPDATA }
$homeDir = [IO.Path]::Combine($base, 'Programs', 'fl-bash')
$dataDir = Join-Path $homeDir '.installer'
$active = Join-Path $homeDir 'fsh.exe'
$compat = [IO.Path]::Combine($homeDir, 'compat', 'bash.exe')
$fragment = [IO.Path]::Combine($base, 'Microsoft', 'Windows Terminal', 'Fragments', 'fl-bash-managed', 'fl-bash.json')
$stateFile = Join-Path $dataDir 'state.json'
$journal = Join-Path $dataDir 'transaction.json'
$stage = Join-Path $dataDir 'stage.tmp'
$sandboxPath = Join-Path $base 'user-path.txt'

function Get-Digest([string]$Path) {
    if (Test-Path -LiteralPath $Path) {
        $item = Get-Item -LiteralPath $Path -Force
        if ($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw "Expected a regular file at $Path"
        }
        return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash
    }
    return ''
}

function Get-CacheFile([string]$Digest) {
    if ($Digest -notmatch '^[a-fA-F0-9]{64}$') { throw 'Invalid executable checksum in installer state.' }
    return (Join-Path $dataDir "$Digest.exe")
}

function Save-VerifiedFile([string]$Source, [string]$Digest) {
    if ((Get-Digest $Source) -ne $Digest) { throw "SHA-256 verification failed for $Source" }
    $cached = Get-CacheFile $Digest
    $found = Get-Digest $cached
    if ($found -eq $Digest) { return }
    if ($found) { throw "Installer cache was modified at $cached" }
    [IO.File]::Copy($Source, $stage, $true)
    if ((Get-Digest $stage) -ne $Digest) { throw 'Staged executable checksum changed.' }
    [IO.File]::Move($stage, $cached)
}

function Write-JsonFile([string]$Path, $Value) {
    [IO.File]::WriteAllText($stage, (($Value | ConvertTo-Json -Depth 8) + "`n"))
    [IO.File]::Move($stage, $Path, $true)
}

function Invoke-TestPause([string]$At) {
    if ($TestPause -eq $At) {
        [IO.File]::WriteAllText((Join-Path $base 'install-pause.txt'), $At)
        Start-Sleep -Seconds 60
        throw 'Installer interruption test timed out.'
    }
}

function Set-ManagedExecutable([string]$Path, [string]$Before, [string]$After, [switch]$Primary) {
    $observed = Get-Digest $Path
    if ($observed -eq $After) { return }
    if ($observed -ne $Before) { throw "Executable changed outside the installer at $Path" }
    if ($After) {
        $cached = Get-CacheFile $After
        if ((Get-Digest $cached) -ne $After) { throw "Rollback or candidate file is invalid at $cached" }
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($Path))
        [IO.File]::Copy($cached, $stage, $true)
        if ((Get-Digest $stage) -ne $After) { throw 'Staged executable checksum changed.' }
    }
    if ($Primary) { Invoke-TestPause BeforeReplace }
    if (-not $After) {
        [IO.File]::Delete($Path)
    } elseif ($observed) {
        # Stage and destination are on the same volume. ReplaceFile preserves the destination ACL.
        [IO.File]::Replace($stage, $Path, [NullString]::Value)
    } else {
        [IO.File]::Move($stage, $Path)
    }
    if ($Primary) { Invoke-TestPause AfterReplace }
}

function Get-UserPath {
    if ($SandboxRoot) {
        $value = if ([IO.File]::Exists($sandboxPath)) { [IO.File]::ReadAllText($sandboxPath) } else { '' }
        return @{ value = $value; kind = 'String' }
    }
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment')
    try {
        if ($null -ne $key -and $key.GetValueNames() -contains 'Path') {
            return @{
                value = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
                kind = $key.GetValueKind('Path')
            }
        }
        return @{ value = ''; kind = 'ExpandString' }
    } finally {
        if ($null -ne $key) { $key.Dispose() }
    }
}

function Set-UserPath($Value) {
    if ($SandboxRoot) {
        [IO.File]::WriteAllText($stage, $Value.value)
        [IO.File]::Move($stage, $sandboxPath, $true)
        return
    }
    $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
    try { $key.SetValue('Path', $Value.value, $Value.kind) } finally { $key.Dispose() }
    if (-not ('FshInstall.EnvironmentUpdate' -as [type])) {
        Add-Type -Namespace FshInstall -Name EnvironmentUpdate -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("user32.dll", CharSet = System.Runtime.InteropServices.CharSet.Unicode)]
public static extern System.IntPtr SendMessageTimeout(System.IntPtr window, uint message,
    System.UIntPtr wParam, string lParam, uint flags, uint timeout, out System.UIntPtr result);
'@
    }
    $result = [UIntPtr]::Zero
    $sent = [FshInstall.EnvironmentUpdate]::SendMessageTimeout([IntPtr]0xffff, 0x1a, [UIntPtr]::Zero,
        'Environment', 2, 1000, [ref]$result)
    if ($sent -eq [IntPtr]::Zero) { Write-Warning 'Sign out and back in if new terminals do not see the updated PATH.' }
}

function ConvertTo-PathKey([string]$Entry) {
    return [Environment]::ExpandEnvironmentVariables($Entry.Trim().Trim('"')).TrimEnd('\', '/').Replace('/', '\')
}

function Update-ManagedPath([bool]$Before, [bool]$After) {
    if ($Before -eq $After) { return }
    $record = Get-UserPath
    $entries = @(if ($record.value) { $record.value.Split(';') })
    $matches = @($entries | Where-Object { $_ -ceq $homeDir })
    if ($After) {
        if ($matches.Count -eq 0) {
            $record.value = (@($entries) + $homeDir) -join ';'
            Set-UserPath $record
        }
    } elseif ($matches.Count -eq 1) {
        $record.value = ($entries | Where-Object { $_ -cne $homeDir }) -join ';'
        Set-UserPath $record
    } elseif ($matches.Count -gt 1) {
        Write-Warning "Duplicate PATH entries were left unchanged for $homeDir"
    }
}

function Get-FragmentText {
    return (@{ profiles = @([ordered]@{
        name = 'fl-bash'; guid = '{5b996303-1be2-48de-90f3-340fd29f572f}'; commandline = ('"{0}"' -f $active)
    }) } | ConvertTo-Json -Depth 4 -Compress) + "`n"
}

function Update-ManagedFragment([string]$Before, [string]$After) {
    if ($Before -eq $After) { return }
    $found = Get-Digest $fragment
    if ($found -eq $After) { return }
    if ($found -ne $Before) {
        Write-Warning "Preserved a user-managed Windows Terminal fragment at $fragment"
        return
    }
    if ($After) {
        [IO.File]::WriteAllText($stage, (Get-FragmentText))
        if ((Get-Digest $stage) -ne $After) { throw 'Windows Terminal fragment checksum changed.' }
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($fragment))
        [IO.File]::Move($stage, $fragment)
    } else {
        [IO.File]::Delete($fragment)
    }
}

function Complete-Transaction($Plan) {
    $before = $Plan.before
    $after = $Plan.after
    Set-ManagedExecutable $active $before.current $after.current -Primary
    Set-ManagedExecutable $compat $before.bash $after.bash
    Update-ManagedPath $before.path $after.path
    Update-ManagedFragment $before.fragment $after.fragment
    Write-JsonFile $stateFile $after
    [IO.File]::Delete($journal)
    return $after
}

[void][IO.Directory]::CreateDirectory($dataDir)
$lock = [IO.File]::Open((Join-Path $dataDir 'install.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
try {
    $state = @{ schema = 1; current = ''; previous = ''; bash = ''; path = $false; fragment = '' }
    if ([IO.File]::Exists($stateFile)) { $state = Get-Content -LiteralPath $stateFile -Raw | ConvertFrom-Json -AsHashtable }
    if ($state.schema -ne 1) { throw 'Unsupported installer state.' }
    if ([IO.File]::Exists($journal)) {
        # If replacement never happened, abandon the pending transaction and keep the old version.
        # Once the primary changed, finish the same transaction without rebuilding the executable.
        $pending = Get-Content -LiteralPath $journal -Raw | ConvertFrom-Json -AsHashtable
        if ((Get-Digest $active) -eq $pending.before.current -and
            $pending.before.current -ne $pending.after.current) {
            [IO.File]::Delete($journal)
        } else {
            $state = Complete-Transaction $pending
            Write-Host 'Recovered the interrupted installation transaction.'
            # Repeating Rollback must not immediately swap the recovered binaries back.
            if ($Action -ne 'Install' -and $Action -eq $pending.action) { return }
        }
    }
    $observed = Get-Digest $active
    if (-not $state.current -and $observed -and $Action -eq 'Install' -and
        $AdoptExistingSha256 -and $observed -eq $AdoptExistingSha256) {
        Save-VerifiedFile $active $observed
        $state.current = $observed
        Write-JsonFile $stateFile $state
    }
    if ($observed -ne $state.current) { throw "Unmanaged or modified fsh.exe at $active. Verify its checksum before explicit adoption." }
    if ((Get-Digest $compat) -ne $state.bash) { throw "Unmanaged or modified compatibility executable at $compat" }

    $next = $state.Clone()
    switch ($Action) {
        'Install' {
            $Executable = (Resolve-Path -LiteralPath $Executable).ProviderPath
            $Sha256 = $Sha256.ToUpperInvariant()
            Save-VerifiedFile $Executable $Sha256
            if ($state.current -ne $Sha256) {
                $next.previous = $state.current
                $next.current = $Sha256
            }
            if ($EnableBash -and -not $state.bash) {
                $hits = @(Get-Command bash.exe -All -CommandType Application -ErrorAction SilentlyContinue |
                    ForEach-Object Source)
                $pathValue = (Get-UserPath).value
                foreach ($entry in $pathValue.Split(';')) {
                    $directory = ConvertTo-PathKey $entry
                    if ($directory) {
                        $candidate = Join-Path $directory 'bash.exe'
                        if ([IO.File]::Exists($candidate)) { $hits += $candidate }
                    }
                }
                if ($hits.Count) { throw "Existing bash.exe entry: $($hits -join ', '). No compatibility executable was installed." }
            }
            if ($EnableBash -or $state.bash) { $next.bash = $next.current }
            if ($AddToPath -and -not $state.path) {
                if ($homeDir.Contains(';')) { throw 'The installation path contains a PATH separator.' }
                $existing = @((Get-UserPath).value.Split(';') |
                    Where-Object { (ConvertTo-PathKey $_) -eq (ConvertTo-PathKey $homeDir) })
                $next.path = $existing.Count -eq 0
            }
            if ($TerminalProfile -and -not $state.fragment) {
                if (Test-Path -LiteralPath $fragment) { throw "An existing Windows Terminal fragment is already at $fragment" }
                $bytes = [Text.Encoding]::UTF8.GetBytes((Get-FragmentText))
                $next.fragment = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes))
            }
        }
        'Rollback' {
            if (-not $state.previous) { throw 'No previous verified executable is available.' }
            $next.current = $state.previous
            $next.previous = $state.current
            if ($state.bash) { $next.bash = $next.current }
        }
        'Uninstall' {
            $next.current = $next.previous = $next.bash = $next.fragment = ''
            $next.path = $false
        }
    }
    $plan = @{ before = $state; after = $next; action = $Action }
    Write-JsonFile $journal $plan
    $state = Complete-Transaction $plan
    foreach ($file in Get-ChildItem -LiteralPath $dataDir -Filter '*.exe' -File) {
        if ($file.BaseName -match '^[A-Fa-f0-9]{64}$' -and $file.BaseName -notin @($state.current, $state.previous) -and
            (Get-Digest $file.FullName) -eq $file.BaseName) {
            [IO.File]::Delete($file.FullName)
        }
    }
    Write-Host "$Action complete for $active"
} finally {
    try { [IO.File]::Delete($stage) } finally { $lock.Dispose() }
}
