//! `cargo pbt`: zero-maintenance discovery and execution for workspace property-based tests.
//!
//! Scans `crates/*/tests/` (and `crates/*/src/`) for `proptest!` in milliseconds so Cargo
//! only compiles matching PBT binaries, supports `--stateless`/`--stateful`/`--layer1`/
//! `--layer2` scoping, and applies unified `--quick`/`--stress`/`--soak` intensity presets.

use crate::exec::{
    CacheMode, CommandSpec, HostCaps, MemoryCap, apply_shared_env, combine_nextest_filters,
    file_stem_str, format_nextest_clause, parse_positive_usize, parse_u32, take_flag_value,
    workspace_root,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PbtAction {
    Run,
    DryRun,
    List,
    Help,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PbtScope {
    All,
    Stateless,
    Stateful,
    Layer1,
    Layer2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PbtPreset {
    Quick,
    Stress,
    Soak,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct IntensityConfig {
    profile: String,
    cases: u32,
    l1_cases: u32,
    l2_cases: u32,
    shrink_iters: u32,
}

impl PbtPreset {
    fn defaults(self) -> IntensityConfig {
        match self {
            Self::Quick => IntensityConfig {
                profile: "mutants".to_owned(),
                cases: 32,
                l1_cases: 64,
                l2_cases: 24,
                shrink_iters: 100,
            },
            Self::Stress => IntensityConfig {
                profile: "mutants".to_owned(),
                cases: 256,
                l1_cases: 512,
                l2_cases: 128,
                shrink_iters: 300,
            },
            Self::Soak => IntensityConfig {
                profile: "mutants".to_owned(),
                cases: 1_024,
                l1_cases: 2_048,
                l2_cases: 256,
                shrink_iters: 300,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PbtArgs {
    action: PbtAction,
    scope: PbtScope,
    preset: PbtPreset,
    cache_mode: CacheMode,
    memory_cap: MemoryCap,
    packages: Vec<String>,
    tests: Vec<String>,
    filter: Option<String>,
    cases_override: Option<u32>,
    l1_cases_override: Option<u32>,
    l2_cases_override: Option<u32>,
    shrink_iters_override: Option<u32>,
    profile_override: Option<String>,
    threads: Option<usize>,
    minutes: Option<usize>,
}

impl Default for PbtArgs {
    fn default() -> Self {
        Self {
            action: PbtAction::Run,
            scope: PbtScope::All,
            preset: PbtPreset::Quick,
            cache_mode: CacheMode::Enabled,
            memory_cap: MemoryCap::Limit(crate::exec::DEFAULT_MEMORY_MAX.to_owned()),
            packages: Vec::new(),
            tests: Vec::new(),
            filter: None,
            cases_override: None,
            l1_cases_override: None,
            l2_cases_override: None,
            shrink_iters_override: None,
            profile_override: None,
            threads: None,
            minutes: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TargetKind {
    IntegrationTest(String),
    Lib,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SuiteKind {
    Stateless,
    Layer1Only,
    Layer2Only,
    Layer1AndLayer2,
}

impl SuiteKind {
    fn has_layer1(self) -> bool {
        matches!(self, Self::Layer1Only | Self::Layer1AndLayer2)
    }

    fn has_layer2(self) -> bool {
        matches!(self, Self::Layer2Only | Self::Layer1AndLayer2)
    }

    fn is_stateful(self) -> bool {
        !matches!(self, Self::Stateless)
    }

    fn label(self) -> &'static str {
        match self {
            Self::Stateless => "stateless",
            Self::Layer1Only => "stateful:L1",
            Self::Layer2Only => "stateful:L2",
            Self::Layer1AndLayer2 => "stateful:L1+L2",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DiscoveredTarget {
    package: String,
    kind: TargetKind,
    suite_kind: SuiteKind,
    pbt_fns: Vec<String>,
    has_macro_l1: bool,
}

/// Entry point for `cargo pbt`.
pub fn run(raw_args: &[String]) -> Result<ExitCode, String> {
    let args = parse_args(raw_args)?;
    if args.action == PbtAction::Help {
        print_help();
        return Ok(ExitCode::SUCCESS);
    }

    let root = workspace_root()?;
    let discovered = discover_pbt_targets(&root)?;
    let selected = filter_targets(&discovered, &args);

    if args.action == PbtAction::List {
        print_discovered_targets(&selected);
        return Ok(ExitCode::SUCCESS);
    }

    if selected.is_empty() {
        println!("No matching PBT targets found.");
        return Ok(ExitCode::SUCCESS);
    }

    let intensity = resolve_intensity(&args);
    let caps = HostCaps::detect();
    let ctx = PbtRunContext {
        root: &root,
        args: &args,
        intensity: &intensity,
        caps,
    };
    let specs = build_package_commands(&ctx, &selected);

    print_pbt_banner(&selected, &intensity, &specs);
    if args.action == PbtAction::DryRun {
        return Ok(ExitCode::SUCCESS);
    }

    execute_pbt_rounds(&specs, args.minutes)
}

fn parse_args(raw: &[String]) -> Result<PbtArgs, String> {
    let mut out = PbtArgs::default();
    let mut i = 0;
    while i < raw.len() {
        let flag = raw[i].as_str();
        match flag {
            "-h" | "--help" => {
                out.action = PbtAction::Help;
                return Ok(out);
            }
            "--dry-run" => out.action = PbtAction::DryRun,
            "--list" => out.action = PbtAction::List,
            "--stateless" | "--core" => out.scope = PbtScope::Stateless,
            "--stateful" | "--ui" => out.scope = PbtScope::Stateful,
            "--layer1" => out.scope = PbtScope::Layer1,
            "--layer2" => out.scope = PbtScope::Layer2,
            "--quick" => out.preset = PbtPreset::Quick,
            "--stress" => out.preset = PbtPreset::Stress,
            "--soak" => out.preset = PbtPreset::Soak,
            "--no-sccache" => out.cache_mode = CacheMode::Disabled,
            "-p" | "--package" => out.packages.push(take_flag_value(raw, &mut i, flag)?),
            "--test" => out.tests.push(take_flag_value(raw, &mut i, flag)?),
            "--filter" => out.filter = Some(take_flag_value(raw, &mut i, flag)?),
            "--cases" => {
                let val = take_flag_value(raw, &mut i, flag)?;
                out.cases_override = Some(parse_u32(&val, flag)?);
            }
            "--l1-cases" => {
                let val = take_flag_value(raw, &mut i, flag)?;
                out.l1_cases_override = Some(parse_u32(&val, flag)?);
            }
            "--l2-cases" => {
                let val = take_flag_value(raw, &mut i, flag)?;
                out.l2_cases_override = Some(parse_u32(&val, flag)?);
            }
            "--shrink-iters" => {
                let val = take_flag_value(raw, &mut i, flag)?;
                out.shrink_iters_override = Some(parse_u32(&val, flag)?);
            }
            "--profile" => out.profile_override = Some(take_flag_value(raw, &mut i, flag)?),
            "-j" | "--threads" => {
                let val = take_flag_value(raw, &mut i, flag)?;
                out.threads = Some(parse_positive_usize(&val, flag)?);
            }
            "--minutes" => {
                let val = take_flag_value(raw, &mut i, flag)?;
                out.minutes = Some(parse_positive_usize(&val, flag)?);
            }
            "--memory-max" => {
                let val = take_flag_value(raw, &mut i, flag)?;
                out.memory_cap = MemoryCap::parse(&val);
            }
            other => {
                return Err(format!(
                    "unknown `cargo pbt` option `{other}` (run `cargo pbt --help`)"
                ));
            }
        }
        i += 1;
    }
    Ok(out)
}

fn resolve_intensity(args: &PbtArgs) -> IntensityConfig {
    let mut cfg = args.preset.defaults();
    if let Some(p) = &args.profile_override {
        cfg.profile = p.clone();
    }
    if let Some(v) = args.cases_override {
        cfg.cases = v;
    }
    if let Some(v) = args.l1_cases_override {
        cfg.l1_cases = v;
    }
    if let Some(v) = args.l2_cases_override {
        cfg.l2_cases = v;
    }
    if let Some(v) = args.shrink_iters_override {
        cfg.shrink_iters = v;
    }
    cfg
}

/// Scans `crates/*/tests/` and `crates/*/src/` for Rust files containing `proptest!`.
fn discover_pbt_targets(root: &Path) -> Result<Vec<DiscoveredTarget>, String> {
    let crates_dir = root.join("crates");
    let entries = fs::read_dir(&crates_dir)
        .map_err(|err| format!("failed to read {}: {err}", crates_dir.display()))?;

    let mut crate_dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("Cargo.toml").is_file())
        .collect();
    crate_dirs.sort();

    let mut targets = Vec::new();
    for crate_dir in crate_dirs {
        let Some(package) = read_package_name(&crate_dir.join("Cargo.toml")) else {
            continue;
        };
        scan_crate_tests(&package, &crate_dir.join("tests"), &mut targets);
        scan_crate_lib(&package, &crate_dir.join("src"), &mut targets);
    }
    Ok(targets)
}

fn read_package_name(cargo_toml: &Path) -> Option<String> {
    let text = fs::read_to_string(cargo_toml).ok()?;
    let mut in_package = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_package = trimmed == "[package]";
            continue;
        }
        if in_package && let Some(rest) = trimmed.strip_prefix("name") {
            let after_eq = rest.trim_start().strip_prefix('=')?.trim();
            return Some(after_eq.trim_matches('"').to_owned());
        }
    }
    None
}

fn scan_crate_tests(package: &str, tests_dir: &Path, out: &mut Vec<DiscoveredTarget>) {
    let Ok(entries) = fs::read_dir(tests_dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();

    for path in paths {
        if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("rs") {
            let Some(name) = file_stem_str(&path) else {
                continue;
            };
            if let Some(target) = analyze_rs_files(
                package,
                TargetKind::IntegrationTest(name),
                std::slice::from_ref(&path),
            ) {
                out.push(target);
            }
        } else if path.is_dir() && path.join("main.rs").is_file() {
            let Some(name) = path.file_name().and_then(|s| s.to_str()).map(str::to_owned) else {
                continue;
            };
            let mut rs_files = Vec::new();
            collect_rs_recursive(&path, &mut rs_files);
            if let Some(target) =
                analyze_rs_files(package, TargetKind::IntegrationTest(name), &rs_files)
            {
                out.push(target);
            }
        }
    }
}

fn scan_crate_lib(package: &str, src_dir: &Path, out: &mut Vec<DiscoveredTarget>) {
    if !src_dir.is_dir() {
        return;
    }
    let mut rs_files = Vec::new();
    collect_rs_recursive(src_dir, &mut rs_files);
    if let Some(target) = analyze_rs_files(package, TargetKind::Lib, &rs_files) {
        out.push(target);
    }
}

fn collect_rs_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect_rs_recursive(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

fn analyze_rs_files(
    package: &str,
    kind: TargetKind,
    files: &[PathBuf],
) -> Option<DiscoveredTarget> {
    let mut found_proptest = false;
    let mut has_l1 = false;
    let mut has_l2 = false;
    let mut has_macro_l1 = false;
    let mut pbt_fns = BTreeSet::new();

    for path in files {
        let Ok(src) = fs::read_to_string(path) else {
            continue;
        };
        if !src.contains("proptest!") {
            continue;
        }
        found_proptest = true;
        if src.contains("FOLIO_PBT_L1_CASES") || src.contains("pbt_l1_") {
            has_l1 = true;
            if src.contains("macro_rules!") {
                has_macro_l1 = true;
            }
        }
        if src.contains("FOLIO_PBT_L2_CASES") || src.contains("iced_test::Simulator") {
            has_l2 = true;
        }
        for name in extract_proptest_fn_names(&src) {
            pbt_fns.insert(name);
        }
    }

    if !found_proptest {
        return None;
    }

    let suite_kind = match (has_l1, has_l2) {
        (true, true) => SuiteKind::Layer1AndLayer2,
        (true, false) => SuiteKind::Layer1Only,
        (false, true) => SuiteKind::Layer2Only,
        (false, false) => SuiteKind::Stateless,
    };

    Some(DiscoveredTarget {
        package: package.to_owned(),
        kind,
        suite_kind,
        pbt_fns: pbt_fns.into_iter().collect(),
        has_macro_l1,
    })
}

/// Extracts concrete `fn <ident>(` test names declared inside `proptest! { ... }` blocks.
fn extract_proptest_fn_names(src: &str) -> Vec<String> {
    let mut names = Vec::new();
    let bytes = src.as_bytes();
    let mut cursor = 0;

    while let Some(rel) = src[cursor..].find("proptest!") {
        let mut i = cursor + rel + "proptest!".len();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) != Some(&b'{') {
            cursor = i;
            continue;
        }
        let end = find_matching_brace(bytes, i);
        let block = &src[i..end];
        collect_fn_names_in_block(block, &mut names);
        cursor = end;
    }
    names
}

fn find_matching_brace(bytes: &[u8], open_idx: usize) -> usize {
    let mut depth = 0usize;
    let mut i = open_idx;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

fn collect_fn_names_in_block(block: &str, out: &mut Vec<String>) {
    for line in block.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("fn ") else {
            continue;
        };
        let ident: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if !ident.is_empty() && !ident.starts_with('$') {
            out.push(ident);
        }
    }
}

fn filter_targets(discovered: &[DiscoveredTarget], args: &PbtArgs) -> Vec<DiscoveredTarget> {
    discovered
        .iter()
        .filter(|t| matches_scope(t.suite_kind, args.scope))
        .filter(|t| args.packages.is_empty() || args.packages.contains(&t.package))
        .filter(|t| {
            args.tests.is_empty()
                || matches!(&t.kind, TargetKind::IntegrationTest(name) if args.tests.contains(name))
        })
        .cloned()
        .collect()
}

fn matches_scope(kind: SuiteKind, scope: PbtScope) -> bool {
    match scope {
        PbtScope::All => true,
        PbtScope::Stateless => !kind.is_stateful(),
        PbtScope::Stateful => kind.is_stateful(),
        PbtScope::Layer1 => kind.has_layer1(),
        PbtScope::Layer2 => kind.has_layer2(),
    }
}

struct PbtRunContext<'a> {
    root: &'a Path,
    args: &'a PbtArgs,
    intensity: &'a IntensityConfig,
    caps: HostCaps,
}

fn build_package_commands(
    ctx: &PbtRunContext<'_>,
    selected: &[DiscoveredTarget],
) -> Vec<CommandSpec> {
    let mut grouped: BTreeMap<String, Vec<&DiscoveredTarget>> = BTreeMap::new();
    for target in selected {
        grouped.entry(target.package.clone()).or_default().push(target);
    }

    grouped
        .into_iter()
        .map(|(package, targets)| build_single_package_command(ctx, &package, &targets))
        .collect()
}

fn build_single_package_command(
    ctx: &PbtRunContext<'_>,
    package: &str,
    targets: &[&DiscoveredTarget],
) -> CommandSpec {
    let mut spec = CommandSpec::new("cargo", ctx.root.to_path_buf());
    spec.arg("nextest")
        .arg("run")
        .arg("--no-pager")
        .arg("--show-progress=none")
        .arg("--status-level")
        .arg("pass");

    if matches!(ctx.args.preset, PbtPreset::Stress | PbtPreset::Soak) {
        spec.arg("--profile").arg("pbt-stress");
    }

    if ctx.intensity.profile == "release" {
        spec.arg("--release");
    } else if ctx.intensity.profile != "dev" {
        spec.arg("--cargo-profile").arg(&ctx.intensity.profile);
    }

    if let Some(threads) = ctx.args.threads {
        spec.arg("--test-threads").arg(threads.to_string());
    }

    spec.arg("-p").arg(package);
    for target in targets {
        match &target.kind {
            TargetKind::IntegrationTest(name) => {
                spec.arg("--test").arg(name);
            }
            TargetKind::Lib => {
                spec.arg("--lib");
            }
        }
    }

    if let Some(expr) =
        build_pbt_nextest_filter(targets, ctx.args.scope, ctx.args.filter.as_deref())
    {
        spec.arg("-E").arg(expr);
    }

    apply_shared_env(&mut spec, ctx.caps, ctx.args.cache_mode, false);
    spec.env("FOLIO_PBT_CASES", ctx.intensity.cases.to_string());
    spec.env("FOLIO_PBT_L1_CASES", ctx.intensity.l1_cases.to_string());
    spec.env("FOLIO_PBT_L2_CASES", ctx.intensity.l2_cases.to_string());
    spec.env(
        "FOLIO_PBT_SHRINK_ITERS",
        ctx.intensity.shrink_iters.to_string(),
    );
    spec.wrap_for_host(ctx.caps, &ctx.args.memory_cap)
}

fn build_pbt_nextest_filter(
    targets: &[&DiscoveredTarget],
    scope: PbtScope,
    user_filter: Option<&str>,
) -> Option<String> {
    let mut clauses = Vec::new();
    if let Some(scope_expr) = build_scope_fn_filter(targets, scope) {
        clauses.push(scope_expr);
    }
    if let Some(raw) = user_filter {
        clauses.push(format_nextest_clause(raw));
    }
    combine_nextest_filters(&clauses)
}

fn build_scope_fn_filter(targets: &[&DiscoveredTarget], scope: PbtScope) -> Option<String> {
    let mut terms = BTreeSet::new();
    match scope {
        PbtScope::Layer1 => {
            terms.insert("test(pbt_l1_)".to_owned());
        }
        PbtScope::Layer2 => {
            for t in targets {
                for f in &t.pbt_fns {
                    terms.insert(format!("test({f})"));
                }
            }
            if terms.is_empty() {
                terms.insert("test(simulator_view_tree_pbt)".to_owned());
            }
        }
        PbtScope::All | PbtScope::Stateless | PbtScope::Stateful => {
            for t in targets {
                if t.has_macro_l1 {
                    terms.insert("test(pbt_l1_)".to_owned());
                }
                for f in &t.pbt_fns {
                    terms.insert(format!("test({f})"));
                }
            }
        }
    }
    if terms.is_empty() {
        None
    } else {
        Some(terms.into_iter().collect::<Vec<_>>().join(" | "))
    }
}

fn execute_pbt_rounds(specs: &[CommandSpec], minutes: Option<usize>) -> Result<ExitCode, String> {
    let started = Instant::now();
    let deadline = minutes.map(|m| Duration::from_secs(m as u64 * 60));
    let mut round = 0usize;

    loop {
        round += 1;
        if deadline.is_some() {
            println!("\n=== cargo pbt soak round {round} ===");
        }
        for spec in specs {
            let code = spec.run_inherited()?;
            if code != ExitCode::SUCCESS {
                println!(
                    "\ncargo pbt FAILED in round {round} after {:.1}s",
                    started.elapsed().as_secs_f64()
                );
                return Ok(code);
            }
        }
        let Some(limit) = deadline else {
            break;
        };
        if started.elapsed() >= limit {
            break;
        }
    }

    println!(
        "\ncargo pbt passed ({round} round(s), {:.1}s elapsed)",
        started.elapsed().as_secs_f64()
    );
    Ok(ExitCode::SUCCESS)
}

fn print_discovered_targets(targets: &[DiscoveredTarget]) {
    println!("Discovered {} PBT target(s):", targets.len());
    for t in targets {
        let name = match &t.kind {
            TargetKind::IntegrationTest(n) => format!("--test {n}"),
            TargetKind::Lib => "--lib".to_owned(),
        };
        let mut fns = t.pbt_fns.clone();
        if t.has_macro_l1 {
            fns.push("pbt_l1_* (macro)".to_owned());
        }
        println!(
            "  {} {} [{}] -> {}",
            t.package,
            name,
            t.suite_kind.label(),
            fns.join(", ")
        );
    }
}

fn print_pbt_banner(
    selected: &[DiscoveredTarget],
    intensity: &IntensityConfig,
    specs: &[CommandSpec],
) {
    println!(
        "cargo pbt: {} target(s) | profile: {} | cases={} l1={} l2={} shrink={}",
        selected.len(),
        intensity.profile,
        intensity.cases,
        intensity.l1_cases,
        intensity.l2_cases,
        intensity.shrink_iters,
    );
    for (idx, spec) in specs.iter().enumerate() {
        println!("  [{}] {}", idx + 1, spec.preview());
    }
}

fn print_help() {
    println!(
        "\
Zero-maintenance property-based test runner for Folio

Usage:
  cargo pbt [OPTIONS]

Scope:
      --stateless, --core      Run only stateless/domain PBT suites
      --stateful, --ui         Run only stateful UI PBT suites (Layer 1 + Layer 2)
      --layer1                 Run only Layer 1 model-checking swarm profiles
      --layer2                 Run only Layer 2 iced_test::Simulator widget PBTs
  -p, --package <CRATE>        Restrict to package(s) (repeatable)
      --test <TARGET>          Restrict to integration test target(s) (repeatable)
      --filter <EXPR>          Additional nextest test filter (substring or DSL)

Intensity presets:
      --quick                  Default: mutants profile (cases=32, l1=64, l2=24, shrink=100)
      --stress                 Mutants profile (cases=256, l1=512, l2=128, shrink=300)
      --soak                   Mutants profile (cases=1024, l1=2048, l2=256, shrink=300)
      --minutes <N>            Repeat rounds continuously until N minutes elapse

Overrides:
      --cases <N>              Override FOLIO_PBT_CASES
      --l1-cases <N>           Override FOLIO_PBT_L1_CASES
      --l2-cases <N>           Override FOLIO_PBT_L2_CASES
      --shrink-iters <N>       Override FOLIO_PBT_SHRINK_ITERS
      --profile <NAME>         Override Cargo profile (dev, mutants, release)
  -j, --threads <N>            Override nextest --test-threads (default: auto num-cpus)
      --memory-max <LIMIT>     Override Linux systemd-run cap (default 16G, `off` disables)
      --no-sccache             Disable RUSTC_WRAPPER=sccache
      --list                   List discovered PBT targets and exit
      --dry-run                Show resolved package commands and env vars without running"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_proptest_fn_names_finds_direct_fns_and_skips_macro_metavars() {
        let sample = r#"
macro_rules! mk {
    ($name:ident) => {
        proptest! {
            #[test]
            fn $name(x in 0..10) {}
        }
    };
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn prop_alpha(a in 0..5) {
        if a > 0 { let _ = a; }
    }
    #[test]
    fn prop_beta(b in 0..5) {}
}
fn not_a_proptest() {}
"#;
        let found = extract_proptest_fn_names(sample);
        assert_eq!(found, vec!["prop_alpha", "prop_beta"]);
    }

    #[test]
    fn discovers_real_workspace_pbt_targets_and_scopes_cleanly() {
        let root = workspace_root().expect("workspace root");
        let discovered = discover_pbt_targets(&root).expect("discover targets");
        assert!(
            discovered.iter().any(|t| {
                t.package == "folio-core"
                    && t.kind == TargetKind::IntegrationTest("screenplay_core".to_owned())
                    && t.suite_kind == SuiteKind::Stateless
            }),
            "expected folio-core screenplay_core stateless PBT"
        );
        assert!(
            discovered.iter().any(|t| {
                t.package == "folio-ui"
                    && t.kind == TargetKind::IntegrationTest("ui_stateful_pbt".to_owned())
                    && t.suite_kind == SuiteKind::Layer1AndLayer2
            }),
            "expected folio-ui ui_stateful_pbt L1+L2 PBT"
        );

        let stateless_args = PbtArgs {
            scope: PbtScope::Stateless,
            ..PbtArgs::default()
        };
        let stateless = filter_targets(&discovered, &stateless_args);
        assert!(stateless.iter().all(|t| t.suite_kind == SuiteKind::Stateless));
        assert!(stateless
            .iter()
            .all(|t| t.kind != TargetKind::IntegrationTest("ui_stateful_pbt".to_owned())));

        let l1_args = PbtArgs {
            scope: PbtScope::Layer1,
            ..PbtArgs::default()
        };
        let l1 = filter_targets(&discovered, &l1_args);
        assert_eq!(l1.len(), 1);
        assert_eq!(l1[0].package, "folio-ui");
    }

    #[test]
    fn preset_and_explicit_overrides_compose_predictably() {
        let default_stress = parse_args(&["--stress".to_owned()]).expect("parse stress args");
        assert_eq!(resolve_intensity(&default_stress).profile, "mutants");
        let default_soak = parse_args(&["--soak".to_owned()]).expect("parse soak args");
        assert_eq!(resolve_intensity(&default_soak).profile, "mutants");

        let raw: Vec<String> = [
            "--stress",
            "--l1-cases",
            "777",
            "--profile",
            "mutants",
            "--layer1",
            "--filter",
            "screenplay",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let args = parse_args(&raw).expect("parse pbt args");
        let cfg = resolve_intensity(&args);
        assert_eq!(cfg.profile, "mutants");
        assert_eq!(cfg.cases, 256);
        assert_eq!(cfg.l1_cases, 777);
        assert_eq!(cfg.l2_cases, 128);
        assert_eq!(cfg.shrink_iters, 300);

        let targets = vec![DiscoveredTarget {
            package: "folio-ui".to_owned(),
            kind: TargetKind::IntegrationTest("ui_stateful_pbt".to_owned()),
            suite_kind: SuiteKind::Layer1AndLayer2,
            pbt_fns: vec!["simulator_view_tree_pbt_exercises".to_owned()],
            has_macro_l1: true,
        }];
        let caps = HostCaps {
            cores: 16,
            cache_wrapper: crate::exec::DetectedWrapper::None,
            has_systemd_scope: false,
            has_nice: false,
        };
        let ctx = PbtRunContext {
            root: Path::new("/repo"),
            args: &args,
            intensity: &cfg,
            caps,
        };
        let specs = build_package_commands(&ctx, &targets);
        assert_eq!(specs.len(), 1);
        assert!(specs[0].args.contains(&"--cargo-profile".to_owned()));
        assert!(specs[0].args.contains(&"mutants".to_owned()));
        assert!(
            specs[0]
                .args
                .contains(&"(test(pbt_l1_)) & (test(screenplay))".to_owned())
        );
    }
}
