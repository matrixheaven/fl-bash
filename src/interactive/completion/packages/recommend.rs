//! Explicit, read-only discovery. Only confirmation enters the install transaction.
use super::*;
use std::io::{stderr, stdin, stdout};

pub(super) fn directories(
    path: &std::ffi::OsStr,
) -> (BTreeSet<PathBuf>, BTreeMap<&'static str, usize>) {
    let mut dirs = BTreeSet::new();
    let mut skipped = BTreeMap::new();
    for p in std::env::split_paths(path) {
        let s = p.to_string_lossy();
        let why = if s.is_empty() {
            "empty"
        } else if s.starts_with("//") || s.starts_with(r"\\") {
            "share"
        } else if !p.is_absolute() {
            "relative"
        } else if let Some(d) = local(&p).filter(|d| d.is_dir()) {
            dirs.insert(d);
            continue;
        } else {
            "unavailable-or-nonlocal"
        };
        *skipped.entry(why).or_default() += 1;
    }
    (dirs, skipped)
}
pub(super) fn found(dirs: &BTreeSet<PathBuf>, exts: &[String], name: &str) -> bool {
    dirs.iter().any(|d| {
        exts.iter().any(|ext| {
            let file = d.join(format!("{name}{ext}"));
            let Ok(m) = fs::symlink_metadata(file) else {
                return false;
            };
            if !m.is_file() {
                return false;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                m.permissions().mode() & 0o111 != 0
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                m.file_attributes() & 0x400 == 0
            }
        })
    })
}
pub(super) fn state(root: &Path, idx: &Index, i: &Item) -> &'static str {
    let k = &i.m.name;
    if idx.revoked.contains(&i.hash) {
        "revoked"
    } else if !i.m.compatible() {
        "incompatible"
    } else if user(root, k) {
        "user"
    } else if let Some(e) = idx.rows.get(k) {
        if !e.enabled {
            "disabled"
        } else if e.pin {
            "pinned"
        } else {
            "installed"
        }
    } else if catalog::builtin(k).is_some() {
        "builtin"
    } else {
        "available"
    }
}
pub(super) fn run(root: &Path, dir: &Path, idx: Index, args: &[String]) -> Result<String> {
    let flag = |s: &str| args.iter().any(|v| v == s);
    if args
        .iter()
        .any(|v| !matches!(v.as_str(), "--json" | "--select" | "--all" | "--details"))
        || flag("--json") && flag("--select")
        || flag("--details") && (flag("--json") || flag("--select"))
    {
        return Err("recommend [--all] [--json | --select | --details]".into());
    }
    let catalog = idx.catalog(dir).map_err(|e| format!("{e}, {REFRESH}"))?;
    catalog.current()?;
    let (dirs, skip) = directories(&std::env::var_os("PATH").unwrap_or_default());
    #[cfg(windows)]
    let exts: Vec<_> = std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
        .split(';')
        .filter(|s| {
            s.starts_with('.')
                && s.len() > 1
                && s.len() <= 16
                && s[1..].bytes().all(|b| b.is_ascii_alphanumeric())
        })
        .map(str::to_owned)
        .collect();
    #[cfg(unix)]
    let exts = vec![String::new()];
    let mut rows = Vec::new();
    let mut choices = Vec::new();
    let mut groups = BTreeMap::<&str, Vec<&str>>::new();
    let mut unique = BTreeMap::new();
    for i in &catalog.items {
        unique.insert(&i.m.name, i);
    }
    for (k, last) in unique {
        if !found(&dirs, &exts, k) {
            continue;
        }
        let i = catalog.select(k, None).unwrap_or(last);
        let m = &i.m;
        let why = state(root, &idx, i);
        if why == "available" {
            choices.push(i)
        } else if !flag("--all") {
            continue;
        }
        if flag("--json") {
            rows.push(format!(
                r#"{{"command":{},"group":{},"source":"official","version":{},"bytes":{},"platform":{},"tool":{},"limits":{},"reason":{}}}"#,
                json(k),json(&m.group),json(&m.ver),i.size,json(&m.platform),json(&m.tool),json(&m.limits),json(why)
            ));
        } else {
            if flag("--details") {
                rows.push(format!("{k}  {}  {}  {}", m.ver, m.tool, if crate::messages::zh() { &m.limits } else { super::super::labels::english(&m.limits) }));
            }
            let section = match why {
                "user" => crate::messages::tr("自定义规则", "Custom"),
                "builtin" => crate::messages::tr("已有内置", "Built-in"),
                "installed" => crate::messages::tr("已安装", "Installed"),
                "disabled" => crate::messages::tr("已停用", "Disabled"),
                "pinned" => crate::messages::tr("已固定", "Pinned"),
                "revoked" => crate::messages::tr("已撤销", "Revoked"),
                "incompatible" => crate::messages::tr("不兼容", "Unsupported"),
                _ => group(&m.group),
            };
            groups.entry(section).or_default().push(k);
        }
    }
    if flag("--json") {
        return Ok(format!(
            r#"{{"recommendations":[{}],"skipped":{{{}}}}}"#,
            rows.join(","),
            skip.iter()
                .map(|(k, v)| format!("{}:{v}", json(k)))
                .collect::<Vec<_>>()
                .join(",")
        ));
    }
    if flag("--details") {
        for (reason, count) in skip {
            let label = match reason {
                "empty" => crate::messages::tr("空目录项", "Empty entries"),
                "relative" => crate::messages::tr("相对目录", "Relative directories"),
                "share" => crate::messages::tr("网络共享", "Network shares"),
                _ => crate::messages::tr("不可访问、链接或非本地目录", "Unavailable, linked or nonlocal directories"),
            };
            rows.push(format!("{}  {label}  {count}", crate::messages::tr("跳过", "Skipped")));
        }
        return Ok(rows.join("\n"));
    }
    let handles = crate::shell::Io::from_std();
    let fd = handles.get_fd(2);
    if flag("--select")
        && !choices.is_empty()
        && stdin().is_terminal()
        && stdout().is_terminal()
        && stderr().is_terminal()
        && (cfg!(windows) || std::env::var("TERM").as_deref() != Ok("dumb"))
    {
        if let Some(screen) = fd.and_then(Screen::open) {
            return select(root, dir, idx, &dirs, &exts, &choices, screen);
        }
    }
    let width = handles
        .get_fd(1)
        .and_then(crate::interactive::window_size)
        .map_or(80, |(_, w)| w as usize)
        .clamp(20, 90)
        - 1;
    Ok(summary(&groups, choices.len(), width))
}

