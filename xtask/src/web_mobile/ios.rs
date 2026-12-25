//! iOS / iPadOS `Folio.app` build and packaging (`cargo xtask build-ios`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use super::{
    WebBuildOpts, build_web_bundle, copy_dir_recursive, run_checked,
    stage_bundled_dictionary_to_dir, stage_bundled_fonts_to_dir, workspace_root,
};

/// Entry point for `cargo xtask build-ios`.
pub fn run_build_ios(args: &[String]) -> Result<ExitCode, String> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "\
Build iOS / iPadOS Folio.app bundle

Usage:
  cargo xtask build-ios [--web-dir <DIR>] [--out-dir <DIR>] [--sdk iphonesimulator|iphoneos] [--remote <USER@HOST>] [--dev]"
        );
        return Ok(ExitCode::SUCCESS);
    }

    let _ = (stage_bundled_fonts_to_dir, stage_bundled_dictionary_to_dir);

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
