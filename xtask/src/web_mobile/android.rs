//! Android APK build and packaging (`cargo xtask build-android`).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use super::{
    WebBuildOpts, append_stored_entry_to_zip, build_web_bundle, collect_files_with_ext,
    copy_dir_recursive, run_checked, stage_bundled_dictionary_to_dir, stage_bundled_fonts_to_dir,
    workspace_root,
};

/// Entry point for `cargo xtask build-android`.
pub fn run_build_android(args: &[String]) -> Result<ExitCode, String> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "\
Build signed Android APK for Folio

Usage:
  cargo xtask build-android [--web-dir <DIR>] [--out <APK_PATH>] [--dev]"
        );
        return Ok(ExitCode::SUCCESS);
    }

    let _ = (stage_bundled_fonts_to_dir, stage_bundled_dictionary_to_dir);

    let mut web_dir: Option<PathBuf> = None;
    let mut out_apk: Option<PathBuf> = None;
    let mut dev = false;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--web-dir" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| "missing directory after --web-dir".to_owned())?;
                web_dir = Some(PathBuf::from(v));
                i += 2;
            }
            "--out" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| "missing path after --out".to_owned())?;
                out_apk = Some(PathBuf::from(v));
                i += 2;
            }
            "--dev" => {
                dev = true;
                i += 1;
            }
            other => return Err(format!("unexpected argument `{other}`")),
        }
    }

    let root = workspace_root()?;
    let resolved_web = match web_dir {
        Some(dir) => dir,
        None => {
            let dir = root.join("target").join("web-dist");
            build_web_bundle(
                &root,
                &dir,
                &WebBuildOpts {
                    out_dir: Some(dir.clone()),
                    dev,
                    no_wasm_opt: dev,
                    prebuilt_wasm: None,
                },
            )?;
            dir
        }
    };

    let apk_path = out_apk.unwrap_or_else(|| root.join("target").join("android").join("Folio.apk"));
    package_android_apk(&root, &resolved_web, &apk_path)?;
    println!("Built signed Android APK at {}", apk_path.display());
    Ok(ExitCode::SUCCESS)
}

fn package_android_apk(root: &Path, web_dir: &Path, out_apk: &Path) -> Result<(), String> {
    let sdk = resolve_android_sdk()?;
    let build_tools = latest_subdir(&sdk.join("build-tools"))?;
    let platform_dir = latest_subdir(&sdk.join("platforms"))?;
    let android_jar = platform_dir.join("android.jar");
    if !android_jar.is_file() {
        return Err(format!("android.jar not found at {}", android_jar.display()));
    }

    let work = root.join("target").join("android-build-work");
    if work.exists() {
        fs::remove_dir_all(&work)
            .map_err(|e| format!("failed to clean {}: {e}", work.display()))?;
    }
    let compiled_res = work.join("compiled");
    let gen_java = work.join("gen");
    let classes_dir = work.join("classes");
    let dex_dir = work.join("dex");
    let stage_assets = work.join("stage").join("assets").join("web");
    for d in [&compiled_res, &gen_java, &classes_dir, &dex_dir, &stage_assets] {
        fs::create_dir_all(d).map_err(|e| format!("failed to create {}: {e}", d.display()))?;
    }

    copy_dir_recursive(web_dir, &stage_assets)?;

    let android_main = root.join("mobile").join("android").join("app").join("src").join("main");
    let aapt2 = build_tools.join("aapt2");
    let res_zip = compiled_res.join("res.zip");

    run_checked(
        Command::new(&aapt2)
            .arg("compile")
            .arg("--dir")
            .arg(android_main.join("res"))
            .arg("-o")
            .arg(&res_zip),
        "aapt2 compile",
    )?;

    let base_apk = work.join("base-unaligned.apk");
    run_checked(
        Command::new(&aapt2)
            .arg("link")
            .arg("-I")
            .arg(&android_jar)
            .arg("--manifest")
            .arg(android_main.join("AndroidManifest.xml"))
            .arg("-A")
            .arg(work.join("stage").join("assets"))
            .arg("-0")
            .arg("wasm")
            .arg("-0")
            .arg("fst")
            .arg("-0")
            .arg("ttf")
            .arg("-0")
            .arg("otf")
            .arg("-0")
            .arg("ttc")
            .arg("--java")
            .arg(&gen_java)
            .arg("-o")
            .arg(&base_apk)
            .arg(&res_zip),
        "aapt2 link",
    )?;

    let mut java_sources = Vec::new();
    collect_files_with_ext(&android_main.join("java"), "java", &mut java_sources)?;
    collect_files_with_ext(&gen_java, "java", &mut java_sources)?;

    let mut javac = Command::new("javac");
    javac
        .arg("--release")
        .arg("17")
        .arg("-cp")
        .arg(&android_jar)
        .arg("-d")
        .arg(&classes_dir);
    for src in &java_sources {
        javac.arg(src);
    }
    run_checked(&mut javac, "javac")?;

    let mut class_files = Vec::new();
    collect_files_with_ext(&classes_dir, "class", &mut class_files)?;
    let mut d8 = Command::new(build_tools.join("d8"));
    d8.arg("--lib")
        .arg(&android_jar)
        .arg("--min-api")
        .arg("28")
        .arg("--output")
        .arg(&dex_dir);
    for cls in &class_files {
        d8.arg(cls);
    }
    run_checked(&mut d8, "d8")?;

    let dex_bytes = fs::read(dex_dir.join("classes.dex"))
        .map_err(|e| format!("failed to read classes.dex: {e}"))?;
    append_stored_entry_to_zip(&base_apk, "classes.dex", &dex_bytes)?;

    if let Some(parent) = out_apk.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let aligned_apk = work.join("aligned.apk");
    run_checked(
        Command::new(build_tools.join("zipalign"))
            .arg("-f")
            .arg("4")
            .arg(&base_apk)
            .arg(&aligned_apk),
        "zipalign",
    )?;

    let keystore = ensure_debug_keystore(&root.join("target").join("android"))?;
    run_checked(
        Command::new(build_tools.join("apksigner"))
            .arg("sign")
            .arg("--ks")
            .arg(&keystore)
            .arg("--ks-key-alias")
            .arg("androiddebugkey")
            .arg("--ks-pass")
            .arg("pass:android")
            .arg("--key-pass")
            .arg("pass:android")
            .arg("--out")
            .arg(out_apk)
            .arg(&aligned_apk),
        "apksigner sign",
    )?;
    Ok(())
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
