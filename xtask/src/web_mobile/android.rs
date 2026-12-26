//! Native Android APK build and packaging (`cargo xtask build-android`).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use super::{
    append_stored_entry_to_zip, collect_files_with_ext, run_checked,
    stage_bundled_dictionary_to_dir, stage_bundled_fonts_to_dir, workspace_root,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AndroidAbi {
    Arm64V8a,
    X86_64,
}

impl AndroidAbi {
    const fn abi_dir(self) -> &'static str {
        match self {
            Self::Arm64V8a => "arm64-v8a",
            Self::X86_64 => "x86_64",
        }
    }

    const fn rust_target(self) -> &'static str {
        match self {
            Self::Arm64V8a => "aarch64-linux-android",
            Self::X86_64 => "x86_64-linux-android",
        }
    }

    fn apk_lib_entry(self) -> String {
        format!("lib/{}/libfolio_ui.so", self.abi_dir())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AndroidAbiSelection {
    Single(AndroidAbi),
    All,
}

impl AndroidAbiSelection {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "arm64-v8a" => Ok(Self::Single(AndroidAbi::Arm64V8a)),
            "x86_64" => Ok(Self::Single(AndroidAbi::X86_64)),
            "all" => Ok(Self::All),
            other => Err(format!(
                "unsupported Android ABI `{other}` (expected `arm64-v8a`, `x86_64`, or `all`)"
            )),
        }
    }

    const fn abis(self) -> &'static [AndroidAbi] {
        match self {
            Self::Single(AndroidAbi::Arm64V8a) => &[AndroidAbi::Arm64V8a],
            Self::Single(AndroidAbi::X86_64) => &[AndroidAbi::X86_64],
            Self::All => &[AndroidAbi::Arm64V8a, AndroidAbi::X86_64],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AndroidBuildOpts {
    abi: AndroidAbiSelection,
    out_apk: Option<PathBuf>,
    dev: bool,
}

fn parse_android_opts(args: &[String]) -> Result<AndroidBuildOpts, String> {
    let mut abi = AndroidAbiSelection::Single(AndroidAbi::Arm64V8a);
    let mut out_apk: Option<PathBuf> = None;
    let mut dev = false;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--abi" => {
                let raw = args
                    .get(i + 1)
                    .ok_or_else(|| "missing ABI value after --abi".to_owned())?;
                abi = AndroidAbiSelection::parse(raw)?;
                i += 2;
            }
            "--out" => {
                let path = args
                    .get(i + 1)
                    .ok_or_else(|| "missing path after --out".to_owned())?;
                out_apk = Some(PathBuf::from(path));
                i += 2;
            }
            "--dev" => {
                dev = true;
                i += 1;
            }
            other => return Err(format!("unexpected argument `{other}`")),
        }
    }
    Ok(AndroidBuildOpts { abi, out_apk, dev })
}

struct AndroidToolchain {
    build_tools: PathBuf,
    android_jar: PathBuf,
    llvm_strip: PathBuf,
}

struct AndroidWorkDirs {
    work: PathBuf,
    compiled_res: PathBuf,
    gen_java: PathBuf,
    classes_dir: PathBuf,
    dex_dir: PathBuf,
    stage_assets: PathBuf,
    staged_libs_dir: PathBuf,
}

impl AndroidWorkDirs {
    fn prepare(root: &Path) -> Result<Self, String> {
        let work = root.join("target").join("android-build-work");
        if work.exists() {
            fs::remove_dir_all(&work)
                .map_err(|e| format!("failed to clean {}: {e}", work.display()))?;
        }
        let dirs = Self {
            compiled_res: work.join("compiled"),
            gen_java: work.join("gen"),
            classes_dir: work.join("classes"),
            dex_dir: work.join("dex"),
            stage_assets: work.join("stage").join("assets"),
            staged_libs_dir: work.join("libs"),
            work,
        };
        for dir in [
            &dirs.compiled_res,
            &dirs.gen_java,
            &dirs.classes_dir,
            &dirs.dex_dir,
            &dirs.stage_assets,
            &dirs.staged_libs_dir,
        ] {
            fs::create_dir_all(dir)
                .map_err(|e| format!("failed to create {}: {e}", dir.display()))?;
        }
        Ok(dirs)
    }
}

