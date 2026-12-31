//! Offline process-tree and output-limit fixture. Only runs in disposable repositories.
use std::{env, fs, process::Command, thread::sleep, time::Duration};
fn main() {
    let delay = Duration::from_secs(3);
    if let Some(arg) = env::args().nth(1) {
        if arg == "--list" {
            use std::io::Write;
            assert_eq!(env::args().nth(2).unwrap(), "--quiet");
            std::io::stdout().write_all(&"Demo OS\r\n".encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>()).unwrap();
            return;
        }
        if arg == "--host" {
            assert!(env::args().nth(2).unwrap().starts_with(if cfg!(windows) {"npipe:"} else {"unix:"}));
            println!("worker");
            return;
        }
        if arg == "child" {
            fs::write("child", std::process::id().to_string()).unwrap();
            sleep(Duration::from_millis(650));
            fs::write("leaked", "").unwrap();
            return;
        }
    }
    assert_eq!(env::var("GIT_NO_LAZY_FETCH").unwrap(), "1");
    assert_eq!(env::var("GIT_ALLOW_PROTOCOL").unwrap(), "");
    assert!(env::var_os("GIT_SSH").is_none());
    assert!(env::args().any(|v| v == "for-each-ref"));
    fs::write("called", std::process::id().to_string()).unwrap();
    match fs::read_to_string("mode").unwrap().as_str() {
        "flood" => {
            println!("refs/heads/wrong");
            eprint!("{}", "x".repeat(65536));
        }
        "child" | "slow" => {
            let mut child = Command::new(env::current_exe().unwrap())
                .arg("child")
                .spawn()
                .unwrap();
            if fs::read_to_string("mode").unwrap() == "slow" {
                sleep(delay);
                let _ = child.wait();
            } else {
                while !std::path::Path::new("child").exists() {
                    sleep(Duration::from_millis(2))
                }
            }
        }
        _ => println!("refs/heads/{}", fs::read_to_string("mode").unwrap()),
    }
}
