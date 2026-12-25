//! Cross-platform Web/PWA (`wasm32-unknown-unknown`), wrapped Android (`.apk`), and wrapped
//! iOS (`Folio.app`) build and packaging pipeline for `cargo xtask`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

/// Entry point for `cargo xtask build-web`.
pub fn run_build_web(args: &[String]) -> Result<ExitCode, String> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "\
Build Folio WebAssembly (WebGPU + WebGL2 fallback) and offline PWA bundle

Usage:
  cargo xtask build-web [--out-dir <DIR>] [--dev] [--no-wasm-opt] [--prebuilt-wasm <PATH>]"
        );
        return Ok(ExitCode::SUCCESS);
    }

    let opts = parse_web_opts(args)?;
    let root = workspace_root()?;
    let out_dir = opts
        .out_dir
        .clone()
        .unwrap_or_else(|| root.join("target").join("web-dist"));
    build_web_bundle(&root, &out_dir, &opts)?;
    println!("Built Folio Web/PWA bundle at {}", out_dir.display());
    Ok(ExitCode::SUCCESS)
}

/// Entry point for `cargo xtask build-android`.
pub fn run_build_android(args: &[String]) -> Result<ExitCode, String> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "\
Build wrapped Android APK embedding Folio's WebAssembly + WebGPU/WebGL2 bundle

Usage:
  cargo xtask build-android [--web-dir <DIR>] [--out <APK_PATH>] [--dev]"
        );
        return Ok(ExitCode::SUCCESS);
    }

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

/// Entry point for `cargo xtask build-ios`.
pub fn run_build_ios(args: &[String]) -> Result<ExitCode, String> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "\
Build wrapped iOS / iPadOS Folio.app bundle embedding Folio's WebAssembly + WebGPU/WebGL2 bundle

Usage:
  cargo xtask build-ios [--web-dir <DIR>] [--out-dir <DIR>] [--sdk iphonesimulator|iphoneos] [--remote <USER@HOST>] [--dev]"
        );
        return Ok(ExitCode::SUCCESS);
    }

    let mut web_dir: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut sdk = String::from("iphonesimulator");
    let mut remote: Option<String> = None;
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
                sdk.clone_from(v);
                i += 2;
            }
            "--remote" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| "missing host after --remote".to_owned())?;
                remote = Some(v.clone());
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

    let dest_dir = out_dir.unwrap_or_else(|| root.join("target").join("ios"));
    package_ios_app(&root, &resolved_web, &dest_dir, &sdk, remote.as_deref())?;
    println!(
        "Built iOS ({sdk}) bundle at {}",
        dest_dir.join("Folio.app").display()
    );
    Ok(ExitCode::SUCCESS)
}

#[derive(Debug, Clone)]
struct WebBuildOpts {
    out_dir: Option<PathBuf>,
    dev: bool,
    no_wasm_opt: bool,
    prebuilt_wasm: Option<PathBuf>,
}

fn parse_web_opts(args: &[String]) -> Result<WebBuildOpts, String> {
    let mut out_dir = None;
    let mut dev = false;
    let mut no_wasm_opt = false;
    let mut prebuilt_wasm = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--out-dir" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing directory after --out-dir".to_owned())?;
                out_dir = Some(PathBuf::from(val));
                i += 2;
            }
            "--prebuilt-wasm" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing file path after --prebuilt-wasm".to_owned())?;
                prebuilt_wasm = Some(PathBuf::from(val));
                i += 2;
            }
            "--dev" => {
                dev = true;
                i += 1;
            }
            "--no-wasm-opt" => {
                no_wasm_opt = true;
                i += 1;
            }
            other => return Err(format!("unexpected argument `{other}`")),
        }
    }
    Ok(WebBuildOpts {
        out_dir,
        dev,
        no_wasm_opt,
        prebuilt_wasm,
    })
}

fn workspace_root() -> Result<PathBuf, String> {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "could not resolve workspace root".to_owned())
}