/// Entry point for `cargo xtask build-android`.
pub fn run_build_android(args: &[String]) -> Result<ExitCode, String> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "\
Build signed native Rust Android APK for Folio

Usage:
  cargo xtask build-android [--abi arm64-v8a|x86_64|all] [--out <APK_PATH>] [--dev]"
        );
        return Ok(ExitCode::SUCCESS);
    }

    let opts = parse_android_opts(args)?;
    let root = workspace_root()?;
    let apk_path = opts
        .out_apk
        .clone()
        .unwrap_or_else(|| root.join("target").join("android").join("Folio.apk"));
    package_android_apk(&root, &opts, &apk_path)?;
    println!("Built signed native Android APK at {}", apk_path.display());
    Ok(ExitCode::SUCCESS)
}

fn package_android_apk(
    root: &Path,
    opts: &AndroidBuildOpts,
    out_apk: &Path,
) -> Result<(), String> {
    let toolchain = resolve_android_toolchain()?;
    let dirs = AndroidWorkDirs::prepare(root)?;

    let built_libs =
        build_native_libraries(root, opts, &toolchain.llvm_strip, &dirs.staged_libs_dir)?;

    stage_bundled_fonts_to_dir(&dirs.stage_assets.join("fonts"), false)?;
    stage_bundled_dictionary_to_dir(root, &dirs.stage_assets)?;

    let android_main = root
        .join("mobile")
        .join("android")
        .join("app")
        .join("src")
        .join("main");
    let base_apk = link_resources_and_assets(&toolchain, &android_main, &dirs)?;

    compile_java_and_dex(&toolchain, &android_main, &dirs)?;

    let dex_bytes = fs::read(dirs.dex_dir.join("classes.dex"))
        .map_err(|e| format!("failed to read classes.dex: {e}"))?;
    append_stored_entry_to_zip(&base_apk, "classes.dex", &dex_bytes)?;

    for (abi, staged_so) in built_libs {
        let so_bytes = fs::read(&staged_so)
            .map_err(|e| format!("failed to read {}: {e}", staged_so.display()))?;
        append_stored_entry_to_zip(&base_apk, &abi.apk_lib_entry(), &so_bytes)?;
    }

    align_and_sign_apk(root, &toolchain, &dirs.work, &base_apk, out_apk)
}

fn build_native_libraries(
    root: &Path,
    opts: &AndroidBuildOpts,
    llvm_strip: &Path,
    staged_libs_dir: &Path,
) -> Result<Vec<(AndroidAbi, PathBuf)>, String> {
    let profile = if opts.dev { "debug" } else { "release" };
    let target_dir = env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target"));

    let mut staged = Vec::new();
    for &abi in opts.abi.abis() {
        let triple = abi.rust_target();
        let mut cmd = Command::new("cargo");
        cmd.current_dir(root)
            .arg("rustc")
            .arg("--target")
            .arg(triple);
        if !opts.dev {
            cmd.arg("-r");
        }
        cmd.arg("-p")
            .arg("folio-ui")
            .arg("--lib")
            .arg("--crate-type")
            .arg("cdylib");
        run_checked(&mut cmd, &format!("cargo rustc ({triple})"))?;

        let built_so = target_dir.join(triple).join(profile).join("libfolio_ui.so");
        if !built_so.is_file() {
            return Err(format!(
                "expected compiled Android shared library at {}",
                built_so.display()
            ));
        }

        let abi_stage_dir = staged_libs_dir.join(abi.abi_dir());
        fs::create_dir_all(&abi_stage_dir)
            .map_err(|e| format!("failed to create {}: {e}", abi_stage_dir.display()))?;
        let staged_so = abi_stage_dir.join("libfolio_ui.so");
        fs::copy(&built_so, &staged_so).map_err(|e| {
            format!(
                "failed to stage {} -> {}: {e}",
                built_so.display(),
                staged_so.display()
            )
        })?;

        if !opts.dev {
            run_checked(
                Command::new(llvm_strip)
                    .arg("--strip-unneeded")
                    .arg(&staged_so),
                &format!("llvm-strip ({triple})"),
            )?;
        }
        staged.push((abi, staged_so));
    }
    Ok(staged)
}

