use std::io::{self, Write};
use std::time::Duration;

fn main() {
    let cwd = std::env::current_dir().unwrap();
    let scenario = cwd.file_name().unwrap().to_string_lossy();
    match scenario.as_ref() {
        "timeout" => {
            std::fs::write("query-pid", std::process::id().to_string()).unwrap();
            std::thread::sleep(Duration::from_secs(8));
            println!("# branch.head too-late");
        }
        "large" => {
            let mut stdout = io::stdout().lock();
            writeln!(stdout, "# branch.head large-fixture").unwrap();
            for i in 0..20_000 {
                if writeln!(stdout, "? untracked-{i:06}").is_err() {
                    break;
                }
            }
        }
        "old" => {
            std::fs::write("query-started", "").unwrap();
            std::thread::sleep(Duration::from_millis(400));
            println!("# branch.head obsolete-fixture");
        }
        "new" => println!("# branch.head current-fixture"),
        _ => std::process::exit(128),
    }
}
