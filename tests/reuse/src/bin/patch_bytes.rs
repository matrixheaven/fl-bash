//! Test-only, in-memory byte oracle. Never write to paths from patch headers.
use std::io::{self, Read, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let before = std::fs::read("before")?;
    let mut data = Vec::new();
    if std::env::args().nth(1).as_deref() == Some("repeat") {
        // Drive a single long-lived library instance through failed and valid patches.
        let patch = std::fs::read("patch")?;
        let expected = std::fs::read("after")?;
        for i in 1..=1000 {
            assert!(diffy::Patch::from_bytes(b"@@ bad @@").is_err());
            assert_eq!(
                diffy::apply_bytes(&before, &diffy::Patch::from_bytes(&patch)?)?,
                expected
            );
            if matches!(i, 1 | 100 | 500 | 1000) {
                println!("{i}");
                io::stdin().read_exact(&mut [0])?;
            }
        }
        return Ok(());
    }
    io::stdin().read_to_end(&mut data)?;
    let bytes = match std::env::args().nth(1).as_deref() {
        Some("apply") => diffy::apply_bytes(&before, &diffy::Patch::from_bytes(&data)?)?,
        Some("create") => diffy::create_patch_bytes(&before, &data).to_bytes(),
        _ => return Err("use apply or create".into()),
    };
    io::stdout().write_all(&bytes)?;
    Ok(())
}