fn link_resources_and_assets(
    toolchain: &AndroidToolchain,
    android_main: &Path,
    dirs: &AndroidWorkDirs,
) -> Result<PathBuf, String> {
    let aapt2 = toolchain.build_tools.join("aapt2");
    let res_zip = dirs.compiled_res.join("res.zip");

    run_checked(
        Command::new(&aapt2)
            .arg("compile")
            .arg("--dir")
            .arg(android_main.join("res"))
            .arg("-o")
            .arg(&res_zip),
        "aapt2 compile",
    )?;

    let base_apk = dirs.work.join("base-unaligned.apk");
    run_checked(
        Command::new(&aapt2)
            .arg("link")
            .arg("-I")
            .arg(&toolchain.android_jar)
            .arg("--manifest")
            .arg(android_main.join("AndroidManifest.xml"))
            .arg("-A")
            .arg(&dirs.stage_assets)
            .arg("-0")
            .arg("fst")
            .arg("-0")
            .arg("ttf")
            .arg("-0")
            .arg("otf")
            .arg("-0")
            .arg("ttc")
            .arg("--java")
            .arg(&dirs.gen_java)
            .arg("-o")
            .arg(&base_apk)
            .arg(&res_zip),
        "aapt2 link",
    )?;
    Ok(base_apk)
}

fn compile_java_and_dex(
    toolchain: &AndroidToolchain,
    android_main: &Path,
    dirs: &AndroidWorkDirs,
) -> Result<(), String> {
    let mut java_sources = Vec::new();
    collect_files_with_ext(&android_main.join("java"), "java", &mut java_sources)?;
    collect_files_with_ext(&dirs.gen_java, "java", &mut java_sources)?;
    java_sources.sort();

    let mut javac = Command::new("javac");
    javac
        .arg("--release")
        .arg("17")
        .arg("-cp")
        .arg(&toolchain.android_jar)
        .arg("-d")
        .arg(&dirs.classes_dir);
    for src in &java_sources {
        javac.arg(src);
    }
    run_checked(&mut javac, "javac")?;

    let mut class_files = Vec::new();
    collect_files_with_ext(&dirs.classes_dir, "class", &mut class_files)?;
    class_files.sort();

    let mut d8 = Command::new(toolchain.build_tools.join("d8"));
    d8.arg("--lib")
        .arg(&toolchain.android_jar)
        .arg("--min-api")
        .arg("29")
        .arg("--output")
        .arg(&dirs.dex_dir);
    for cls in &class_files {
        d8.arg(cls);
    }
    run_checked(&mut d8, "d8")
}

fn align_and_sign_apk(
    root: &Path,
    toolchain: &AndroidToolchain,
    work: &Path,
    base_apk: &Path,
    out_apk: &Path,
) -> Result<(), String> {
    if let Some(parent) = out_apk.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }

    let zipalign = toolchain.build_tools.join("zipalign");
    let aligned_apk = work.join("aligned.apk");
    run_checked(
        Command::new(&zipalign)
            .arg("-P")
            .arg("16")
            .arg("-f")
            .arg("4")
            .arg(base_apk)
            .arg(&aligned_apk),
        "zipalign -P 16",
    )?;
    run_checked(
        Command::new(&zipalign)
            .arg("-c")
            .arg("-P")
            .arg("16")
            .arg("4")
            .arg(&aligned_apk),
        "zipalign verify (aligned)",
    )?;

    let keystore = ensure_debug_keystore(&root.join("target").join("android"))?;
    let idsig_path = idsig_sidecar_path(out_apk);
    if idsig_path.exists() {
        let _ = fs::remove_file(&idsig_path);
    }
    let mut sign_cmd = Command::new(toolchain.build_tools.join("apksigner"));
    sign_cmd.args(apksigner_sign_args(&keystore, &aligned_apk, out_apk));
    run_checked(&mut sign_cmd, "apksigner sign")?;
    run_checked(
        Command::new(&zipalign)
            .arg("-c")
            .arg("-P")
            .arg("16")
            .arg("4")
            .arg(out_apk),
        "zipalign verify (signed)",
    )
}