fn build_web_bundle(root: &Path, out_dir: &Path, opts: &WebBuildOpts) -> Result<(), String> {
    let wasm_path = match &opts.prebuilt_wasm {
        Some(path) => path.clone(),
        None => compile_folio_wasm(root, opts.dev)?,
    };

    if out_dir.exists() {
        fs::remove_dir_all(out_dir)
            .map_err(|e| format!("failed to clean {}: {e}", out_dir.display()))?;
    }
    fs::create_dir_all(out_dir.join("assets").join("fonts"))
        .map_err(|e| format!("failed to create {}: {e}", out_dir.display()))?;

    let status = Command::new("wasm-bindgen")
        .arg("--target")
        .arg("web")
        .arg("--no-typescript")
        .arg("--out-dir")
        .arg(out_dir)
        .arg("--out-name")
        .arg("folio_ui")
        .arg(&wasm_path)
        .status()
        .map_err(|e| format!("failed to execute wasm-bindgen: {e}"))?;
    if !status.success() {
        return Err(format!("wasm-bindgen exited with {status}"));
    }

    let bg_wasm = out_dir.join("folio_ui_bg.wasm");
    if !opts.dev && !opts.no_wasm_opt && program_exists("wasm-opt") {
        let opt_tmp = out_dir.join("folio_ui_bg.opt.wasm");
        let opt_status = Command::new("wasm-opt")
            .arg("-O2")
            .arg("--enable-bulk-memory")
            .arg("--enable-nontrapping-float-to-int")
            .arg("--enable-sign-ext")
            .arg("--enable-mutable-globals")
            .arg(&bg_wasm)
            .arg("-o")
            .arg(&opt_tmp)
            .status();
        if let Ok(st) = opt_status
            && st.success()
            && opt_tmp.is_file()
        {
            fs::rename(&opt_tmp, &bg_wasm)
                .map_err(|e| format!("failed to replace optimized wasm: {e}"))?;
        } else {
            let _ = fs::remove_file(&opt_tmp);
        }
    }

    for name in ["index.html", "manifest.webmanifest", "sw.js"] {
        let src = root.join("web").join(name);
        let dst = out_dir.join(name);
        fs::copy(&src, &dst)
            .map_err(|e| format!("failed to copy {}: {e}", src.display()))?;
    }

    let svg_src = root.join("assets").join("folio.svg");
    fs::copy(&svg_src, out_dir.join("icon.svg"))
        .map_err(|e| format!("failed to copy {}: {e}", svg_src.display()))?;
    generate_pwa_icons(&svg_src, out_dir)?;
    stage_web_fonts(out_dir)?;
    stage_web_dictionary(root, out_dir)?;
    Ok(())
}

fn compile_folio_wasm(root: &Path, dev: bool) -> Result<PathBuf, String> {
    let mut cmd = Command::new("cargo");
    cmd.current_dir(root)
        .arg("build")
        .arg("--target")
        .arg("wasm32-unknown-unknown")
        .arg("-p")
        .arg("folio-ui")
        .arg("--bin")
        .arg("folio-web");
    if !dev {
        cmd.arg("--release");
    }
    let status = cmd
        .status()
        .map_err(|e| format!("failed to spawn cargo build for wasm32: {e}"))?;
    if !status.success() {
        return Err(format!("cargo build --target wasm32-unknown-unknown exited with {status}"));
    }
    let profile = if dev { "debug" } else { "release" };
    let target_dir = env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target"));
    let wasm = target_dir
        .join("wasm32-unknown-unknown")
        .join(profile)
        .join("folio-web.wasm");
    if !wasm.is_file() {
        return Err(format!("expected wasm binary at {}", wasm.display()));
    }
    Ok(wasm)
}

