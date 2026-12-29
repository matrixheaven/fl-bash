use std::{env, fmt::Write as _};

fn main() {
    let mut args = env::args_os();
    let name = args.next().unwrap_or_default();
    let name = std::path::Path::new(&name)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy();
    // A private console lets the parent exercise CP936 without touching its console.
    if name == "cp936" {
        #[link(name = "kernel32")]
        extern "system" {
            fn SetConsoleOutputCP(code: u32) -> i32;
        }
        assert_ne!(unsafe { SetConsoleOutputCP(936) }, 0);
        let exe = args.next().unwrap();
        let code = std::process::Command::new(exe)
            .args(args)
            .status()
            .unwrap()
            .code()
            .unwrap();
        std::process::exit(code);
    }
    if name == "cwdprobe" {
        println!("{}", env::current_dir().unwrap().display());
        for var in ["PWD", "OLDPWD"] {
            println!("{}", env::var(var).unwrap());
        }
        return;
    }
    if name == "countprobe" {
        println!("{}", args.len());
    }
    let mut out = format!("{name}\n");
    for arg in args {
        let s = arg.to_string_lossy();
        for byte in s.as_bytes() {
            write!(out, "{byte:02x}").unwrap();
        }
        out.push('\n');
    }
    print!("{out}");
    if let Ok(code) = env::var("PROBE_EXIT") {
        std::process::exit(code.parse().unwrap());
    }
}
