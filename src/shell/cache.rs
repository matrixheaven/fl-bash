use super::*;

// A subshell inherits the current locations but must not modify its parent's table.
// Keep the search context with the table: local variables can change it without
// going through a global PATH assignment.
#[derive(Clone)]
pub(super) struct CmdCache {
    pub(super) path: Option<String>,
    pub(super) extensions: Option<String>,
    pub(super) self_sh: Option<String>,
    pub(super) relative_cwd: Option<PathBuf>,
    pub(super) paths: HashMap<String, PathBuf>,
}

impl Shell {
    pub fn clear_command_hash(&mut self) {
        self.command_cache = None;
    }

    pub(super) fn current_cache(&self) -> Option<&CmdCache> {
        let c = self.command_cache.as_deref()?;
        let matches_var = |name: &str, expected: Option<&str>| match self.lookup(name) {
            Some(Var { val: Value::Str(value), unset: false, .. }) => Some(value.as_str()) == expected,
            v => v.and_then(Var::scalar).as_deref() == expected,
        };
        (c.relative_cwd.as_ref().is_none_or(|cwd| *cwd == self.cwd)
            && matches_var("PATH", c.path.as_deref())
            && matches_var("FLASH_SH_SELF_SH", c.self_sh.as_deref())
            && (!path::IS_WIN || matches_var("PATHEXT", c.extensions.as_deref()))).then_some(c)
    }

    pub fn command_hash(&self) -> Option<&HashMap<String, PathBuf>> {
        self.current_cache().map(|c| &c.paths)
    }

    pub(super) fn cache_mut(&mut self) -> &mut CmdCache {
        if self.current_cache().is_none() {
            let path = self.get_str("PATH");
            let relative = split_path_list(path.as_deref().unwrap_or_default()).iter().any(|d| !std::path::Path::new(&path::to_native(d)).is_absolute());
            self.command_cache = Some(Arc::new(CmdCache {
                path,
                extensions: if path::IS_WIN { self.get_str("PATHEXT") } else { None },
                self_sh: self.get_str("FLASH_SH_SELF_SH"),
                relative_cwd: relative.then(|| self.cwd.clone()),
                paths: HashMap::default(),
            }));
        }
        Arc::make_mut(self.command_cache.as_mut().unwrap())
    }

    pub fn command_hash_mut(&mut self) -> &mut HashMap<String, PathBuf> {
        &mut self.cache_mut().paths
    }
}