fn generate_pwa_icons(svg_src: &Path, out_dir: &Path) -> Result<(), String> {
    let targets = [
        ("icon-192.png", 192u32),
        ("icon-512.png", 512u32),
        ("apple-touch-icon.png", 180u32),
    ];
    if program_exists("magick") {
        for (name, dim) in targets {
            let dst = out_dir.join(name);
            let status = Command::new("magick")
                .arg("-background")
                .arg("none")
                .arg(svg_src)
                .arg("-resize")
                .arg(format!("{dim}x{dim}"))
                .arg(&dst)
                .status();
            if status.is_ok_and(|s| s.success()) && dst.is_file() {
                continue;
            }
            fs::write(&dst, minimal_brand_png(dim))
                .map_err(|e| format!("failed to write {}: {e}", dst.display()))?;
        }
    } else {
        for (name, dim) in targets {
            let dst = out_dir.join(name);
            fs::write(&dst, minimal_brand_png(dim))
                .map_err(|e| format!("failed to write {}: {e}", dst.display()))?;
        }
    }
    Ok(())
}

fn stage_web_fonts(out_dir: &Path) -> Result<(), String> {
    let fonts_out = out_dir.join("assets").join("fonts");
    let mut names = Vec::new();
    if let Some(font_dir) = env::var_os("FOLIO_FONT_DIR").map(PathBuf::from)
        && font_dir.is_dir()
    {
        collect_bundled_fonts(&font_dir, &fonts_out, &mut names)?;
    }
    names.sort();
    names.dedup();
    let json_items: Vec<String> = names.iter().map(|s| format!("\"{s}\"")).collect();
    let manifest = format!("[\n  {}\n]\n", json_items.join(",\n  "));
    fs::write(fonts_out.join("manifest.json"), manifest)
        .map_err(|e| format!("failed to write font manifest.json: {e}"))
}

fn collect_bundled_fonts(
    dir: &Path,
    dest: &Path,
    names: &mut Vec<String>,
) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("failed to read font dir {}: {e}", dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_bundled_fonts(&path, dest, names)?;
            continue;
        }
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = file_name.to_ascii_lowercase();
        let is_font = lower.ends_with(".ttf") || lower.ends_with(".otf") || lower.ends_with(".ttc");
        if !is_font || should_skip_bundled_font(&lower) {
            continue;
        }
        // Keep Inter UI to Regular/Medium/SemiBold/Bold + Italic faces so web boot stays lean.
        if lower.starts_with("inter")
            && !matches!(
                lower.as_str(),
                "inter-regular.otf"
                    | "inter-italic.otf"
                    | "inter-medium.otf"
                    | "inter-semibold.otf"
                    | "inter-bold.otf"
                    | "inter-bolditalic.otf"
                    | "intervariable.ttf"
                    | "intervariable-italic.ttf"
            )
        {
            continue;
        }
        fs::copy(&path, dest.join(file_name))
            .map_err(|e| format!("failed to copy font {}: {e}", path.display()))?;
        names.push(file_name.to_owned());
    }
    Ok(())
}

fn should_skip_bundled_font(lower_name: &str) -> bool {
    lower_name == "inter.ttc"
        || lower_name.starts_with("stixtwotext")
        || lower_name.starts_with("iawriterquattros")
}

fn stage_web_dictionary(root: &Path, out_dir: &Path) -> Result<(), String> {
    let mut candidates = Vec::new();
    if let Some(dir) = env::var_os("FOLIO_DICT_DIR").map(PathBuf::from) {
        candidates.push(dir.join("en.fst"));
    }
    candidates.push(PathBuf::from("/tmp/folio-dict-test/en.fst"));
    candidates.push(root.join("share/folio/en.fst"));
    if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        candidates.push(home.join(".local/share/folio/en.fst"));
    }
    for cand in candidates {
        if cand.is_file() {
            fs::copy(&cand, out_dir.join("assets").join("en.fst"))
                .map_err(|e| format!("failed to copy dictionary {}: {e}", cand.display()))?;
            return Ok(());
        }
    }
    Ok(())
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

