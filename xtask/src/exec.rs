//! Shared process execution boundary for `cargo mutate` and `cargo pbt`.
//!
//! Centralizes workspace root discovery, core-count worker sizing, Linux `systemd-run`
//! memory capping with `nice`, `sccache` detection, and dry-run command rendering.

use std::env;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::OnceLock;

/// Default memory cap enforced via `systemd-run --user --scope` on Linux hosts.
pub const DEFAULT_MEMORY_MAX: &str = "16G";

/// Default spellcheck dictionary path used by headless workspace tests.
pub const DEFAULT_DICT_DIR: &str = "/tmp/folio-dict-test";

/// Whether `RUSTC_WRAPPER=sccache` should be requested when `sccache` is on `PATH`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheMode {
    Enabled,
    Disabled,
}

/// Memory-capping policy for spawned test and mutation subprocesses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryCap {
    Limit(String),
    Disabled,
}

impl MemoryCap {
    /// Parses a CLI `--memory-max` value (`off` / `none` disables the cap).
    pub fn parse(raw: &str) -> Self {
        if raw.eq_ignore_ascii_case("off") || raw.eq_ignore_ascii_case("none") {
            Self::Disabled
        } else {
            Self::Limit(raw.to_owned())
        }
    }
}

/// Host capabilities probed once per xtask invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostCaps {
    pub cores: usize,
    pub cache_wrapper: DetectedWrapper,
    pub has_systemd_scope: bool,
    pub has_nice: bool,
}

/// How Cargo's `rustc-wrapper` is currently configured on the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectedWrapper {
    /// Cargo already has a configured `RUSTC_WRAPPER` or `build.rustc-wrapper` in config.
    InheritedFromCargo,
    /// No wrapper configured in Cargo, but `sccache` is available on `PATH`.
    SccacheOnPath,
    /// Neither a configured wrapper nor `sccache` on `PATH` was found.
    None,
}

impl HostCaps {
    /// Probes the current machine's core count and available execution wrappers.
    pub fn detect() -> Self {
        let cores = std::thread::available_parallelism()
            .map(std::num::NonZeroUsize::get)
            .unwrap_or(1);
        let cache_wrapper = if cargo_has_rustc_wrapper() {
            DetectedWrapper::InheritedFromCargo
        } else if binary_on_path("sccache") {
            DetectedWrapper::SccacheOnPath
        } else {
            DetectedWrapper::None
        };
        Self {
            cores,
            cache_wrapper,
            has_systemd_scope: probe_systemd_user_scope(),
            has_nice: cfg!(unix) && binary_on_path("nice"),
        }
    }
}

/// Pure, testable description of an external command with environment overrides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
    pub envs: Vec<(String, String)>,
    pub cwd: PathBuf,
}

impl CommandSpec {
    /// Creates a new command specification rooted at `cwd`.
    pub fn new(program: impl Into<String>, cwd: PathBuf) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            envs: Vec::new(),
            cwd,
        }
    }

    /// Appends one CLI argument.
    pub fn arg(&mut self, value: impl Into<String>) -> &mut Self {
        self.args.push(value.into());
        self
    }

    /// Appends an environment variable override.
    pub fn env(&mut self, key: impl Into<String>, value: impl Into<String>) -> &mut Self {
        self.envs.push((key.into(), value.into()));
        self
    }

    /// Wraps this command in `systemd-run` memory cap and `nice -n 15` when supported.
    pub fn wrap_for_host(self, caps: HostCaps, memory_cap: &MemoryCap) -> Self {
        let mut prefix: Vec<String> = Vec::new();
        if let MemoryCap::Limit(limit) = memory_cap
            && caps.has_systemd_scope
        {
            prefix.extend([
                "systemd-run".to_owned(),
                "--user".to_owned(),
                "--scope".to_owned(),
                "-q".to_owned(),
                "-p".to_owned(),
                format!("MemoryMax={limit}"),
                "-p".to_owned(),
                "MemorySwapMax=0".to_owned(),
                "--".to_owned(),
            ]);
        }
        if caps.has_nice {
            prefix.extend(["nice".to_owned(), "-n".to_owned(), "15".to_owned()]);
        }
        let Some((program, rest)) = prefix.split_first() else {
            return self;
        };
        let mut args = rest.to_vec();
        args.push(self.program);
        args.extend(self.args);
        Self {
            program: program.clone(),
            args,
            envs: self.envs,
            cwd: self.cwd,
        }
    }

    /// Formats the command and its explicit environment variables as a copyable preview.
    pub fn preview(&self) -> String {
        let mut parts = Vec::with_capacity(self.envs.len() + self.args.len() + 1);
        for (k, v) in &self.envs {
            parts.push(format!("{k}={}", shell_quote(v)));
        }
        parts.push(shell_quote(&self.program));
        for a in &self.args {
            parts.push(shell_quote(a));
        }
        parts.join(" ")
    }

    /// Executes the command inheriting stdio and converts its status into `ExitCode`.
    pub fn run_inherited(&self) -> Result<ExitCode, String> {
        let mut cmd = Command::new(&self.program);
        cmd.args(&self.args).current_dir(&self.cwd);
        for (k, v) in &self.envs {
            cmd.env(k, v);
        }
        let status = cmd
            .status()
            .map_err(|err| format!("failed to launch `{}`: {err}", self.program))?;
        Ok(status_to_exit_code(status.code()))
    }
}