fn idsig_sidecar_path(out_apk: &Path) -> PathBuf {
    let mut name = out_apk.as_os_str().to_os_string();
    name.push(".idsig");
    PathBuf::from(name)
}

/// Builds `apksigner sign` arguments with v4 signing disabled so `adb install` does not default to
/// fragile IncFS incremental streaming over wireless debugging.
fn apksigner_sign_args(
    keystore: &Path,
    aligned_apk: &Path,
    out_apk: &Path,
) -> Vec<std::ffi::OsString> {
    vec![
        "sign".into(),
        "--v4-signing-enabled".into(),
        "false".into(),
        "--ks".into(),
        keystore.as_os_str().to_os_string(),
        "--ks-key-alias".into(),
        "androiddebugkey".into(),
        "--ks-pass".into(),
        "pass:android".into(),
        "--key-pass".into(),
        "pass:android".into(),
        "--out".into(),
        out_apk.as_os_str().to_os_string(),
        aligned_apk.as_os_str().to_os_string(),
    ]
}

fn resolve_android_toolchain() -> Result<AndroidToolchain, String> {
    let sdk = resolve_android_sdk()?;
    let build_tools = latest_subdir(&sdk.join("build-tools"))?;
    let platform_dir = latest_subdir(&sdk.join("platforms"))?;
    let android_jar = platform_dir.join("android.jar");
    if !android_jar.is_file() {
        return Err(format!("android.jar not found at {}", android_jar.display()));
    }
    let llvm_strip = resolve_ndk_llvm_strip(&sdk)?;
    Ok(AndroidToolchain {
        build_tools,
        android_jar,
        llvm_strip,
    })
}

fn resolve_android_sdk() -> Result<PathBuf, String> {
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(val) = env::var_os(var).map(PathBuf::from)
            && val.is_dir()
        {
            return Ok(val);
        }
    }
    if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        let fallback = home.join("Android").join("Sdk");
        if fallback.is_dir() {
            return Ok(fallback);
        }
    }
    Err("Android SDK not found (set ANDROID_HOME or ANDROID_SDK_ROOT)".to_owned())
}

fn resolve_ndk_llvm_strip(sdk: &Path) -> Result<PathBuf, String> {
    let mut ndk_candidates = Vec::new();
    for var in ["ANDROID_NDK_ROOT", "ANDROID_NDK_HOME"] {
        if let Some(val) = env::var_os(var).map(PathBuf::from)
            && val.is_dir()
        {
            ndk_candidates.push(val);
        }
    }
    if let Ok(latest_ndk) = latest_subdir(&sdk.join("ndk")) {
        ndk_candidates.push(latest_ndk);
    }

    for ndk_root in ndk_candidates {
        let prebuilt_dir = ndk_root.join("toolchains").join("llvm").join("prebuilt");
        for host in ["linux-x86_64", "darwin-x86_64", "darwin-arm64"] {
            let strip_bin = prebuilt_dir.join(host).join("bin").join("llvm-strip");
            if strip_bin.is_file() {
                return Ok(strip_bin);
            }
        }
    }
    Err("Android NDK llvm-strip not found (set ANDROID_NDK_ROOT or ANDROID_NDK_HOME)".to_owned())
}