fn package_ios_app(
    root: &Path,
    web_dir: &Path,
    dest_dir: &Path,
    sdk: &str,
    remote: Option<&str>,
) -> Result<(), String> {
    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("failed to create {}: {e}", dest_dir.display()))?;
    let ios_src = root.join("mobile").join("ios");

    if let Some(host) = remote {
        let remote_work = "/tmp/folio-ios-xtask-build";
        run_checked(
            Command::new("ssh")
                .arg("-o")
                .arg("BatchMode=yes")
                .arg(host)
                .arg(format!("rm -rf {remote_work} && mkdir -p {remote_work}/Folio/web")),
            "ssh prepare remote iOS dir",
        )?;
        run_checked(
            Command::new("scp")
                .arg("-r")
                .arg(ios_src.join("Folio.xcodeproj"))
                .arg(format!("{host}:{remote_work}/")),
            "scp Folio.xcodeproj",
        )?;
        run_checked(
            Command::new("scp")
                .arg(ios_src.join("Folio").join("Info.plist"))
                .arg(ios_src.join("Folio").join("FolioApp.swift"))
                .arg(format!("{host}:{remote_work}/Folio/")),
            "scp Folio Swift sources",
        )?;
        run_checked(
            Command::new("scp")
                .arg("-r")
                .arg(format!("{}/.", web_dir.display()))
                .arg(format!("{host}:{remote_work}/Folio/web/")),
            "scp Folio web bundle",
        )?;
        let prod_subdir = if sdk == "iphoneos" {
            "Release-iphoneos"
        } else {
            "Release-iphonesimulator"
        };
        run_checked(
            Command::new("ssh")
                .arg("-o")
                .arg("BatchMode=yes")
                .arg(host)
                .arg(format!(
                    "cd {remote_work} && xcodebuild -project Folio.xcodeproj -scheme Folio -sdk {sdk} -configuration Release -derivedDataPath {remote_work}/Derived CODE_SIGNING_ALLOWED=NO build"
                )),
            "remote xcodebuild",
        )?;
        let local_app = dest_dir.join("Folio.app");
        if local_app.exists() {
            fs::remove_dir_all(&local_app)
                .map_err(|e| format!("failed to clean {}: {e}", local_app.display()))?;
        }
        run_checked(
            Command::new("scp")
                .arg("-r")
                .arg(format!(
                    "{host}:{remote_work}/Derived/Build/Products/{prod_subdir}/Folio.app"
                ))
                .arg(dest_dir),
            "scp Folio.app back",
        )?;
        return Ok(());
    }

    let local_stage = root.join("target").join("ios-build-work");
    if local_stage.exists() {
        fs::remove_dir_all(&local_stage)
            .map_err(|e| format!("failed to clean {}: {e}", local_stage.display()))?;
    }
    copy_dir_recursive(&ios_src, &local_stage)?;
    copy_dir_recursive(web_dir, &local_stage.join("Folio").join("web"))?;

    let derived = local_stage.join("Derived");
    run_checked(
        Command::new("xcodebuild")
            .current_dir(&local_stage)
            .arg("-project")
            .arg("Folio.xcodeproj")
            .arg("-scheme")
            .arg("Folio")
            .arg("-sdk")
            .arg(sdk)
            .arg("-configuration")
            .arg("Release")
            .arg("-derivedDataPath")
            .arg(&derived)
            .arg("CODE_SIGNING_ALLOWED=NO")
            .arg("build"),
        "xcodebuild",
    )?;
    let prod_subdir = if sdk == "iphoneos" {
        "Release-iphoneos"
    } else {
        "Release-iphonesimulator"
    };
    let built_app = derived
        .join("Build")
        .join("Products")
        .join(prod_subdir)
        .join("Folio.app");
    let local_app = dest_dir.join("Folio.app");
    if local_app.exists() {
        fs::remove_dir_all(&local_app)
            .map_err(|e| format!("failed to clean {}: {e}", local_app.display()))?;
    }
    copy_dir_recursive(&built_app, &local_app)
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