/// Applies shared Folio test/build environment defaults (`FOLIO_DICT_DIR` and `sccache`).
///
/// When the host already configures `build.rustc-wrapper` (for example `~/.cargo/config.toml`),
/// `CacheMode::Enabled` leaves `RUSTC_WRAPPER` untouched so Cargo fingerprints stay identical
/// across `cargo test`, `cargo pbt`, and `cargo mutate`. Passing `--no-sccache` explicitly sets
/// `RUSTC_WRAPPER=""` to override host config.
pub fn apply_shared_env(
    spec: &mut CommandSpec,
    caps: HostCaps,
    cache_mode: CacheMode,
    disable_incremental_for_cache: bool,
) {
    if env::var_os("FOLIO_DICT_DIR").is_none() {
        spec.env("FOLIO_DICT_DIR", DEFAULT_DICT_DIR);
    }
    match cache_mode {
        CacheMode::Disabled => {
            spec.env("RUSTC_WRAPPER", "");
        }
        CacheMode::Enabled => {
            if caps.cache_wrapper == DetectedWrapper::SccacheOnPath {
                spec.env("RUSTC_WRAPPER", "sccache");
            }
            if disable_incremental_for_cache && caps.cache_wrapper != DetectedWrapper::None {
                spec.env("CARGO_INCREMENTAL", "0");
            }
        }
    }
}

fn cargo_has_rustc_wrapper() -> bool {
    if let Ok(val) = env::var("RUSTC_WRAPPER")
        && !val.trim().is_empty()
    {
        return true;
    }
    if let Ok(val) = env::var("CARGO_BUILD_RUSTC_WRAPPER")
        && !val.trim().is_empty()
    {
        return true;
    }
    let cargo_home = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")));
    let Some(home) = cargo_home else {
        return false;
    };
    for name in ["config.toml", "config"] {
        if let Ok(text) = std::fs::read_to_string(home.join(name))
            && text.lines().any(|line| {
                let t = line.trim();
                !t.starts_with('#') && t.starts_with("rustc-wrapper")
            })
        {
            return true;
        }
    }
    false
}

/// Locates the Folio workspace root directory containing the `[workspace]` `Cargo.toml`.
pub fn workspace_root() -> Result<PathBuf, String> {
    if let Ok(manifest_dir) = env::var("CARGO_MANIFEST_DIR") {
        let path = PathBuf::from(manifest_dir);
        if let Some(parent) = path.parent()
            && is_workspace_root(parent)
        {
            return Ok(parent.to_path_buf());
        }
    }
    let mut dir = env::current_dir().map_err(|err| format!("cannot read cwd: {err}"))?;
    loop {
        if is_workspace_root(&dir) {
            return Ok(dir);
        }
        if !dir.pop() {
            return Err("could not locate Folio workspace root Cargo.toml".to_owned());
        }
    }
}

