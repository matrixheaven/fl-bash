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
gzip -kS .zz src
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
chmod 666 copy
chmod a-w copy
chmod --reference=copy src
stat -c %a src
chmod a+w src copy
install -d dest
install src copy dest
cat dest/src dest/copy
"#,
        b"444\nabcabc",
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