fn run_checked(cmd: &mut Command, label: &str) -> Result<(), String> {
    let status = cmd
        .status()
        .map_err(|e| format!("failed to run {label}: {e}"))?;
    if !status.success() {
        return Err(format!("{label} exited with {status}"));
    }
    Ok(())
}

fn program_exists(name: &str) -> bool {
    Command::new(name)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("failed to create {}: {e}", dst.display()))?;
    for entry in fs::read_dir(src)
        .map_err(|e| format!("failed to read {}: {e}", src.display()))?
        .flatten()
    {
        let p = entry.path();
        let target = dst.join(entry.file_name());
        if p.is_dir() {
            copy_dir_recursive(&p, &target)?;
        } else {
            fs::copy(&p, &target)
                .map_err(|e| format!("failed to copy {} -> {}: {e}", p.display(), target.display()))?;
        }
    }
    Ok(())
}

fn collect_files_with_ext(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)
        .map_err(|e| format!("failed to read {}: {e}", dir.display()))?
        .flatten()
    {
        let p = entry.path();
        if p.is_dir() {
            collect_files_with_ext(&p, ext, out)?;
        } else if p.extension().and_then(|e| e.to_str()) == Some(ext) {
            out.push(p);
        }
    }
    Ok(())
}

/// Appends a stored (method 0) entry such as `classes.dex` to an existing standard ZIP/APK file.
fn append_stored_entry_to_zip(zip_path: &Path, entry_name: &str, entry_data: &[u8]) -> Result<(), String> {
    let mut zip = fs::read(zip_path)
        .map_err(|e| format!("failed to read {}: {e}", zip_path.display()))?;
    // Locate End of Central Directory (0x06054b50) scanning backward from end of archive.
    let eocd_pos = (0..zip.len().saturating_sub(21))
        .rev()
        .find(|&i| zip[i..i + 4] == [0x50, 0x4B, 0x05, 0x06])
        .ok_or_else(|| "ZIP End of Central Directory record not found in base APK".to_owned())?;

    let total_entries = u16::from_le_bytes([zip[eocd_pos + 10], zip[eocd_pos + 11]]);
    let cd_size = u32::from_le_bytes([
        zip[eocd_pos + 12],
        zip[eocd_pos + 13],
        zip[eocd_pos + 14],
        zip[eocd_pos + 15],
    ]) as usize;
    let cd_offset = u32::from_le_bytes([
        zip[eocd_pos + 16],
        zip[eocd_pos + 17],
        zip[eocd_pos + 18],
        zip[eocd_pos + 19],
    ]) as usize;

    let existing_cd = zip[cd_offset..cd_offset + cd_size].to_vec();
    zip.truncate(cd_offset);

    let local_offset = zip.len() as u32;
    let crc = crc32_ieee(entry_data);
    let size = entry_data.len() as u32;
    let name_bytes = entry_name.as_bytes();

    // Local file header
    zip.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
    zip.extend_from_slice(&20u16.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(&0x5921u16.to_le_bytes());
    zip.extend_from_slice(&crc.to_le_bytes());
    zip.extend_from_slice(&size.to_le_bytes());
    zip.extend_from_slice(&size.to_le_bytes());
    zip.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(name_bytes);
    zip.extend_from_slice(entry_data);

    let new_cd_offset = zip.len() as u32;
    zip.extend_from_slice(&existing_cd);

    // Central directory entry for appended file
    zip.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
    zip.extend_from_slice(&20u16.to_le_bytes());
    zip.extend_from_slice(&20u16.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(&0x5921u16.to_le_bytes());
    zip.extend_from_slice(&crc.to_le_bytes());
    zip.extend_from_slice(&size.to_le_bytes());
    zip.extend_from_slice(&size.to_le_bytes());
    zip.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(&0u32.to_le_bytes());
    zip.extend_from_slice(&local_offset.to_le_bytes());
    zip.extend_from_slice(name_bytes);

    let new_cd_size = (zip.len() as u32) - new_cd_offset;
    let new_count = total_entries.saturating_add(1);
    zip.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(&new_count.to_le_bytes());
    zip.extend_from_slice(&new_count.to_le_bytes());
    zip.extend_from_slice(&new_cd_size.to_le_bytes());
    zip.extend_from_slice(&new_cd_offset.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());

    fs::write(zip_path, zip).map_err(|e| format!("failed to update {}: {e}", zip_path.display()))
}

/// Generates a valid uncompressed 8-bit RGB PNG icon filled with Folio's archival paper
/// (`#FAF9F6`) and cobalt accent dot (`#2A62C5`) when ImageMagick is absent (e.g. Nix sandbox).
fn minimal_brand_png(dim: u32) -> Vec<u8> {
    let mut raw = Vec::with_capacity(((dim * 3 + 1) * dim) as usize);
    let center = (dim as f32) * 0.68;
    let radius_sq = ((dim as f32) * 0.08).powi(2);
    for y in 0..dim {
        raw.push(0u8); // filter type None
        for x in 0..dim {
            let dx = (x as f32) - center;
            let dy = (y as f32) - center;
            let in_f_stem = x >= dim * 34 / 100 && x <= dim * 43 / 100 && y >= dim * 30 / 100 && y <= dim * 72 / 100;
            let in_f_top = x >= dim * 34 / 100 && x <= dim * 66 / 100 && y >= dim * 30 / 100 && y <= dim * 38 / 100;
            let in_f_mid = x >= dim * 34 / 100 && x <= dim * 58 / 100 && y >= dim * 48 / 100 && y <= dim * 55 / 100;
            if dx * dx + dy * dy <= radius_sq {
                raw.extend_from_slice(&[0x2A, 0x62, 0xC5]);
            } else if in_f_stem || in_f_top || in_f_mid {
                raw.extend_from_slice(&[0x1C, 0x1B, 0x19]);
            } else {
                raw.extend_from_slice(&[0xFA, 0xF9, 0xF6]);
            }
        }
    }

    let zlib = zlib_store_uncompressed(&raw);
    let mut png = Vec::new();
    png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&dim.to_be_bytes());
    ihdr.extend_from_slice(&dim.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    write_png_chunk(&mut png, *b"IHDR", &ihdr);
    write_png_chunk(&mut png, *b"IDAT", &zlib);
    write_png_chunk(&mut png, *b"IEND", &[]);
    png
}

fn zlib_store_uncompressed(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + (data.len() / 65535 + 1) * 5 + 6);
    out.extend_from_slice(&[0x78, 0x01]);
    let chunks: Vec<&[u8]> = if data.is_empty() {
        vec![&[]]
    } else {
        data.chunks(65535).collect()
    };
    for (idx, chunk) in chunks.iter().enumerate() {
        let is_last = u8::from(idx + 1 == chunks.len());
        let len = chunk.len() as u16;
        out.push(is_last);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

fn adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in data {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

fn write_png_chunk(out: &mut Vec<u8>, tag: [u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    let crc_start = out.len();
    out.extend_from_slice(&tag);
    out.extend_from_slice(payload);
    let crc = crc32_ieee(&out[crc_start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::{minimal_brand_png, should_skip_bundled_font};

    #[test]
    fn brand_png_fallback_emits_valid_png_signature_and_chunks() {
        let bytes = minimal_brand_png(32);
        assert_eq!(&bytes[..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        assert_eq!(&bytes[12..16], b"IHDR");
        assert!(bytes.ends_with(&[0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82]));
    }

    #[test]
    fn font_filter_skips_heavy_duplicate_collections() {
        assert!(should_skip_bundled_font("inter.ttc"));
        assert!(should_skip_bundled_font("stixtwotext-regular.ttf"));
        assert!(should_skip_bundled_font("iawriterquattros-regular.ttf"));
        assert!(!should_skip_bundled_font("iawriterquattro-regular.ttf"));
        assert!(!should_skip_bundled_font("stixtwomath-regular.otf"));
    }
}