fn is_workspace_root(dir: &Path) -> bool {
    let cargo_toml = dir.join("Cargo.toml");
    std::fs::read_to_string(cargo_toml)
        .map(|text| text.contains("[workspace]"))
        .unwrap_or(false)
}

/// Computes bounded parallel `cargo-mutants` worker count from host cores and mutant count.
pub fn compute_mutate_jobs(mutant_count: usize, cores: usize) -> usize {
    let hardware_cap = (cores / 2).max(1);
    let work_cap = mutant_count.div_ceil(25).max(1);
    hardware_cap.min(work_cap)
}

/// Computes `cargo-mutants --jobserver-tasks` from host core count.
pub fn compute_jobserver_tasks(cores: usize) -> usize {
    (cores / 2).max(1)
}

/// Returns a deterministic 16-hex-char FNV-1a key for stable cache/output subdirectories.
pub fn stable_run_key(parts: &[String]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for byte in part.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Formats a user-supplied filter expression into a valid `cargo nextest -E` clause.
///
/// Expressions that already use nextest filterset syntax (`test(...)`, `binary(...)`,
/// `package(...)`, `not ...`, or parenthesized boolean expressions) are wrapped as-is;
/// plain text is treated as a substring match `test(<expr>)`.
pub fn format_nextest_clause(raw: &str) -> String {
    let trimmed = raw.trim();
    let looks_like_dsl = trimmed.starts_with('(')
        || trimmed.starts_with("not ")
        || trimmed.contains("test(")
        || trimmed.contains("binary(")
        || trimmed.contains("package(")
        || trimmed.contains("all()")
        || trimmed.contains("none()");
    if looks_like_dsl {
        format!("({trimmed})")
    } else {
        format!("test({trimmed})")
    }
}

/// Combines non-empty nextest filter clauses with logical intersection (`&`).
pub fn combine_nextest_filters(clauses: &[String]) -> Option<String> {
    let active: Vec<&str> = clauses
        .iter()
        .map(String::as_str)
        .filter(|c| !c.trim().is_empty())
        .collect();
    if active.is_empty() {
        None
    } else if active.len() == 1 {
        Some(active[0].to_owned())
    } else {
        Some(
            active
                .iter()
                .map(|c| format!("({c})"))
                .collect::<Vec<_>>()
                .join(" & "),
        )
    }
}

/// Checks whether an executable exists on `PATH`.
pub fn binary_on_path(name: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
        let candidate = dir.join(name);
        candidate.is_file() && is_executable(&candidate)
    })
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

fn probe_systemd_user_scope() -> bool {
    if !cfg!(target_os = "linux") {
        return false;
    }
    static PROBED: OnceLock<bool> = OnceLock::new();
    *PROBED.get_or_init(|| {
        if !binary_on_path("systemd-run") {
            return false;
        }
        Command::new("systemd-run")
            .args(["--user", "--scope", "-q", "--", "true"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    })
}

/// Consumes the next CLI value for an option flag, returning a descriptive error if missing.
pub fn take_flag_value(args: &[String], idx: &mut usize, flag: &str) -> Result<String, String> {
    *idx += 1;
    args.get(*idx)
        .cloned()
        .ok_or_else(|| format!("missing value for `{flag}`"))
}

/// Parses a strictly positive `usize` option value.
pub fn parse_positive_usize(raw: &str, flag: &str) -> Result<usize, String> {
    let parsed: usize = raw
        .parse()
        .map_err(|_| format!("invalid integer `{raw}` for `{flag}`"))?;
    if parsed == 0 {
        return Err(format!("`{flag}` must be at least 1"));
    }
    Ok(parsed)
}

/// Parses a non-negative `u32` option value.
pub fn parse_u32(raw: &str, flag: &str) -> Result<u32, String> {
    raw.parse()
        .map_err(|_| format!("invalid integer `{raw}` for `{flag}`"))
}

fn status_to_exit_code(code: Option<i32>) -> ExitCode {
    match code {
        Some(0) => ExitCode::SUCCESS,
        Some(n) if (1..=255).contains(&n) => ExitCode::from(n as u8),
        _ => ExitCode::from(1),
    }
}

fn shell_quote(raw: &str) -> String {
    let safe = !raw.is_empty()
        && raw.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'-' | b'_' | b':' | b'=')
        });
    if safe {
        raw.to_owned()
    } else {
        format!("'{}'", raw.replace('\'', "'\\''"))
    }
}

