//! Native iOS / iPadOS `Folio.app` build and packaging (`cargo xtask build-ios`).

use std::env;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use super::{
    copy_dir_recursive, run_checked, stage_bundled_dictionary_to_dir, stage_bundled_fonts_to_dir,
    workspace_root,
};

const DEFAULT_REMOTE_MAC: &str = "alexispurslane@alexiss-mac-studio.tail68c0f6.ts.net";
const REMOTE_SRC_DIR: &str = "/tmp/folio-ios-xtask-src";
const REMOTE_TARGET_DIR: &str = "/tmp/folio-ios-xtask-target";
const REMOTE_BUILD_DIR: &str = "/tmp/folio-ios-xtask-build";
const REMOTE_NIX_BIN: &str = "/nix/var/nix/profiles/default/bin/nix";
const IPHONEOS_DEPLOYMENT_TARGET: &str = "16.0";
const SSH_EXIT_SENTINEL: &str = "__FOLIO_SSH_EXIT__=";

const WORKSPACE_SYNC_ENTRIES: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    "clippy.toml",
    "flake.nix",
    "flake.lock",
    "crates",
    "patches",
    "extensions",
    "docs",
    "xtask",
    "mobile/ios",
];

const NIX_DARWIN_ENV_VARS_TO_UNSET: &[&str] = &[
    "CC",
    "CXX",
    "AR",
    "LD",
    "CC_FOR_BUILD",
    "CXX_FOR_BUILD",
    "AR_FOR_BUILD",
    "LD_FOR_BUILD",
    "NIX_CC",
    "NIX_CC_FOR_BUILD",
    "NIX_BINTOOLS",
    "NIX_BINTOOLS_FOR_BUILD",
    "NIX_CFLAGS_COMPILE",
    "NIX_CFLAGS_COMPILE_FOR_BUILD",
    "NIX_LDFLAGS",
    "NIX_LDFLAGS_FOR_BUILD",
    "DEVELOPER_DIR",
    "SDKROOT",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IosSdk {
    IphoneSimulator,
    IphoneOs,
}

impl IosSdk {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "iphonesimulator" => Ok(Self::IphoneSimulator),
            "iphoneos" => Ok(Self::IphoneOs),
            other => Err(format!(
                "unsupported --sdk `{other}` (expected `iphonesimulator` or `iphoneos`)"
            )),
        }
    }

    const fn sdk_name(self) -> &'static str {
        match self {
            Self::IphoneSimulator => "iphonesimulator",
            Self::IphoneOs => "iphoneos",
        }
    }

    const fn rust_target(self) -> &'static str {
        match self {
            Self::IphoneSimulator => "aarch64-apple-ios-sim",
            Self::IphoneOs => "aarch64-apple-ios",
        }
    }

    const fn cc_env_suffix(self) -> &'static str {
        match self {
            Self::IphoneSimulator => "aarch64_apple_ios_sim",
            Self::IphoneOs => "aarch64_apple_ios",
        }
    }

    const fn xcode_products_subdir(self) -> &'static str {
        match self {
            Self::IphoneSimulator => "Release-iphonesimulator",
            Self::IphoneOs => "Release-iphoneos",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct IosBuildOpts {
    out_dir: Option<PathBuf>,
    sdk: IosSdk,
    remote: Option<String>,
    dev: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum IosCliAction {
    Help,
    Build(IosBuildOpts),
}

fn resolve_remote(explicit: Option<String>, is_macos: bool) -> Option<String> {
    match explicit {
        Some(host) => Some(host),
        None if is_macos => None,
        None => Some(DEFAULT_REMOTE_MAC.to_owned()),
    }
}

fn parse_ios_args(args: &[String], is_macos: bool) -> Result<IosCliAction, String> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(IosCliAction::Help);
    }

    let mut out_dir: Option<PathBuf> = None;
    let mut sdk = IosSdk::IphoneSimulator;
    let mut explicit_remote: Option<String> = None;
    let mut dev = false;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--out-dir" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| "missing directory after --out-dir".to_owned())?;
                out_dir = Some(PathBuf::from(v));
                i += 2;
            }
            "--sdk" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| "missing value after --sdk".to_owned())?;
                sdk = IosSdk::parse(v)?;
                i += 2;
            }
            "--remote" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| "missing host after --remote".to_owned())?;
                if v.trim().is_empty() {
                    return Err("empty host after --remote".to_owned());
                }
                explicit_remote = Some(v.clone());
                i += 2;
            }
            "--dev" => {
                dev = true;
                i += 1;
            }
            other => return Err(format!("unexpected argument `{other}`")),
        }
    }

    Ok(IosCliAction::Build(IosBuildOpts {
        out_dir,
        sdk,
        remote: resolve_remote(explicit_remote, is_macos),
        dev,
    }))
}