fn group(g: &str) -> &str {
    match g {
        "ai" => crate::messages::tr("AI 工具", "AI tools"),
        "backend" => crate::messages::tr("后端", "Backend"),
        "build" => crate::messages::tr("构建", "Build"),
        "cloud" => crate::messages::tr("云服务", "Cloud"),
        "containers" => crate::messages::tr("容器", "Containers"),
        "cpp" => "C/C++",
        "database" => crate::messages::tr("数据库", "Databases"),
        "frontend" => crate::messages::tr("前端", "Frontend"),
        "media" => crate::messages::tr("多媒体", "Media"),
        "mobile" => crate::messages::tr("移动开发", "Mobile"),
        "python" => "Python",
        "rust" => "Rust",
        "terminal" => crate::messages::tr("终端", "Terminal"),
        "tools" => crate::messages::tr("常用工具", "Tools"),
        "web" => "Web",
        "windows" => "Windows",
        "windows-dev" => crate::messages::tr("系统管理", "System"),
        _ => g,
    }
}

fn summary(groups: &BTreeMap<&str, Vec<&str>>, count: usize, width: usize) -> String {
    use unicode_width::UnicodeWidthStr;
    let mut lines = vec![if count == 0 {
        crate::messages::tr("暂无可新增的补全包", "No new completions available").into()
    } else {
        if crate::messages::zh() {
            format!("可为本机的 {count} 个命令添加补全\n")
        } else {
            format!("Commands with available completions: {count}\n")
        }
    }];
    for (label, names) in groups {
        let mut line = format!(
            "  {label}{}",
            " ".repeat(12usize.saturating_sub(label.width()))
        );
        let mut first = true;
        for name in names {
            if !first && line.width() + 2 + name.width() > width {
                lines.push(line);
                line = " ".repeat(14);
                first = true;
            }
            if !first {
                line.push_str("  ");
            }
            line.push_str(name);
            first = false;
        }
        lines.push(line);
    }
    if count > 0 {
        lines.push(
            crate::messages::tr(
                "\n选择安装  fsh --completions recommend --select",
                "\nChoose packages  fsh --completions recommend --select",
            )
            .into(),
        );
    }
    lines.join("\n")
}

