mod support;
use std::fs;
fn check(name: &str, code: &str, expected: &[u8], files: &[(&str, &[u8])]) {
    let root = std::env::temp_dir().join(format!("fsh 中文 {name} {}", std::process::id()));
    fs::create_dir(&root).unwrap();
    for (file, data) in files {
        fs::write(root.join(file), data).unwrap();
    }
    for mode in support::MODES {
        for sub in [false, true] {
            let out = support::script(&root, mode, code, sub);
            assert!(
                out.status.success() && out.stdout == expected,
                "{name} {mode} {sub} {out:?}"
            );
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg(windows)]
fn s59_native_path() {
    let probe = fs::read(
        std::path::Path::new(&std::env::var_os("SystemRoot").unwrap())
            .join("System32/hostname.exe"),
    )
    .unwrap();
    check(
        "path",
        r#"set -e
mkdir -p "local bin"
cp probe.exe "local bin/local-only-probe.exe"
PATH="$PWD/local bin:$SystemRoot\System32"
export PATH
local-only-probe > a
cmd.exe /d /c local-only-probe > b
cmp a b
env PATH="$PATH" cmd.exe /d /c local-only-probe > b
cmp a b
exec cmd.exe /d /c "local-only-probe > nul && echo ok"
"#,
        b"ok\r\n",
        &[("probe.exe", &probe)],
    );
}

#[test]
#[cfg(windows)]
fn s60_s62_permissions_and_pipes() {
    check(
        "pipe",
        r#"set -e
for m in +x u+x a+x; do chmod "$m" data; done
if chmod +x missing 2>/dev/null; then exit 3; fi
if chmod 600 data 2>/dev/null; then exit 4; fi
FLASH_SH_CHMOD_COMPAT=1 chmod 755 data
cat data | awk '{print length($2)}'
cat data | sed 's/beta$/ok/'
cat data | tee copy | cat > copy2
cmp data copy
cmp data copy2
cat bytes | tee copy | cat > copy2
cmp bytes copy
cmp bytes copy2
cat data | awk 'BEGIN {RS="!"} {print length($0)}'
FLASH_SH_MAPFILE_CRLF=1
mapfile -t a < data
printf '%s\n' "$a"
shopt -s strict_line_endings
cat data | awk '{print length($2)}'
"#,
        b"4\nalpha ok\n12\nalpha beta\n5\n",
        &[("data", b"alpha beta\r\n"), ("bytes", b"\0\xff\r\n\r\0")],
    );
}

#[test]
#[cfg(windows)]
fn s63_s66_scripts() {
    let le: Vec<_> = "\u{feff}echo LE\n"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let be: Vec<_> = "\u{feff}echo BE\n"
        .encode_utf16()
        .flat_map(u16::to_be_bytes)
        .collect();
    check(
        "script",
        r#"set -e
source le.sh
. be.sh
./le.sh
./be.sh
./plain value
if ./binary; then exit 1; else echo $?; fi
if source bad.sh; then exit 1; else echo $?; fi
[[ -n $SYSTEMROOT && $SYSTEMROOT == "$SystemRoot" ]]
PATH='C:\one;D:\two'
shopt -s posix_path
echo "$PATH"
PATH='D:\three;C:\four'
echo "$PATH"
shopt -u posix_path
printf '%s\n' "$PATH"
"#,
        b"LE\nBE\nLE\nBE\nvalue\n126\n126\n/c/one:/d/two\n/d/three:/c/four\nD:\\three;C:\\four\n",
        &[
            ("le.sh", &le),
            ("be.sh", &be),
            ("plain", b"echo \"$1\"\n"),
            ("binary", b"MZ\0"),
            ("bad.sh", b"\xff\xfeX"),
        ],
    );
}

#[test]
fn s67_s68_tools() {
    check(
        "tools",
        r#"set -e
export A=hi
printf '%s\n' '$A/$B/$A' | envsubst '$A'
envsubst -v '$A $B'
nohup sh -c 'echo ok' > out
cat out
gzip -c data | gunzip -c > copy
cmp data copy
gzip -k data
gzip -t data.gz
if gzip -k data; then exit 7; fi
gunzip -c data.gz > copy
cmp data copy
if gunzip -c data > copy; then exit 8; fi
rm data.gz
"#,
        b"hi/$B/hi\nA\nB\nok\n",
        &[("data", b"\0\xff\r\nZ")],
    );
}