/// Entry point for `cargo xtask build-ios`.
pub fn run_build_ios(args: &[String]) -> Result<ExitCode, String> {
    let opts = match parse_ios_args(args, cfg!(target_os = "macos"))? {
        IosCliAction::Help => {
            println!(
                "\
Build native Rust iOS / iPadOS Folio.app bundle

Usage:
  cargo xtask build-ios [--out-dir <DIR>] [--sdk iphonesimulator|iphoneos] [--remote <USER@HOST>] [--dev]"
            );
            return Ok(ExitCode::SUCCESS);
        }
        IosCliAction::Build(opts) => opts,
    };

    let root = workspace_root()?;
    let dest_dir = opts
        .out_dir
        .clone()
        .unwrap_or_else(|| root.join("target").join("ios"));
    fs::create_dir_all(&dest_dir)
        .map_err(|e| format!("failed to create {}: {e}", dest_dir.display()))?;

    match opts.remote.as_deref() {
        Some(host) => build_ios_remote(&root, &dest_dir, &opts, host)?,
        None => build_ios_local(&root, &dest_dir, &opts)?,
    }

    let app_dir = dest_dir.join("Folio.app");
    verify_built_app_bundle(&app_dir)?;
    println!(
        "Built native iOS ({}) bundle at {}",
        opts.sdk.sdk_name(),
        app_dir.display()
    );
    Ok(ExitCode::SUCCESS)
}

fn cargo_profile_dir(dev: bool) -> &'static str {
    if dev { "debug" } else { "release" }
}

fn parse_ssh_exit_sentinel(line: &str) -> Option<i32> {
    line.trim()
        .strip_prefix(SSH_EXIT_SENTINEL)
        .and_then(|rest| rest.parse::<i32>().ok())
}

/// Executes a remote command over SSH and checks both the local `ssh` exit status and an explicit
/// remote exit-code sentinel (guarding against macOS Tailscale SSH reporting exit-status 0 on
/// failed non-interactive commands).
fn run_ssh_checked(host: &str, remote_cmd: &str, label: &str) -> Result<(), String> {
    let wrapped = format!(
        "( {remote_cmd} ); __folio_rc=$?; printf '\\n{SSH_EXIT_SENTINEL}%d\\n' \"$__folio_rc\"; exit \"$__folio_rc\""
    );
    let mut child = Command::new("ssh")
        .arg("-o")
        .arg("BatchMode=yes")
        .arg(host)
        .arg(wrapped)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("failed to spawn ssh for {label}: {e}"))?;

    let mut reported_rc: Option<i32> = None;
    if let Some(stdout) = child.stdout.take() {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            let line = line.map_err(|e| format!("failed reading ssh stdout for {label}: {e}"))?;
            if let Some(rc) = parse_ssh_exit_sentinel(&line) {
                reported_rc = Some(rc);
            } else {
                println!("{line}");
            }
        }
    }

    let status = child
        .wait()
        .map_err(|e| format!("failed waiting on ssh for {label}: {e}"))?;
    if !status.success() {
        return Err(format!("{label} exited with {status}"));
    }
    match reported_rc {
        Some(0) => Ok(()),
        Some(code) => Err(format!("{label} failed remotely with exit code {code}")),
        None => Err(format!(
            "{label} ended without reporting remote exit sentinel"
        )),
    }
}

