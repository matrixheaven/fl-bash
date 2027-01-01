mod support;

use std::fs;

fn verify(id: &str, script: &str, expected: &[u8]) {
    for mode in support::MODES {
        for child in [false, true] {
            let root = std::env::temp_dir().join(format!(
                "fsh v26 中文 {} {id} {mode} {child}",
                std::process::id()
            ));
            fs::create_dir(&root).unwrap();
            let out = support::script(&root, mode, script, child);
            assert!(out.status.success(), "{id} {mode} {child}: {out:?}");
            assert_eq!(out.stdout, expected, "{id} {mode} {child}: {out:?}");
            assert!(!root.join("leak").exists());
            fs::remove_dir_all(root).unwrap();
        }
    }
}

#[test]
fn gzip_metadata_conflicts_and_recovery() {
    verify(
        "gzip",
        r#"set -e
printf payload > src
touch -d @1600000000 src
gzip --rsyncable --synchronous -kS .zz src
mv src.zz renamed.zz
rm src
gunzip -NS .zz renamed.zz
stat -c %Y src
gzip -kn src
gzip -t src.gz
gzip -k src || echo warning=$?
gzip -kc absent src > result.gz || echo error=$?
gunzip -c result.gz
printf broken > src.gz
if gunzip -f src.gz; then exit 9; fi
cat src
"#,
        b"1600000000\nwarning=2\nerror=1\npayloadpayload",
    );
}

#[test]
fn copy_modes_and_install_parents() {
    verify(
        "install",
        r#"set -e
printf abc > src
install -D src dir/nested/out
cp --reflink=never dir/nested/out copy
if cp --reflink=always src untouched; then exit 8; fi
test ! -e untouched
stat -c %s copy
install -d dest
install src copy dest
cat dest/src dest/copy
"#,
        b"3\nabcabc",
    );
}

#[test]
fn csv_record_and_sandbox() {
    verify(
        "scripts",
        r#"set -e
printf 'a,"b,c",\r\nd,"e\r\nf","g""h"' > input
awk --csv '{print FNR,NF,$2,$3}' input
gawk --csv -F: '{print NF}' input
if sed --sandbox -i 's/a/b/w leak' input; then exit 9; fi
sed --sandbox -un '1p' input
"#,
        b"1 3 b,c \n2 3 e\nf g\"h\n3\n3\na,\"b,c\",\r\n",
    );
}

#[test]
fn jq_extremes_and_input_boundaries() {
    verify(
        "jq-edge",
        r#"set -e
printf '%s\n' '9223372036854775808' '1e308' '-1e309' | jq -c '.%2'
printf '%s\n' '[NaN,Infinity,"\udc00"]' | jq -c '[ (.[0]|isnan), (.[1]|isinfinite), .[2] ]'
printf '1\n2\n' > data
jq -c . missing data 2>/dev/null || echo "$?"
jq -cs . missing data 2>/dev/null || echo "$?"
printf '[1,' > first
printf '2]' > second
jq -c . first second
"#,
        "0\n1\n0\n[true,true,\"�\"]\n1\n2\n[1,2]\n2\n[1,2]\n".as_bytes(),
    );
}

#[test]
fn chmod_is_external_only() {
    verify(
        "external",
        "chmod +x missing 2>/dev/null || echo $?",
        b"127\n",
    );
}

#[test]
fn s222_streaming_consumers_and_file_protection() {
    verify(
        "stream",
        r#"set -e
head -n 1 <(printf 'ready\n'; until test -e ack; do sleep .01; done)
: > ack
wait "$!"
printf 'a\r\n' > original
dos2unix -n original copy
if unix2dos -n copy original 2>/dev/null; then exit 22; fi
cat original copy
printf 'h,amount\r\n"a,b",3\r\nc,7\r\n' > input
awk --csv 'NR>1 {s+=$2} END{print s}' input > total
install -D total 'missing parent/a/report'
cat 'missing parent/a/report'
"#,
        b"ready\na\r\na\n10\n",
    );
}