fn latest_subdir(parent: &Path) -> Result<PathBuf, String> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(parent)
        .map_err(|e| format!("failed to read {}: {e}", parent.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs.pop()
        .ok_or_else(|| format!("no version subdirectory found under {}", parent.display()))
}

fn ensure_debug_keystore(work: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(work)
        .map_err(|e| format!("failed to create {}: {e}", work.display()))?;
    let ks = work.join("debug.keystore");
    if ks.is_file() {
        return Ok(ks);
    }
    run_checked(
        Command::new("keytool")
            .arg("-genkeypair")
            .arg("-v")
            .arg("-keystore")
            .arg(&ks)
            .arg("-storepass")
            .arg("android")
            .arg("-alias")
            .arg("androiddebugkey")
            .arg("-keypass")
            .arg("android")
            .arg("-keyalg")
            .arg("RSA")
            .arg("-keysize")
            .arg("2048")
            .arg("-validity")
            .arg("10000")
            .arg("-dname")
            .arg("CN=Android Debug,O=Android,C=US"),
        "keytool -genkeypair",
    )?;
    Ok(ks)
}

#[cfg(test)]
mod tests {
    use super::{AndroidAbi, AndroidAbiSelection, AndroidBuildOpts, parse_android_opts};
    use std::path::PathBuf;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn default_opts_select_arm64_release() {
        let opts = parse_android_opts(&[]).expect("default options should parse");
        assert_eq!(
            opts,
            AndroidBuildOpts {
                abi: AndroidAbiSelection::Single(AndroidAbi::Arm64V8a),
                out_apk: None,
                dev: false,
            }
        );
        assert_eq!(opts.abi.abis(), &[AndroidAbi::Arm64V8a]);
    }

    #[test]
    fn explicit_abi_out_and_dev_flags_parse() {
        let opts = parse_android_opts(&args(&[
            "--abi",
            "x86_64",
            "--out",
            "/tmp/test.apk",
            "--dev",
        ]))
        .expect("explicit options should parse");
        assert_eq!(
            opts,
            AndroidBuildOpts {
                abi: AndroidAbiSelection::Single(AndroidAbi::X86_64),
                out_apk: Some(PathBuf::from("/tmp/test.apk")),
                dev: true,
            }
        );
        assert_eq!(opts.abi.abis(), &[AndroidAbi::X86_64]);
    }

    #[test]
    fn all_abi_expands_to_arm64_and_x86_64_triples() {
        let sel = AndroidAbiSelection::parse("all").expect("all ABI should parse");
        let triples: Vec<&str> = sel.abis().iter().map(|a| a.rust_target()).collect();
        let entries: Vec<String> = sel.abis().iter().map(|a| a.apk_lib_entry()).collect();
        assert_eq!(triples, vec!["aarch64-linux-android", "x86_64-linux-android"]);
        assert_eq!(
            entries,
            vec!["lib/arm64-v8a/libfolio_ui.so", "lib/x86_64/libfolio_ui.so"]
        );
    }

    #[test]
    fn invalid_abi_and_missing_values_are_rejected() {
        assert!(AndroidAbiSelection::parse("armeabi-v7a").is_err());
        assert!(parse_android_opts(&args(&["--abi"])).is_err());
        assert!(parse_android_opts(&args(&["--out"])).is_err());
        assert!(parse_android_opts(&args(&["--web-dir", "/tmp/web"])).is_err());
    }

    #[test]
    fn apksigner_disables_v4_idsig_signing_to_avoid_incremental_install_uninstall() {
        use super::{apksigner_sign_args, idsig_sidecar_path};
        use std::ffi::OsStr;
        use std::path::Path;

        let args = apksigner_sign_args(
            Path::new("/tmp/debug.keystore"),
            Path::new("/tmp/aligned.apk"),
            Path::new("/tmp/folio.apk"),
        );
        let pairs: Vec<(&OsStr, &OsStr)> = args
            .windows(2)
            .map(|w| (w[0].as_os_str(), w[1].as_os_str()))
            .collect();
        assert!(
            pairs.contains(&(OsStr::new("--v4-signing-enabled"), OsStr::new("false"))),
            "apksigner args must disable v4 .idsig generation, got {args:?}"
        );
        assert_eq!(
            idsig_sidecar_path(Path::new("/tmp/folio.apk")),
            PathBuf::from("/tmp/folio.apk.idsig")
        );
    }
}