// Keep the caller's scrollback intact, including on cancellation and errors.
struct Screen<'a>(&'a crate::shell::Fd);
impl<'a> Screen<'a> {
    fn open(fd: &'a crate::shell::Fd) -> Option<Self> {
        crate::interactive::window_size(fd)?;
        let screen = Self(fd);
        screen.send("\x1b[?1049h\x1b[?25l").ok()?;
        Some(screen)
    }
    fn send(&self, s: &str) -> Result<()> {
        #[cfg(windows)]
        if crate::interactive::write_vt(self.0, s) == Some(true) {
            Ok(())
        } else {
            Err(crate::messages::tr("无法绘制选择菜单", "Could not draw the selection menu").into())
        }
        #[cfg(unix)]
        {
            let mut out = stderr().lock();
            out.write_all(s.as_bytes())
                .and_then(|_| out.flush())
                .map_err(io)
        }
    }
    fn draw(
        &self,
        items: &[&Item],
        pos: usize,
        picked: &BTreeSet<String>,
        total: Option<usize>,
    ) -> Result<bool> {
        let (h, w) = crate::interactive::window_size(self.0).ok_or(crate::messages::tr(
            "无法读取终端大小",
            "Could not read terminal size",
        ))?;
        let visible = h >= 3
            && w >= 19
            && (total.is_none()
                || (w >= 30 && items.iter().all(|i| i.m.name.len() + 3 <= w as usize)));
        if visible {
            self.send(&frame(items, pos, picked, total, h as usize, w as usize))?;
        } else {
            self.send(&format!(
                "\x1b[H{}\x1b[J",
                clip(
                    crate::messages::tr("请放大窗口或按 Esc", "Resize or Esc"),
                    w as usize - 1
                )
            ))?;
        }
        Ok(visible)
    }
}
impl Drop for Screen<'_> {
    fn drop(&mut self) {
        let _ = self.send("\x1b[0m\x1b[?1049l\x1b[?25h");
    }
}

fn clip(s: &str, width: usize) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    use unicode_width::UnicodeWidthStr;
    let mut text = String::new();
    let mut used = 0;
    for g in s.graphemes(true) {
        if g.chars().any(char::is_control) {
            continue;
        }
        used += g.width();
        if used > width {
            break;
        }
        text.push_str(g);
    }
    text
}

fn frame(
    items: &[&Item],
    pos: usize,
    picked: &BTreeSet<String>,
    total: Option<usize>,
    height: usize,
    cols: usize,
) -> String {
    let width = cols.saturating_sub(1);
    let mut out = String::from("\x1b[H");
    let mut row = 0;
    let mut line = |text: &str, active: bool| {
        if row >= height {
            return;
        }
        if row > 0 {
            out.push_str("\r\n");
        }
        if active {
            out.push_str("\x1b[7m");
        }
        out.push_str(&clip(text, width));
        out.push_str("\x1b[0m\x1b[K");
        row += 1;
    };
    {
        let n = items.len();
        let cap = (height - 2).min(12).min(n);
        let start = pos.saturating_sub(cap / 2).min(n - cap);
        let col = items
            .iter()
            .map(|i| i.m.name.len())
            .max()
            .unwrap_or(0)
            .min(20);
        if let Some(bytes) = total {
            if width < 48 {
                line(
                    &(if crate::messages::zh() {
                        format!("下载及新增 {bytes} B")
                    } else {
                        format!("Download {bytes} B")
                    }),
                    false,
                );
            } else {
                line(
                    &(if crate::messages::zh() {
                        format!("安装 {} 项   下载 {bytes} B   磁盘 +{bytes} B", n)
                    } else {
                        format!("Install {}   Download {bytes} B   Disk +{bytes} B", n)
                    }),
                    false,
                );
            }
        } else {
            line(
                &(if crate::messages::zh() {
                    format!("已选 {}   {}/{}   推荐补全", picked.len(), pos + 1, n)
                } else {
                    format!(
                        "Selected {}   {}/{}   Recommended completions",
                        picked.len(),
                        pos + 1,
                        n
                    )
                }),
                false,
            );
        }
        for (j, i) in items.iter().enumerate().skip(start).take(cap) {
            let m = &i.m;
            let mark = if j == pos { ">" } else { " " };
            let text = if total.is_some() {
                format!("{mark} {:col$}   {}   {} B", m.name, m.ver, i.size)
            } else {
                let tick = if picked.contains(&m.name) { "x" } else { " " };
                format!(
                    "{mark} [{tick}] {:col$}   {}",
                    m.name,
                    localized(&m.description)
                )
            };
            line(&text, j == pos);
        }
        let help = match (total, width) {
            (Some(_), 0..=39) => crate::messages::tr("Y 安装  Esc 取消", "Y Install  Esc Cancel"),
            (Some(_), _) => crate::messages::tr(
                "Y 确认安装   N 返回   Esc 取消   ↑↓ 浏览",
                "Y Install  N Back  Esc Cancel  ↑↓ Move",
            ),
            (None, 0..=26) => crate::messages::tr("空格选 回车 Esc", "Space  Enter  Esc"),
            (None, 27..=39) => {
                crate::messages::tr("空格选  回车预览  Esc 退出", "Space Pick  Enter View  Esc")
            }
            (None, _) => crate::messages::tr(
                "↑↓ 移动  空格勾选  回车预览  Esc 取消",
                "↑↓ Move  Space Pick  Enter View  Esc Cancel",
            ),
        };
        line(help, false);
    }
    out.push_str("\x1b[J");
    out
}

