param(
    [string]$Tools = "$PSScriptRoot\..\..\fsh-tools",
    [string]$MakeNSIS = "makensis.exe",
    [switch]$SkipBuild,
    [string]$SandboxId
)
$ErrorActionPreference = "Stop"
$PSNativeCommandUseErrorActionPreference = $true
$root = (Resolve-Path "$PSScriptRoot\..").Path
$Tools = (Resolve-Path $Tools).Path
$stage = "$root\target\setup"
$out = "$root\target\release\setup.exe"
$version = (Get-Item "$root\Cargo.toml" | Get-Content | Select-String '^version = "(\d+\.\d+\.\d+(?:[-+][0-9A-Za-z+.-]+)?)"$' | Select-Object -First 1).Matches.Groups[1].Value
if (!$version) { throw "Missing Cargo package version" }
$numeric = ($version -split '[-+]')[0] + '.0'
$defines = @("/DFSH_VERSION=$version","/DFSH_NUMERIC=$numeric")
$compiler = @()
if ($SandboxId) {
    if ($SandboxId -notmatch '^[a-f0-9]{32}$') { throw "Invalid sandbox ID" }
    $stage += "-$SandboxId"
    $out = "$stage\setup.exe"
    $defines += '/DSANDBOX'
    $compiler += '/define:SANDBOX'
}
New-Item -ItemType Directory -Force -Path $stage | Out-Null
if (!$SkipBuild) {
    cargo build --manifest-path "$root\Cargo.toml" --locked --release -j 2
    python -X utf8 "$Tools\build.py"
}
foreach ($image in @("$root\target\release\flash-sh.exe", "$Tools\target\fsh-tools.exe")) {
    $meta = (Get-Item -LiteralPath $image).VersionInfo
    if ($meta.ProductVersion -cne $version -or $meta.FileVersionRaw.ToString() -ne $numeric) {
        throw "Rebuild $image before packaging. Expected $version / $numeric"
    }
}
Copy-Item "$root\target\release\flash-sh.exe" "$root\target\release\fsh.exe"
Copy-Item "$root\target\release\fsh.exe" "$stage\fsh.exe"
Copy-Item "$Tools\target\fsh-tools.exe","$Tools\tools.txt","$PSScriptRoot\setup.nsi" $stage
Copy-Item "$root\LICENSE","$root\NOTICE","$root\THIRD_PARTY_LICENSE_TEXTS.txt" $stage
$names = Get-Content "$stage\tools.txt"
if (!$names -or ($names -cnotmatch '^[a-z0-9]+$') -or ($names -join ',').Length -gt 950) {
    throw 'Invalid tools.txt'
}
$names | ForEach-Object { "!insertmacro Tool $_" } | Set-Content "$stage\commands.nsh" -Encoding ascii
(Get-Content "$PSScriptRoot\Install.cs" -Raw).Replace('APPID',"$SandboxId") |
    Set-Content "$stage\Install.cs" -Encoding utf8BOM
& "$env:WINDIR\Microsoft.NET\Framework64\v4.0.30319\csc.exe" /nologo /optimize @compiler "/out:$stage\Install.exe" "$stage\Install.cs"
& $MakeNSIS /V2 /INPUTCHARSET UTF8 @defines "/DOUT=$out" "$stage\setup.nsi"
Get-Item $out | Select-Object FullName, Length
