#requires -Version 7.0
param([string]$MakeNSIS = "makensis.exe")
$ErrorActionPreference = "Stop"
$PSNativeCommandUseErrorActionPreference = $true
$repo = (Resolve-Path "$PSScriptRoot\..\..").Path
$id = [Guid]::NewGuid().ToString('N')
$key = "HKCU:\Software\fsh-test-$id"
$stage = "$repo\target\setup-$id"
$dir = "$stage\安装 test"
function Assert-Result($value, $message) { if (!$value) { throw $message } }
function Invoke-Setup([string]$flags = "", [int]$expected = 0) {
    $p = Start-Process "$stage\setup.exe" -ArgumentList "/S $flags /D=$dir" -WindowStyle Hidden -Wait -PassThru
    Assert-Result ($p.ExitCode -eq $expected) "setup $flags returned $($p.ExitCode)"
}
function Invoke-Uninstall {
    $p = Start-Process "$dir\uninstall.exe" -ArgumentList "/S" -WindowStyle Hidden -Wait -PassThru
    Assert-Result ($p.ExitCode -eq 0) "uninstaller failed"
    for ($n=0; $n -lt 50 -and (Test-Path "$dir\uninstall.exe"); $n++) { Start-Sleep -Milliseconds 100 }
    Assert-Result (!(Test-Path "$dir\uninstall.exe") -and !(Test-Path "$key\Apps")) 'uninstaller left behind'
}
function Read-TestPath {
    (Get-Item "$key\Environment").GetValue("Path", $null, 'DoNotExpandEnvironmentNames')
}
& "$repo\packaging\build-setup.ps1" -MakeNSIS $MakeNSIS -SandboxId $id -SkipBuild
New-Item "$key\Environment" -Force | Out-Null
$initial = '%USERPROFILE%\my tools;C:\other'
New-ItemProperty "$key\Environment" -Name Path -Value $initial -PropertyType ExpandString | Out-Null
$oldPath = $env:PATH
try {
    Invoke-Setup
    foreach ($file in 'NOTICE','THIRD_PARTY_LICENSE_TEXTS.txt') {
        Assert-Result ((Get-FileHash "$dir\$file").Hash -eq (Get-FileHash "$repo\$file").Hash) "incorrect installed $file"
    }
    $credits = Get-Content "$dir\THIRD_PARTY_LICENSE_TEXTS.txt" -Raw
    Assert-Result ($credits.Contains('https://github.com/microsoft/windows-rs') -and
        $credits.Contains('https://github.com/rust-lang/flate2-rs')) 'missing upstream credits'
    Assert-Result ((Read-TestPath) -ceq "$initial;$dir;$dir\bin") 'unexpected PATH'
    Assert-Result ((Get-ItemPropertyValue "$key\Apps" UninstallString) -eq ('"'+$dir+'\uninstall.exe"')) 'uninstall entry'
    $env:PATH = "$dir\bin"
    $exe = "$dir\fsh.exe"
    $info = (Get-Command $exe).FileVersionInfo
    Assert-Result ($info.ProductName -eq 'fsh' -and $info.OriginalFilename -eq 'fsh.exe') 'missing file resources'
    Assert-Result ((Get-ItemPropertyValue "$key\Apps" DisplayVersion) -ceq $info.ProductVersion) 'installed version'
    Assert-Result ((Get-Command $exe).Version.ToString() -eq $info.FileVersionRaw.ToString()) 'Get-Command version'
    $names = Get-Content "$stage\tools.txt"
    Assert-Result ((& "$repo\packaging\Get-Selection.ps1" $dir) -ceq (($names | Sort-Object) -join ',')) 'export full'
    foreach ($name in $names) {
        $result = @(& "$dir\bin\$name.exe" --help)
        Assert-Result ($result[0] -like "Usage: $name*") "$name --help"
    }
    Push-Location $dir
    try {
        $result = & $exe -c @'
awk 'BEGIN{system("echo awk")}'
echo 'echo sed' | sed e
env awk 'BEGIN{print "env"}'
find fsh.exe -exec echo find \;
echo xargs | xargs echo
timeout 3 awk 'BEGIN{print "timeout"}'
'@
    } finally { Pop-Location }
    Assert-Result (($result -join ',') -eq "awk,sed,env,find,xargs,timeout") "nested commands $result"
    $env:PATH = $oldPath
    Invoke-Setup '/TOOLS=awk,sed'
    Assert-Result ((Get-ChildItem "$dir\bin" -File).Count -eq 3) 'partial selection'
    Assert-Result ((Read-TestPath) -ceq "$initial;$dir;$dir\bin") 'duplicate PATH'
    $choice = & "$repo\packaging\Get-Selection.ps1" $dir
    Assert-Result ($choice -ceq 'awk,sed') 'export partial selection'
    $before = Get-FileHash "$dir\fsh.exe"
    $stream = [System.IO.File]::OpenRead("$dir\bin\sed.exe")
    try { Invoke-Setup '/TOOLS=none' 1 } finally { $stream.Dispose() }
    Assert-Result ((Get-FileHash "$dir\fsh.exe").Hash -eq $before.Hash -and
        (& "$repo\packaging\Get-Selection.ps1" $dir) -eq $choice) 'rollback after locked file'
    Invoke-Setup '/TOOLS=unknown' 1
    Invoke-Setup '/TOOLS=awk,awk' 1
    Invoke-Setup '/TOOLS=none'
    Assert-Result ((& "$repo\packaging\Get-Selection.ps1" $dir) -eq 'none') 'export core only'
    Invoke-Setup "/TOOLS=$choice"
    Assert-Result ((Get-ChildItem "$dir\bin" -File).Count -eq 3) 'import selection'
    Set-Content "$dir\bin\jq.exe" 'foreign'
    Invoke-Setup '' 1
    Assert-Result ((Get-Content "$dir\bin\jq.exe") -eq 'foreign') 'overwrote foreign file'
    Invoke-Setup '/TOOLS=none'
    Assert-Result ((Read-TestPath) -ceq "$initial;$dir") 'stale tool directory'
    Assert-Result (!(Test-Path "$dir\bin\awk.exe")) 'deselected command'
    Set-Content "$dir\NOTICE" 'edited'
    Invoke-Uninstall
    Assert-Result ((Read-TestPath) -ceq $initial) 'PATH was not restored'
    Assert-Result ((Get-Content "$dir\bin\jq.exe") -eq 'foreign' -and (Get-Content "$dir\NOTICE") -eq 'edited') 'lost user files'
    $dir = "$stage\clean"
    Invoke-Setup '/TOOLS=none'
    Assert-Result (!(Test-Path "$dir\bin")) 'shell-only payload'
    Invoke-Uninstall
    Assert-Result (!(Test-Path $dir)) 'installation leftovers'
    Set-ItemProperty "$key\Environment" Path "$initial;$dir"
    Invoke-Setup '/TOOLS=awk'
    Invoke-Uninstall
    Assert-Result ((Read-TestPath) -ceq "$initial;$dir") 'removed preexisting PATH entry'
    Remove-ItemProperty "$key\Environment" Path
    New-Item -ItemType Directory "$dir\bin" -Force | Out-Null
    Invoke-Setup '/TOOLS=awk'
    Invoke-Uninstall
    Assert-Result ((Test-Path "$dir\bin") -and $null -eq (Read-TestPath)) 'preexisting bin or missing PATH'
    Write-Output "Passed $($names.Count) commands, nested execution, setup, changes and uninstall"
} finally {
    $env:PATH = $oldPath
    foreach ($sub in @('\Environment','\Apps','')) {
        [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKey("Software\fsh-test-$id$sub",$false)
    }
}