fn select(
    root: &Path,
    dir: &Path,
    idx: Index,
    dirs: &BTreeSet<PathBuf>,
    exts: &[String],
    choices: &[&Item],
    screen: Screen<'_>,
) -> Result<String> {
    let mut pos = 0;
    let mut picked = BTreeSet::new();
    let (preview, names) = 'choose: loop {
        let visible = screen.draw(choices, pos, &picked, None)?;
        let name = &choices[pos].m.name;
        match key()? {
            27 | 3 => {
                return Ok(crate::messages::tr(
                    "已取消，未安装补全包",
                    "Canceled. No packages installed.",
                )
                .into())
            }
            _ if !visible => continue,
            b'A' => pos = (pos + choices.len() - 1) % choices.len(),
            b'B' => pos = (pos + 1) % choices.len(),
            b' ' => {
                if !picked.insert(name.clone()) {
                    picked.remove(name);
                }
            }
            b'\r' | b'\n' => {
                let selected: Vec<_> = choices
                    .iter()
                    .copied()
                    .filter(|i| {
                        if picked.is_empty() {
                            i.m.name == *name
                        } else {
                            picked.contains(&i.m.name)
                        }
                    })
                    .collect();
                let names: Vec<_> = selected.iter().map(|i| i.m.name.clone()).collect();
                let preview = install(root, dir, idx.clone(), "install", options(&names, true))?;
                let total = selected
                    .iter()
                    .filter(|i| {
                        !read(&dir.join(&i.hash), LIMIT)
                            .is_ok_and(|s| digest(s.as_bytes()) == i.hash)
                    })
                    .map(|i| i.size)
                    .sum();
                let mut at = 0;
                loop {
                    let visible = screen.draw(&selected, at, &picked, Some(total))?;
                    match key()? {
                        b'y' | b'Y' if visible => break 'choose (preview, names),
                        b'A' => at = (at + selected.len() - 1) % selected.len(),
                        b'B' => at = (at + 1) % selected.len(),
                        b'n' | b'N' | 8 | 127 => continue 'choose,
                        27 | 3 | b'\r' | b'\n' => {
                            return Ok(crate::messages::tr(
                                "已取消，未安装补全包",
                                "Canceled. No packages installed.",
                            )
                            .into())
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    };
    drop(screen);
    if Index::load(dir)? != idx
        || names.iter().any(|k| user(root, k) || !found(dirs, exts, k))
        || install(root, dir, idx.clone(), "install", options(&names, true))? != preview
    {
        return Err(crate::messages::tr(
            "选项已变化，请重新运行 recommend --select",
            "Selection changed. Run recommend --select again.",
        )
        .into());
    }
    install(root, dir, idx, "install", options(&names, false))?;
    Ok(format!(
        "{} {}  {}",
        crate::messages::tr("已安装", "Installed"),
        names.len(),
        names.join("  ")
    ))
}

fn options(names: &[String], dry: bool) -> Options {
    Options {
        names: names.to_vec(),
        yes: true,
        new_only: true,
        dry,
        ..Default::default()
    }
}
#[cfg(windows)]
fn key() -> Result<u8> {
    extern "C" {
        fn _getch() -> i32;
    }
    Ok(unsafe {
        match _getch() {
            0 | 224 => match _getch() {
                72 => 65,
                80 => 66,
                _ => 0,
            },
            v => v as u8,
        }
    })
}
#[cfg(unix)]
fn key() -> Result<u8> {
    unsafe {
        let mut old = std::mem::zeroed();
        if libc::tcgetattr(0, &mut old) != 0 {
            return Err("cannot read terminal".into());
        }
        let mut raw = old;
        raw.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
        raw.c_cc[libc::VMIN] = 0;
        raw.c_cc[libc::VTIME] = 1;
        if libc::tcsetattr(0, libc::TCSANOW, &raw) != 0 {
            return Err("cannot enter selection".into());
        }
        let read = || {
            let mut c = 0u8;
            match libc::read(0, (&mut c as *mut u8).cast(), 1) {
                1 => Some(c),
                0 => None,
                _ => Some(27),
            }
        };
        let mut c = loop {
            if let Some(c) = read() {
                break c;
            }
        };
        if c == 27 && matches!(read(), Some(b'[' | b'O')) {
            c = read().unwrap_or(27)
        }
        libc::tcsetattr(0, libc::TCSANOW, &old);
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_report_and_menu_width() {
        let groups = BTreeMap::from([("常用工具", vec!["bat", "rg", "ssh"])]);
        let text = summary(&groups, 3, 22);
        assert!(text.contains("bat  rg\n              ssh"));
        assert!(!text.contains("PATH"));
        assert_eq!(clip("a中e\u{301}文", 4), "a中e\u{301}");
        assert_eq!(clip("a\r\n中\x1b", 3), "a中");
    }
}