/// Extracts `OsStr` basename safely as UTF-8 when valid.
pub fn file_stem_str(path: &Path) -> Option<String> {
    path.file_stem().and_then(OsStr::to_str).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_sizing_scales_with_cores_and_caps_by_mutant_count() {
        assert_eq!(compute_mutate_jobs(400, 32), 16);
        assert_eq!(compute_mutate_jobs(233, 32), 10);
        assert_eq!(compute_mutate_jobs(40, 32), 2);
        assert_eq!(compute_mutate_jobs(10, 32), 1);
        assert_eq!(compute_mutate_jobs(200, 4), 2);
        assert_eq!(compute_jobserver_tasks(32), 16);
        assert_eq!(compute_jobserver_tasks(1), 1);
    }

    #[test]
    fn wrap_for_host_adds_systemd_and_nice_only_when_supported() {
        let base = CommandSpec::new("cargo", PathBuf::from("/repo"));
        let linux_caps = HostCaps {
            cores: 32,
            cache_wrapper: DetectedWrapper::InheritedFromCargo,
            has_systemd_scope: true,
            has_nice: true,
        };
        let wrapped = base
            .clone()
            .wrap_for_host(linux_caps, &MemoryCap::Limit("16G".to_owned()));
        assert_eq!(wrapped.program, "systemd-run");
        assert!(wrapped.args.contains(&"MemoryMax=16G".to_owned()));
        assert!(wrapped.args.contains(&"nice".to_owned()));
        assert_eq!(wrapped.args.last().map(String::as_str), Some("cargo"));

        let unwrapped = base.wrap_for_host(linux_caps, &MemoryCap::Disabled);
        assert_eq!(unwrapped.program, "nice");
    }

    #[test]
    fn nextest_filter_composition_preserves_dsl_and_wraps_plain_substrings() {
        assert_eq!(format_nextest_clause("screenplay"), "test(screenplay)");
        assert_eq!(
            format_nextest_clause("test(a) | test(b)"),
            "(test(a) | test(b))"
        );
        let combined = combine_nextest_filters(&[
            "not test(/soak/)".to_owned(),
            format_nextest_clause("screenplay"),
        ]);
        assert_eq!(
            combined.as_deref(),
            Some("(not test(/soak/)) & (test(screenplay))")
        );
    }

    #[test]
    fn stable_run_key_is_deterministic_and_distinguishes_inputs() {
        let a = stable_run_key(&["folio-ui".to_owned(), "a.rs".to_owned()]);
        let b = stable_run_key(&["folio-ui".to_owned(), "a.rs".to_owned()]);
        let c = stable_run_key(&["folio-ui".to_owned(), "b.rs".to_owned()]);
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.len(), 16);
    }

    #[test]
    fn shared_env_preserves_host_wrapper_and_clears_it_on_disable() {
        let inherited = HostCaps {
            cores: 16,
            cache_wrapper: DetectedWrapper::InheritedFromCargo,
            has_systemd_scope: false,
            has_nice: false,
        };
        let mut enabled_spec = CommandSpec::new("cargo", PathBuf::from("/repo"));
        apply_shared_env(&mut enabled_spec, inherited, CacheMode::Enabled, true);
        assert!(!enabled_spec.envs.iter().any(|(k, _)| k == "RUSTC_WRAPPER"));
        assert!(
            enabled_spec
                .envs
                .contains(&("CARGO_INCREMENTAL".to_owned(), "0".to_owned()))
        );

        let mut disabled_spec = CommandSpec::new("cargo", PathBuf::from("/repo"));
        apply_shared_env(&mut disabled_spec, inherited, CacheMode::Disabled, true);
        assert!(
            disabled_spec
                .envs
                .contains(&("RUSTC_WRAPPER".to_owned(), String::new()))
        );
        assert!(
            !disabled_spec
                .envs
                .iter()
                .any(|(k, _)| k == "CARGO_INCREMENTAL")
        );
    }
}
