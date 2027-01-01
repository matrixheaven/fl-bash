mod support;
use std::fs;
fn check(name: &str, code: &str, expected: &[u8], files: &[(&str, &[u8])]) {
    let root = std::env::temp_dir().join(format!("fsh 中文 {name} {}", std::process::id()));
    for mode in support::MODES {
        for sub in [false, true] {
            fs::create_dir(&root).unwrap();
            for (file, data) in files {
                fs::write(root.join(file), data).unwrap();
            }
            let out = support::script(&root, mode, code, sub);
            assert!(
                out.status.success() && out.stdout == expected,
                "{name} {mode} {sub} {:?}, {} bytes, tail {:?}, stderr {:?}",
                out.status, out.stdout.len(), &out.stdout[out.stdout.len().saturating_sub(64)..], out.stderr
            );
            fs::remove_dir_all(&root).unwrap();
        }
    }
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
PATH="$PWD/local bin:$SystemRoot\System32;$PATH"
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
fn s61_s62_pipes() {
    check(
        "pipe",
        r#"set -e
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

#[cfg(windows)]
#[test]
fn windows_text_consumers() {
    check(
        "text27",
        r#"set -e
printf 'a,b\r\n' | grep 'b$' | cut -d, -f2
printf 'a,b\r\n' | cut -d, -f2
cat data | grep b
cat data | egrep b | fgrep b
cat data | (mapfile -t a; printf '<%s>' "$a")
cat data | (mapfile a; printf '<%s>' "$a")
printf '<%s>' "$(printf 'a\r\nb\r\n')"
printf 'a,b\r\n' | cut -b 1-
cat data | cut -z -d, -f2
cat data | grep -U b
cut -d, -f2 < data
grep b data
mapfile -t a < data; printf '<%s>' "$a"
FLASH_SH_PIPE_TEXT=legacy
printf 'a,b\r\n' | grep 'b$' | cut -d, -f2
cat data | (mapfile -t a; printf '<%s>' "$a")
FLASH_SH_MAPFILE_CRLF=1
cat data | (mapfile -t a; printf '<%s>' "$a")
cat data | sed 's/b$/ok/'
unset FLASH_SH_PIPE_TEXT
shopt -s strict_line_endings
printf 'a,b\r\n' | grep b | cut -d, -f2
cat data | (mapfile -t a; printf '<%s>' "$a")
printf '<%s>' "$(printf 'a\r\nb\r\n')"
"#,
        b"b\nb\na,b\na,b\n<a,b><a,b\n><a\nb>a,b\r\nb\r\n\0a,b\r\nb\r\na,b\r\n<a,b\r>b\r\n<a,b\r><a,b>a,ok\nb\r\n<a,b\r><a\r\nb\r>",
        &[("data", b"a,b\r\n")],
    );
}

#[cfg(windows)]
#[test]
fn windows_pipe_edges() {
    let mut input = vec![b'x'; 256 * 1024 - 1];
    input.extend_from_slice(b"\r\n\xff\r\n\nA\rB\r\nR\r\r\nfinal\r");
    let mut expected = vec![b'x'; 256 * 1024 - 1];
    expected.extend_from_slice(b"\n\xff\n\nA\rB\nR\r\r\nfinal\r\n");
    check(
        "edge27",
        "cat data | grep -a '^'",
        &expected,
        &[("data", &input)],
    );
    check(
        "multistage27",
        // A filter that appends LF to a bare final CR creates a new CRLF.
        // Strict downstream input keeps the generated pair byte-for-byte.
        "cat data | grep -a '^' | (shopt -s strict_line_endings; cut -f1)",
        &expected,
        &[("data", &input)],
    );
    check(
        "raw27",
        r#"set -e
printf 'a,b\r\r\n' | grep b | cut -d, -f2
printf 'a,b\r\r\n' | cut -d, -f2 | grep b | (IFS= read -r v; printf '<%s>' "$v")
printf 'a,b\r\n\0' | grep -z b | cut -z -d, -f2
printf 'x\r\n\0' | sed -z 's/x/y/'
printf 'x\r\n\0' | (mapfile -d '' -t a; printf '<%s>' "$a")
printf '<%s>' "$(< data)"
printf '<%s>' "$(printf 'a,b\r\nc,d\r\n' | grep , | cut -d, -f2)"
printf 'a\r\nb\r\n' | gawk '{print length($0)}'
"#,
        b"b\r\r\n<b\r>b\r\n\0y\r\n\0<x\r\n><a\r\nb><b\nd>1\n1\n",
        &[("data", b"a\r\nb\r\n")],
    );
}