fn build_remote_cargo_cmd(sdk: IosSdk, dev: bool) -> String {
    let sdk_name = sdk.sdk_name();
    let triple = sdk.rust_target();
    let cc_suffix = sdk.cc_env_suffix();
    let release_flag = if dev { "" } else { " --release" };
    let unset_vars = NIX_DARWIN_ENV_VARS_TO_UNSET.join(" ");
    // Inside `nix develop` on macOS, nixpkgs places a macOS-only `xcrun` stub and Nix clang
    // wrapper ahead of `/usr/bin`. Keep only Nix's Rust toolchain and `cmake` in `PATH`, clear
    // Nix's macOS-only compiler variables, and point C/C++ cross-compilation at Apple Xcode's
    // iOS SDK so `aws-lc-sys`, `libsqlite3-sys`, and host proc-macros all compile cleanly.
    format!(
        "{REMOTE_NIX_BIN} develop {REMOTE_SRC_DIR} --command bash -c 'set -euo pipefail; \
         CARGO_BIN=$(dirname \"$(command -v cargo)\"); \
         CMAKE_BIN=$(dirname \"$(command -v cmake)\"); \
         export PATH=\"$CARGO_BIN:$CMAKE_BIN:/usr/bin:/bin:/usr/sbin:/sbin\"; \
         unset {unset_vars}; \
         DEVELOPER_DIR=$(/usr/bin/xcode-select -p); export DEVELOPER_DIR; \
         IOS_SDKROOT=$(/usr/bin/xcrun --sdk {sdk_name} --show-sdk-path); \
         export CC_{cc_suffix}=$(/usr/bin/xcrun --sdk {sdk_name} -f clang); \
         export CXX_{cc_suffix}=$(/usr/bin/xcrun --sdk {sdk_name} -f clang++); \
         export AR_{cc_suffix}=$(/usr/bin/xcrun --sdk {sdk_name} -f ar); \
         export CFLAGS_{cc_suffix}=\"-isysroot $IOS_SDKROOT\"; \
         export CXXFLAGS_{cc_suffix}=\"-isysroot $IOS_SDKROOT\"; \
         export IPHONEOS_DEPLOYMENT_TARGET={IPHONEOS_DEPLOYMENT_TARGET}; \
         export CARGO_TARGET_DIR={REMOTE_TARGET_DIR}; \
         cd {REMOTE_SRC_DIR} && cargo rustc --target {triple}{release_flag} -p folio-ui --lib --crate-type staticlib'"
    )
}

fn stage_ios_runtime_assets(root: &Path, folio_dir: &Path) -> Result<(), String> {
    let fonts_dir = folio_dir.join("fonts");
    let staged_fonts = stage_bundled_fonts_to_dir(&fonts_dir, false)?;
    if staged_fonts.is_empty() {
        return Err(
            "no bundled fonts found; run inside `nix develop` or set FOLIO_FONT_DIR".to_owned(),
        );
    }
    stage_bundled_dictionary_to_dir(root, folio_dir)?;
    let dict_path = folio_dir.join("en.fst");
    if !dict_path.is_file() {
        return Err(format!(
            "bundled dictionary {} was not staged; set FOLIO_DICT_DIR to a directory containing en.fst",
            dict_path.display()
        ));
    }
    Ok(())
}

fn verify_built_app_bundle(app_dir: &Path) -> Result<(), String> {
    let executable = app_dir.join("Folio");
    let plist = app_dir.join("Info.plist");
    let dict = app_dir.join("en.fst");
    let fonts = app_dir.join("fonts");
    if !executable.is_file() {
        return Err(format!(
            "built bundle missing native executable {}",
            executable.display()
        ));
    }
    if !plist.is_file() {
        return Err(format!(
            "built bundle missing Info.plist at {}",
            plist.display()
        ));
    }
    if !dict.is_file() {
        return Err(format!("built bundle missing {}", dict.display()));
    }
    if !fonts.is_dir() {
        return Err(format!("built bundle missing {}", fonts.display()));
    }
    if app_dir.join("web").exists() {
        return Err(format!(
            "built bundle unexpectedly contains legacy web/ directory at {}",
            app_dir.join("web").display()
        ));
    }
    Ok(())
}

fn sync_workspace_to_remote(root: &Path, host: &str) -> Result<(), String> {
    run_ssh_checked(
        host,
        &format!("mkdir -p {REMOTE_SRC_DIR}/mobile"),
        "ssh prepare remote iOS source dir",
    )?;

    let mut rsync = Command::new("rsync");
    rsync
        .current_dir(root)
        .arg("-az")
        .arg("--delete")
        .arg("--relative")
        .arg("--exclude")
        .arg("target")
        .arg("--exclude")
        .arg(".git");
    for entry in WORKSPACE_SYNC_ENTRIES {
        rsync.arg(entry);
    }
    rsync.arg(format!("{host}:{REMOTE_SRC_DIR}/"));
    run_checked(&mut rsync, "rsync workspace sources to remote Mac")
}

