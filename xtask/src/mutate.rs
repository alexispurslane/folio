//! `cargo mutate`: bounded, hardware-scaled mutation testing over `cargo-mutants`.
//!
//! Performs a fast `--list --json` pre-flight to infer mutated packages and choose between
//! `--in-place` (for small runs up to 25 mutants) and bounded `-j` + `sccache` workers,
//! excludes multi-second 50k/200k-block torture tests unless `--include-slow` is passed,
//! and writes outputs under `target/mutants-out/<key>` so repo roots stay clean.

use crate::exec::{
    CacheMode, CommandSpec, HostCaps, MemoryCap, apply_shared_env, combine_nextest_filters,
    compute_jobserver_tasks, compute_mutate_jobs, format_nextest_clause, parse_positive_usize,
    stable_run_key, take_flag_value, workspace_root,
};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Instant;

/// Mutant count threshold at or below which `--in-place` skips parallel worker warm-up.
pub const IN_PLACE_THRESHOLD: usize = 25;

/// Default nextest exclusion expression skipping 50k/200k-block and soak torture tests.
pub const DEFAULT_SLOW_TEST_EXCLUSION: &str =
    "not test(/large_manuscript_scrolling_down|fifty_thousand_blocks|_soak|200_000|50_000/)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MutateAction {
    Run,
    DryRun,
    List,
    Help,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkerMode {
    Auto,
    InPlace,
    Parallel(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SlowTests {
    Exclude,
    Include,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetFilter {
    All,
    LibOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MutateArgs {
    action: MutateAction,
    worker_mode: WorkerMode,
    slow_tests: SlowTests,
    target_filter: TargetFilter,
    cache_mode: CacheMode,
    memory_cap: MemoryCap,
    iterate: bool,
    files: Vec<String>,
    diff_rev: Option<String>,
    packages: Vec<String>,
    test_packages: Vec<String>,
    tests: Vec<String>,
    regexes: Vec<String>,
    exclude_regexes: Vec<String>,
    nextest_filter: Option<String>,
    exclude_tests: Vec<String>,
    jobserver_tasks: Option<usize>,
    timeout_secs: Option<usize>,
    baseline: Option<String>,
}

impl Default for MutateArgs {
    fn default() -> Self {
        Self {
            action: MutateAction::Run,
            worker_mode: WorkerMode::Auto,
            slow_tests: SlowTests::Exclude,
            target_filter: TargetFilter::All,
            cache_mode: CacheMode::Enabled,
            memory_cap: MemoryCap::Limit(crate::exec::DEFAULT_MEMORY_MAX.to_owned()),
            iterate: false,
            files: Vec::new(),
            diff_rev: None,
            packages: Vec::new(),
            test_packages: Vec::new(),
            tests: Vec::new(),
            regexes: Vec::new(),
            exclude_regexes: Vec::new(),
            nextest_filter: None,
            exclude_tests: Vec::new(),
            jobserver_tasks: None,
            timeout_secs: None,
            baseline: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ListedMutant {
    package: String,
    name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ResolvedStrategy {
    InPlace,
    Parallel { jobs: usize, jobserver_tasks: usize },
}

/// Entry point for `cargo mutate`.
pub fn run(raw_args: &[String]) -> Result<ExitCode, String> {
    let args = parse_args(raw_args)?;
    if args.action == MutateAction::Help {
        print_help();
        return Ok(ExitCode::SUCCESS);
    }

    let root = workspace_root()?;
    let caps = HostCaps::detect();
    let run_key = compute_run_key(&args);
    let out_parent = root.join("target").join("mutants-out").join(&run_key);
    let diff_file = prepare_diff_file(&root, &out_parent, args.diff_rev.as_deref())?;

    let mutants = list_mutants(&root, &args, diff_file.as_deref())?;
    if mutants.is_empty() {
        println!("0 mutants match selection.");
        return Ok(ExitCode::SUCCESS);
    }

    let inferred_packages = infer_packages(&args, &mutants);
    if args.action == MutateAction::List {
        print_mutant_list(&mutants, &inferred_packages);
        return Ok(ExitCode::SUCCESS);
    }

    let strategy = choose_strategy(args.worker_mode, mutants.len(), caps.cores, args.jobserver_tasks);
    let plan = MutatePlan {
        root: &root,
        out_parent: &out_parent,
        args: &args,
        inferred_packages: &inferred_packages,
        diff_file: diff_file.as_deref(),
        strategy: &strategy,
        caps,
    };
    let spec = build_mutate_command(&plan);

    print_banner(&mutants, &inferred_packages, &strategy, &out_parent, &spec);
    if args.action == MutateAction::DryRun {
        return Ok(ExitCode::SUCCESS);
    }

    fs::create_dir_all(&out_parent)
        .map_err(|err| format!("failed to create {}: {err}", out_parent.display()))?;
    let started = Instant::now();
    let exit_code = spec.run_inherited()?;
    print_summary(&out_parent.join("mutants.out"), started.elapsed());
    Ok(exit_code)
}

fn parse_args(raw: &[String]) -> Result<MutateArgs, String> {
    let mut out = MutateArgs::default();
    let mut i = 0;
    while i < raw.len() {
        let flag = raw[i].as_str();
        match flag {
            "-h" | "--help" => {
                out.action = MutateAction::Help;
                return Ok(out);
            }
            "--dry-run" => out.action = MutateAction::DryRun,
            "--list" => out.action = MutateAction::List,
            "--in-place" => out.worker_mode = WorkerMode::InPlace,
            "--include-slow" => out.slow_tests = SlowTests::Include,
            "--lib" => out.target_filter = TargetFilter::LibOnly,
            "--iterate" => out.iterate = true,
            "--no-sccache" => out.cache_mode = CacheMode::Disabled,
            "-f" | "--file" => out.files.push(take_flag_value(raw, &mut i, flag)?),
            "--diff" => out.diff_rev = Some(take_flag_value(raw, &mut i, flag)?),
            "-p" | "--package" => out.packages.push(take_flag_value(raw, &mut i, flag)?),
            "--test-package" => out.test_packages.push(take_flag_value(raw, &mut i, flag)?),
            "--test" => out.tests.push(take_flag_value(raw, &mut i, flag)?),
            "-F" | "--re" => out.regexes.push(take_flag_value(raw, &mut i, flag)?),
            "-E" | "--exclude-re" => out.exclude_regexes.push(take_flag_value(raw, &mut i, flag)?),
            "--filter" => out.nextest_filter = Some(take_flag_value(raw, &mut i, flag)?),
            "--exclude-test" => out.exclude_tests.push(take_flag_value(raw, &mut i, flag)?),
            "-j" | "--jobs" => {
                let val = take_flag_value(raw, &mut i, flag)?;
                out.worker_mode = WorkerMode::Parallel(parse_positive_usize(&val, flag)?);
            }
            "--jobserver-tasks" => {
                let val = take_flag_value(raw, &mut i, flag)?;
                out.jobserver_tasks = Some(parse_positive_usize(&val, flag)?);
            }
            "--timeout" => {
                let val = take_flag_value(raw, &mut i, flag)?;
                out.timeout_secs = Some(parse_positive_usize(&val, flag)?);
            }
            "--baseline" => out.baseline = Some(take_flag_value(raw, &mut i, flag)?),
            "--memory-max" => {
                let val = take_flag_value(raw, &mut i, flag)?;
                out.memory_cap = MemoryCap::parse(&val);
            }
            other => {
                return Err(format!(
                    "unknown `cargo mutate` option `{other}` (run `cargo mutate --help`)"
                ));
            }
        }
        i += 1;
    }
    Ok(out)
}

fn prepare_diff_file(
    root: &Path,
    out_parent: &Path,
    diff_rev: Option<&str>,
) -> Result<Option<PathBuf>, String> {
    let Some(rev) = diff_rev else {
        return Ok(None);
    };
    let output = Command::new("git")
        .args(["diff", rev])
        .current_dir(root)
        .output()
        .map_err(|err| format!("failed to run `git diff {rev}`: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("`git diff {rev}` failed: {}", stderr.trim()));
    }
    fs::create_dir_all(out_parent)
        .map_err(|err| format!("failed to create {}: {err}", out_parent.display()))?;
    let diff_path = out_parent.join("selection.diff");
    fs::write(&diff_path, &output.stdout)
        .map_err(|err| format!("failed to write {}: {err}", diff_path.display()))?;
    Ok(Some(diff_path))
}

fn list_mutants(
    root: &Path,
    args: &MutateArgs,
    diff_file: Option<&Path>,
) -> Result<Vec<ListedMutant>, String> {
    let mut cmd = Command::new("cargo");
    cmd.args(["mutants", "--list", "--json"]).current_dir(root);
    append_selection_args(&mut cmd, args, diff_file);
    let output = cmd
        .output()
        .map_err(|err| format!("failed to run `cargo mutants --list --json`: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "`cargo mutants --list --json` failed: {}",
            stderr.trim()
        ));
    }
    let stdout = String::from_utf8(output.stdout)
        .map_err(|err| format!("non-UTF-8 output from `cargo mutants --list --json`: {err}"))?;
    Ok(parse_listed_mutants_json(&stdout))
}

fn append_selection_args(cmd: &mut Command, args: &MutateArgs, diff_file: Option<&Path>) {
    for pkg in &args.packages {
        cmd.args(["-p", pkg]);
    }
    for file in &args.files {
        cmd.args(["-f", file]);
    }
    if let Some(diff) = diff_file {
        cmd.arg("--in-diff").arg(diff);
    }
    for re in &args.regexes {
        cmd.args(["-F", re]);
    }
    for ex in &args.exclude_regexes {
        cmd.args(["-E", ex]);
    }
}

fn infer_packages(args: &MutateArgs, mutants: &[ListedMutant]) -> Vec<String> {
    if !args.packages.is_empty() {
        return args.packages.clone();
    }
    let set: BTreeSet<String> = mutants
        .iter()
        .filter(|m| !m.package.is_empty())
        .map(|m| m.package.clone())
        .collect();
    if !set.is_empty() {
        return set.into_iter().collect();
    }
    let from_paths: BTreeSet<String> = args
        .files
        .iter()
        .filter_map(|p| infer_package_from_path(p))
        .collect();
    from_paths.into_iter().collect()
}

fn infer_package_from_path(path: &str) -> Option<String> {
    let normalized = path.trim_start_matches("./");
    let rest = normalized.strip_prefix("crates/")?;
    let crate_dir = rest.split('/').next()?;
    if crate_dir.is_empty() {
        None
    } else {
        Some(crate_dir.to_owned())
    }
}

fn choose_strategy(
    mode: WorkerMode,
    mutant_count: usize,
    cores: usize,
    explicit_tasks: Option<usize>,
) -> ResolvedStrategy {
    match mode {
        WorkerMode::InPlace => ResolvedStrategy::InPlace,
        WorkerMode::Auto if mutant_count <= IN_PLACE_THRESHOLD => ResolvedStrategy::InPlace,
        WorkerMode::Auto => ResolvedStrategy::Parallel {
            jobs: compute_mutate_jobs(mutant_count, cores),
            jobserver_tasks: explicit_tasks.unwrap_or_else(|| compute_jobserver_tasks(cores)),
        },
        WorkerMode::Parallel(jobs) => ResolvedStrategy::Parallel {
            jobs,
            jobserver_tasks: explicit_tasks.unwrap_or_else(|| compute_jobserver_tasks(cores)),
        },
    }
}

struct MutatePlan<'a> {
    root: &'a Path,
    out_parent: &'a Path,
    args: &'a MutateArgs,
    inferred_packages: &'a [String],
    diff_file: Option<&'a Path>,
    strategy: &'a ResolvedStrategy,
    caps: HostCaps,
}

fn build_mutate_command(plan: &MutatePlan<'_>) -> CommandSpec {
    let mut spec = CommandSpec::new("cargo", plan.root.to_path_buf());
    spec.arg("mutants")
        .arg("--profile")
        .arg("mutants")
        .arg("--test-tool")
        .arg("nextest")
        .arg("--cap-lints")
        .arg("true")
        .arg("--output")
        .arg(plan.out_parent.display().to_string());

    if plan.args.iterate {
        spec.arg("--iterate");
    }

    match plan.strategy {
        ResolvedStrategy::InPlace => {
            spec.arg("--in-place");
        }
        ResolvedStrategy::Parallel {
            jobs,
            jobserver_tasks,
        } => {
            spec.arg("-j")
                .arg(jobs.to_string())
                .arg("--jobserver-tasks")
                .arg(jobserver_tasks.to_string());
        }
    }

    if let Some(secs) = plan.args.timeout_secs {
        spec.arg("--timeout").arg(secs.to_string());
    }
    if let Some(baseline) = &plan.args.baseline {
        spec.arg("--baseline").arg(baseline);
    }

    append_scope_and_filter_args(&mut spec, plan.args, plan.inferred_packages, plan.diff_file);

    let is_parallel = matches!(plan.strategy, ResolvedStrategy::Parallel { .. });
    apply_shared_env(&mut spec, plan.caps, plan.args.cache_mode, is_parallel);
    spec.env("FOLIO_PBT_SHRINK_ITERS", "0");
    spec.wrap_for_host(plan.caps, &plan.args.memory_cap)
}

fn append_scope_and_filter_args(
    spec: &mut CommandSpec,
    args: &MutateArgs,
    inferred_packages: &[String],
    diff_file: Option<&Path>,
) {
    if !inferred_packages.is_empty() || !args.test_packages.is_empty() {
        spec.arg("--test-workspace=false");
    }
    for pkg in inferred_packages {
        spec.arg("-p").arg(pkg);
    }
    for tp in &args.test_packages {
        spec.arg("--test-package").arg(tp);
    }
    for file in &args.files {
        spec.arg("-f").arg(file);
    }
    if let Some(diff) = diff_file {
        spec.arg("--in-diff").arg(diff.display().to_string());
    }
    for re in &args.regexes {
        spec.arg("-F").arg(re);
    }
    for ex in &args.exclude_regexes {
        spec.arg("-E").arg(ex);
    }
    if args.target_filter == TargetFilter::LibOnly {
        spec.arg("-C").arg("--lib");
    }
    for test in &args.tests {
        spec.arg("-C").arg("--test").arg("-C").arg(test);
    }
    if let Some(expr) = build_nextest_filter(args) {
        spec.arg("--cargo-test-arg")
            .arg("-E")
            .arg("--cargo-test-arg")
            .arg(expr);
    }
}

fn build_nextest_filter(args: &MutateArgs) -> Option<String> {
    let mut clauses = Vec::new();
    if args.slow_tests == SlowTests::Exclude {
        clauses.push(DEFAULT_SLOW_TEST_EXCLUSION.to_owned());
    }
    for pat in &args.exclude_tests {
        clauses.push(format!("not {}", format_nextest_clause(pat)));
    }
    if let Some(filter) = &args.nextest_filter {
        clauses.push(format_nextest_clause(filter));
    }
    combine_nextest_filters(&clauses)
}

fn compute_run_key(args: &MutateArgs) -> String {
    let mut parts = Vec::new();
    parts.extend(args.packages.iter().map(|s| format!("p:{s}")));
    parts.extend(args.test_packages.iter().map(|s| format!("tp:{s}")));
    parts.extend(args.files.iter().map(|s| format!("f:{s}")));
    if let Some(rev) = &args.diff_rev {
        parts.push(format!("diff:{rev}"));
    }
    parts.extend(args.regexes.iter().map(|s| format!("re:{s}")));
    parts.extend(args.exclude_regexes.iter().map(|s| format!("ex:{s}")));
    parts.extend(args.tests.iter().map(|s| format!("t:{s}")));
    if args.target_filter == TargetFilter::LibOnly {
        parts.push("lib".to_owned());
    }
    stable_run_key(&parts)
}

fn print_mutant_list(mutants: &[ListedMutant], packages: &[String]) {
    println!(
        "{} mutants across package(s): {}",
        mutants.len(),
        if packages.is_empty() {
            "(workspace)".to_owned()
        } else {
            packages.join(", ")
        }
    );
    for m in mutants {
        println!("  [{}] {}", m.package, m.name);
    }
}

fn print_banner(
    mutants: &[ListedMutant],
    packages: &[String],
    strategy: &ResolvedStrategy,
    out_parent: &Path,
    spec: &CommandSpec,
) {
    let mode = match strategy {
        ResolvedStrategy::InPlace => "--in-place (serial)".to_owned(),
        ResolvedStrategy::Parallel {
            jobs,
            jobserver_tasks,
        } => format!("-j {jobs} --jobserver-tasks {jobserver_tasks} (parallel)"),
    };
    println!(
        "cargo mutate: {} mutants | packages: {} | mode: {}",
        mutants.len(),
        if packages.is_empty() {
            "workspace".to_owned()
        } else {
            packages.join(", ")
        },
        mode
    );
    println!("output dir: {}", out_parent.display());
    println!("command: {}", spec.preview());
}

fn print_summary(mutants_out_dir: &Path, elapsed: std::time::Duration) {
    let caught = read_non_empty_lines(&mutants_out_dir.join("caught.txt"));
    let missed = read_non_empty_lines(&mutants_out_dir.join("missed.txt"));
    let unviable = read_non_empty_lines(&mutants_out_dir.join("unviable.txt"));
    let timeout = read_non_empty_lines(&mutants_out_dir.join("timeout.txt"));

    println!(
        "\ncargo mutate summary ({:.1}s): {} caught | {} missed | {} timeout | {} unviable",
        elapsed.as_secs_f64(),
        caught.len(),
        missed.len(),
        timeout.len(),
        unviable.len(),
    );
    if !missed.is_empty() {
        println!("Missed mutants:");
        for line in &missed {
            println!("  - {line}");
        }
    }
    if !timeout.is_empty() {
        println!("Timed-out mutants:");
        for line in &timeout {
            println!("  - {line}");
        }
    }
}

fn read_non_empty_lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .map(|s| {
            s.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Parses `cargo mutants --list --json` array entries extracting top-level `package` and `name`.
///
/// Tracks brace depth and JSON string escapes so nested objects (like `function` or `span`)
/// and escaped quotes inside `diff` never corrupt field extraction.
fn parse_listed_mutants_json(json: &str) -> Vec<ListedMutant> {
    let bytes = json.as_bytes();
    let mut i = 0;
    let mut brace_depth: usize = 0;
    let mut mutants = Vec::new();
    let mut current_pkg = String::new();
    let mut current_name = String::new();

    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                brace_depth += 1;
                if brace_depth == 1 {
                    current_pkg.clear();
                    current_name.clear();
                }
                i += 1;
            }
            b'}' => {
                if brace_depth == 1 && (!current_name.is_empty() || !current_pkg.is_empty()) {
                    mutants.push(ListedMutant {
                        package: std::mem::take(&mut current_pkg),
                        name: std::mem::take(&mut current_name),
                    });
                }
                brace_depth = brace_depth.saturating_sub(1);
                i += 1;
            }
            b'"' => {
                let (key, next_i) = read_json_string(bytes, i);
                i = next_i;
                if brace_depth == 1
                    && (key == "package" || key == "name")
                    && let Some((val, after_val)) = try_read_json_colon_string(bytes, i)
                {
                    i = after_val;
                    if key == "package" {
                        current_pkg = val;
                    } else {
                        current_name = val;
                    }
                }
            }
            _ => i += 1,
        }
    }
    mutants
}

fn try_read_json_colon_string(bytes: &[u8], start: usize) -> Option<(String, usize)> {
    let i = skip_ws(bytes, start);
    if bytes.get(i) != Some(&b':') {
        return None;
    }
    let val_start = skip_ws(bytes, i + 1);
    if bytes.get(val_start) != Some(&b'"') {
        return None;
    }
    Some(read_json_string(bytes, val_start))
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn read_json_string(bytes: &[u8], start: usize) -> (String, usize) {
    let mut i = start + 1;
    let mut out = String::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            return (out, i + 1);
        }
        if b == b'\\' && i + 1 < bytes.len() {
            let esc = bytes[i + 1];
            match esc {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                other => out.push(char::from(other)),
            }
            i += 2;
            continue;
        }
        let rest = &bytes[i..];
        let ch = std::str::from_utf8(rest)
            .ok()
            .and_then(|s| s.chars().next())
            .unwrap_or('\u{FFFD}');
        out.push(ch);
        i += ch.len_utf8();
    }
    (out, i)
}

fn print_help() {
    println!(
        "\
Bounded, hardware-scaled cargo-mutants runner for Folio

Usage:
  cargo mutate [OPTIONS]

Selection:
  -f, --file <PATH>            File or glob to mutate (repeatable)
      --diff <REV>             Mutate only lines changed in `git diff <REV>`
  -p, --package <CRATE>        Crate to mutate (auto-inferred when omitted)
      --test-package <CRATE>   Run tests from this crate instead of mutated crate
      --test <TARGET>          Run only this integration test target (repeatable)
      --lib                    Run only unit tests (`--lib`)
  -F, --re <REGEX>             Include mutants matching regex (repeatable)
  -E, --exclude-re <REGEX>     Exclude mutants matching regex (repeatable)
      --filter <EXPR>          Nextest test filter (substring or nextest DSL)
      --exclude-test <PAT>     Exclude matching tests via nextest `-E` (repeatable)
      --include-slow           Include 50k/200k-block and soak torture tests

Execution:
      --iterate                Skip mutants already caught in target/mutants-out/<key>
      --in-place               Force serial --in-place mode (auto when <= {IN_PLACE_THRESHOLD} mutants)
  -j, --jobs <N>               Force parallel mode with N workers
      --jobserver-tasks <N>    Override auto max(1, nproc/2) jobserver tasks
      --timeout <SECS>         Override per-mutant test timeout
      --baseline <run|skip>    Override cargo-mutants baseline strategy
      --memory-max <LIMIT>     Override Linux systemd-run cap (default 16G, `off` disables)
      --no-sccache             Disable RUSTC_WRAPPER=sccache
      --list                   List matching mutants and exit
      --dry-run                Show resolved strategy, env vars, and command without running"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_list_parser_ignores_nested_objects_and_escaped_quotes() {
        let sample = r#"[
  {
    "diff": "--- a\n+++ \"package\": \"fake\"\n",
    "file": "crates/folio-ui/src/a.rs",
    "function": { "function_name": "foo", "name": "nested" },
    "name": "crates/folio-ui/src/a.rs:10:5: replace && with ||",
    "package": "folio-ui"
  },
  {
    "diff": "--- b\n+++ b\n",
    "name": "crates/folio-core/src/b.rs:20:3: delete !",
    "package": "folio-core"
  }
]"#;
        let parsed = parse_listed_mutants_json(sample);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].package, "folio-ui");
        assert_eq!(
            parsed[0].name,
            "crates/folio-ui/src/a.rs:10:5: replace && with ||"
        );
        assert_eq!(parsed[1].package, "folio-core");
    }

    #[test]
    fn auto_strategy_switches_from_in_place_to_parallel_above_threshold() {
        assert_eq!(
            choose_strategy(WorkerMode::Auto, 1, 32, None),
            ResolvedStrategy::InPlace
        );
        assert_eq!(
            choose_strategy(WorkerMode::Auto, 25, 32, None),
            ResolvedStrategy::InPlace
        );
        assert_eq!(
            choose_strategy(WorkerMode::Auto, 26, 32, None),
            ResolvedStrategy::Parallel {
                jobs: 2,
                jobserver_tasks: 16
            }
        );
        assert_eq!(
            choose_strategy(WorkerMode::Auto, 233, 32, None),
            ResolvedStrategy::Parallel {
                jobs: 10,
                jobserver_tasks: 16
            }
        );
        assert_eq!(
            choose_strategy(WorkerMode::Auto, 400, 32, None),
            ResolvedStrategy::Parallel {
                jobs: 16,
                jobserver_tasks: 16
            }
        );
        assert_eq!(
            choose_strategy(WorkerMode::Parallel(3), 5, 32, Some(8)),
            ResolvedStrategy::Parallel {
                jobs: 3,
                jobserver_tasks: 8
            }
        );
    }

    #[test]
    fn build_mutate_command_sets_scope_shrink_zero_and_slow_filter() {
        let raw: Vec<String> = [
            "-f",
            "crates/folio-ui/src/doc_map/script_outline.rs",
            "--test",
            "doc_map",
            "--iterate",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let args = parse_args(&raw).expect("parse args");
        let caps = HostCaps {
            cores: 32,
            cache_wrapper: crate::exec::DetectedWrapper::SccacheOnPath,
            has_systemd_scope: false,
            has_nice: false,
        };
        let strategy = choose_strategy(args.worker_mode, 233, caps.cores, None);
        let pkgs = vec!["folio-ui".to_owned()];
        let plan = MutatePlan {
            root: Path::new("/repo"),
            out_parent: Path::new("/repo/target/mutants-out/abc"),
            args: &args,
            inferred_packages: &pkgs,
            diff_file: None,
            strategy: &strategy,
            caps,
        };
        let spec = build_mutate_command(&plan);
        assert!(spec.args.contains(&"--test-workspace=false".to_owned()));
        assert!(spec.args.contains(&"--iterate".to_owned()));
        assert!(spec.args.contains(&"--cargo-test-arg".to_owned()));
        assert!(spec.args.contains(&DEFAULT_SLOW_TEST_EXCLUSION.to_owned()));
        assert!(
            spec.envs
                .contains(&("FOLIO_PBT_SHRINK_ITERS".to_owned(), "0".to_owned()))
        );
        assert!(
            spec.envs
                .contains(&("RUSTC_WRAPPER".to_owned(), "sccache".to_owned()))
        );
        assert!(
            spec.envs
                .contains(&("CARGO_INCREMENTAL".to_owned(), "0".to_owned()))
        );
    }

    #[test]
    fn in_place_strategy_keeps_incremental_compilation_enabled() {
        let args = MutateArgs::default();
        let caps = HostCaps {
            cores: 32,
            cache_wrapper: crate::exec::DetectedWrapper::InheritedFromCargo,
            has_systemd_scope: false,
            has_nice: false,
        };
        let pkgs = vec!["folio-ui".to_owned()];
        let plan = MutatePlan {
            root: Path::new("/repo"),
            out_parent: Path::new("/repo/target/mutants-out/abc"),
            args: &args,
            inferred_packages: &pkgs,
            diff_file: None,
            strategy: &ResolvedStrategy::InPlace,
            caps,
        };
        let spec = build_mutate_command(&plan);
        assert!(spec.args.contains(&"--in-place".to_owned()));
        assert!(
            !spec
                .envs
                .iter()
                .any(|(k, _)| k == "CARGO_INCREMENTAL")
        );
    }
}