fn build_ios_remote(
    root: &Path,
    dest_dir: &Path,
    opts: &IosBuildOpts,
    host: &str,
) -> Result<(), String> {
    sync_workspace_to_remote(root, host)?;

    let cargo_cmd = build_remote_cargo_cmd(opts.sdk, opts.dev);
    run_ssh_checked(host, &cargo_cmd, "remote cargo rustc libfolio_ui.a")?;

    let assets_stage = root.join("target").join("ios-assets-stage");
    if assets_stage.exists() {
        fs::remove_dir_all(&assets_stage)
            .map_err(|e| format!("failed to clean {}: {e}", assets_stage.display()))?;
    }
    stage_ios_runtime_assets(root, &assets_stage)?;

    let triple = opts.sdk.rust_target();
    let profile = cargo_profile_dir(opts.dev);
    let prep_cmd = format!(
        "set -euo pipefail; \
         rm -rf {REMOTE_BUILD_DIR} && \
         mkdir -p {REMOTE_BUILD_DIR}/Folio/fonts && \
         cp -R {REMOTE_SRC_DIR}/mobile/ios/. {REMOTE_BUILD_DIR}/ && \
         cp {REMOTE_TARGET_DIR}/{triple}/{profile}/libfolio_ui.a {REMOTE_BUILD_DIR}/Folio/libfolio_ui.a"
    );
    run_ssh_checked(
        host,
        &prep_cmd,
        "ssh stage remote iOS Xcode project and libfolio_ui.a",
    )?;

    run_checked(
        Command::new("rsync")
            .arg("-az")
            .arg("--delete")
            .arg(format!("{}/", assets_stage.join("fonts").display()))
            .arg(format!("{host}:{REMOTE_BUILD_DIR}/Folio/fonts/")),
        "rsync bundled fonts to remote Mac",
    )?;
    run_checked(
        Command::new("rsync")
            .arg("-az")
            .arg(assets_stage.join("en.fst"))
            .arg(format!("{host}:{REMOTE_BUILD_DIR}/Folio/en.fst")),
        "rsync bundled en.fst to remote Mac",
    )?;

    let sdk_name = opts.sdk.sdk_name();
    let xcode_cmd = format!(
        "set -euo pipefail; cd {REMOTE_BUILD_DIR} && \
         xcodebuild -project Folio.xcodeproj -scheme Folio \
         -sdk {sdk_name} -configuration Release -derivedDataPath {REMOTE_BUILD_DIR}/Derived \
         CODE_SIGNING_ALLOWED=NO build"
    );
    run_ssh_checked(host, &xcode_cmd, "remote xcodebuild")?;

    let local_app = dest_dir.join("Folio.app");
    if local_app.exists() {
        fs::remove_dir_all(&local_app)
            .map_err(|e| format!("failed to clean {}: {e}", local_app.display()))?;
    }
    fs::create_dir_all(&local_app)
        .map_err(|e| format!("failed to create {}: {e}", local_app.display()))?;
    let prod_subdir = opts.sdk.xcode_products_subdir();
    run_checked(
        Command::new("rsync")
            .arg("-az")
            .arg("--delete")
            .arg(format!(
                "{host}:{REMOTE_BUILD_DIR}/Derived/Build/Products/{prod_subdir}/Folio.app/"
            ))
            .arg(format!("{}/", local_app.display())),
        "rsync Folio.app back from remote Mac",
    )
}

fn run_apple_tool_output(bin: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(bin)
        .args(args)
        .output()
        .map_err(|e| format!("failed to execute {bin}: {e}"))?;
    if !out.status.success() {
        return Err(format!("{bin} {} exited with {}", args.join(" "), out.status));
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if text.is_empty() {
        return Err(format!("{bin} {} returned empty output", args.join(" ")));
    }
    Ok(text)
}

fn find_program_dir(name: &str) -> Option<PathBuf> {
    let paths = env::var_os("PATH")?;
    env::split_paths(&paths)
        .find(|dir| dir.join(name).is_file())
        .map(|dir| dir.to_path_buf())
}

fn build_local_apple_path() -> String {
    let mut parts = Vec::new();
    for tool in ["cargo", "cmake"] {
        if let Some(dir) = find_program_dir(tool) {
            let s = dir.to_string_lossy().into_owned();
            if !parts.contains(&s) {
                parts.push(s);
            }
        }
    }
    for sys_dir in ["/usr/bin", "/bin", "/usr/sbin", "/sbin"] {
        parts.push(sys_dir.to_owned());
    }
    parts.join(":")
}

fn build_ios_local(root: &Path, dest_dir: &Path, opts: &IosBuildOpts) -> Result<(), String> {
    let developer_dir = run_apple_tool_output("/usr/bin/xcode-select", &["-p"])?;
    let sdk_name = opts.sdk.sdk_name();
    let sdkroot = run_apple_tool_output("/usr/bin/xcrun", &["--sdk", sdk_name, "--show-sdk-path"])?;
    let cc = run_apple_tool_output("/usr/bin/xcrun", &["--sdk", sdk_name, "-f", "clang"])?;
    let cxx = run_apple_tool_output("/usr/bin/xcrun", &["--sdk", sdk_name, "-f", "clang++"])?;
    let ar = run_apple_tool_output("/usr/bin/xcrun", &["--sdk", sdk_name, "-f", "ar"])?;

    let triple = opts.sdk.rust_target();
    let suffix = opts.sdk.cc_env_suffix();
    let mut cargo = Command::new("cargo");
    cargo.current_dir(root);
    for var in NIX_DARWIN_ENV_VARS_TO_UNSET {
        cargo.env_remove(var);
    }
    cargo
        .env("PATH", build_local_apple_path())
        .env("DEVELOPER_DIR", &developer_dir)
        .env(format!("CC_{suffix}"), &cc)
        .env(format!("CXX_{suffix}"), &cxx)
        .env(format!("AR_{suffix}"), &ar)
        .env(format!("CFLAGS_{suffix}"), format!("-isysroot {sdkroot}"))
        .env(format!("CXXFLAGS_{suffix}"), format!("-isysroot {sdkroot}"))
        .env("IPHONEOS_DEPLOYMENT_TARGET", IPHONEOS_DEPLOYMENT_TARGET)
        .arg("rustc")
        .arg("--target")
        .arg(triple)
        .arg("-p")
        .arg("folio-ui")
        .arg("--lib")
        .arg("--crate-type")
        .arg("staticlib");
    if !opts.dev {
        cargo.arg("--release");
    }
    run_checked(&mut cargo, "cargo rustc libfolio_ui.a")?;

    let target_dir = env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target"));
    let staticlib = target_dir
        .join(triple)
        .join(cargo_profile_dir(opts.dev))
        .join("libfolio_ui.a");
    if !staticlib.is_file() {
        return Err(format!(
            "expected compiled staticlib at {}",
            staticlib.display()
        ));
    }

    let local_stage = root.join("target").join("ios-build-work");
    if local_stage.exists() {
        fs::remove_dir_all(&local_stage)
            .map_err(|e| format!("failed to clean {}: {e}", local_stage.display()))?;
    }
    copy_dir_recursive(&root.join("mobile").join("ios"), &local_stage)?;
    let folio_dir = local_stage.join("Folio");
    fs::copy(&staticlib, folio_dir.join("libfolio_ui.a"))
        .map_err(|e| format!("failed to copy {}: {e}", staticlib.display()))?;
    stage_ios_runtime_assets(root, &folio_dir)?;

    let derived = local_stage.join("Derived");
    let mut xcode = Command::new("/usr/bin/xcodebuild");
    for var in NIX_DARWIN_ENV_VARS_TO_UNSET {
        xcode.env_remove(var);
    }
    xcode
        .current_dir(&local_stage)
        .env("DEVELOPER_DIR", &developer_dir)
        .arg("-project")
        .arg("Folio.xcodeproj")
        .arg("-scheme")
        .arg("Folio")
        .arg("-sdk")
        .arg(sdk_name)
        .arg("-configuration")
        .arg("Release")
        .arg("-derivedDataPath")
        .arg(&derived)
        .arg("CODE_SIGNING_ALLOWED=NO")
        .arg("build");
    run_checked(&mut xcode, "xcodebuild")?;

    let built_app = derived
        .join("Build")
        .join("Products")
        .join(opts.sdk.xcode_products_subdir())
        .join("Folio.app");
    let local_app = dest_dir.join("Folio.app");
    if local_app.exists() {
        fs::remove_dir_all(&local_app)
            .map_err(|e| format!("failed to clean {}: {e}", local_app.display()))?;
    }
    copy_dir_recursive(&built_app, &local_app)
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_REMOTE_MAC, IosBuildOpts, IosCliAction, IosSdk, build_remote_cargo_cmd,
        parse_ios_args, parse_ssh_exit_sentinel,
    };
    use std::path::PathBuf;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn sdk_maps_to_expected_rust_target_and_xcode_products_dir() {
        assert_eq!(IosSdk::parse("iphonesimulator"), Ok(IosSdk::IphoneSimulator));
        assert_eq!(IosSdk::parse("iphoneos"), Ok(IosSdk::IphoneOs));
        assert!(IosSdk::parse("macosx").is_err());

        assert_eq!(IosSdk::IphoneSimulator.sdk_name(), "iphonesimulator");
        assert_eq!(IosSdk::IphoneSimulator.rust_target(), "aarch64-apple-ios-sim");
        assert_eq!(
            IosSdk::IphoneSimulator.xcode_products_subdir(),
            "Release-iphonesimulator"
        );

        assert_eq!(IosSdk::IphoneOs.sdk_name(), "iphoneos");
        assert_eq!(IosSdk::IphoneOs.rust_target(), "aarch64-apple-ios");
        assert_eq!(IosSdk::IphoneOs.xcode_products_subdir(), "Release-iphoneos");
    }

    #[test]
    fn parse_args_defaults_remote_on_linux_and_local_on_macos() {
        assert_eq!(
            parse_ios_args(&[], false),
            Ok(IosCliAction::Build(IosBuildOpts {
                out_dir: None,
                sdk: IosSdk::IphoneSimulator,
                remote: Some(DEFAULT_REMOTE_MAC.to_owned()),
                dev: false,
            }))
        );
        assert_eq!(
            parse_ios_args(&[], true),
            Ok(IosCliAction::Build(IosBuildOpts {
                out_dir: None,
                sdk: IosSdk::IphoneSimulator,
                remote: None,
                dev: false,
            }))
        );
    }

    #[test]
    fn parse_args_accepts_all_flags_and_help() {
        let parsed = parse_ios_args(
            &strings(&[
                "--sdk",
                "iphoneos",
                "--out-dir",
                "/tmp/out-ios",
                "--remote",
                "dev@mac.local",
                "--dev",
            ]),
            true,
        );
        assert_eq!(
            parsed,
            Ok(IosCliAction::Build(IosBuildOpts {
                out_dir: Some(PathBuf::from("/tmp/out-ios")),
                sdk: IosSdk::IphoneOs,
                remote: Some("dev@mac.local".to_owned()),
                dev: true,
            }))
        );
        assert_eq!(parse_ios_args(&strings(&["--help"]), false), Ok(IosCliAction::Help));
        assert_eq!(parse_ios_args(&strings(&["-h"]), true), Ok(IosCliAction::Help));
    }

    #[test]
    fn parse_args_rejects_invalid_flags_and_missing_values() {
        assert!(parse_ios_args(&strings(&["--sdk"]), false).is_err());
        assert!(parse_ios_args(&strings(&["--sdk", "watchos"]), false).is_err());
        assert!(parse_ios_args(&strings(&["--out-dir"]), false).is_err());
        assert!(parse_ios_args(&strings(&["--remote"]), false).is_err());
        assert!(parse_ios_args(&strings(&["--remote", "   "]), false).is_err());
        assert!(parse_ios_args(&strings(&["--web-dir", "/tmp/w"]), false).is_err());
    }

    #[test]
    fn remote_cargo_command_targets_staticlib_and_profile() {
        let rel_sim = build_remote_cargo_cmd(IosSdk::IphoneSimulator, false);
        assert!(rel_sim.contains("/usr/bin/xcrun --sdk iphonesimulator --show-sdk-path"));
        assert!(rel_sim.contains("cargo rustc --target aarch64-apple-ios-sim --release -p folio-ui --lib --crate-type staticlib"));

        let dev_os = build_remote_cargo_cmd(IosSdk::IphoneOs, true);
        assert!(dev_os.contains("/usr/bin/xcrun --sdk iphoneos --show-sdk-path"));
        assert!(dev_os.contains("cargo rustc --target aarch64-apple-ios -p folio-ui --lib --crate-type staticlib"));
        assert!(!dev_os.contains("--release"));
    }

    #[test]
    fn ssh_exit_sentinel_parses_remote_status() {
        assert_eq!(parse_ssh_exit_sentinel("__FOLIO_SSH_EXIT__=0"), Some(0));
        assert_eq!(parse_ssh_exit_sentinel("  __FOLIO_SSH_EXIT__=101\r"), Some(101));
        assert_eq!(parse_ssh_exit_sentinel("normal compiler output"), None);
    }
}
