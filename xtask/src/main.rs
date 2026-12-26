//! Developer workflow tool (`cargo mutate` and `cargo pbt`) for the Folio workspace.
//!
//! This binary is internal tool code (excluded from workspace `default-members` and
//! release binaries). It shares one hardware-scaled execution boundary (`exec.rs`) across
//! mutation testing (`mutate.rs`) and property-based testing (`pbt.rs`).

mod exec;
mod extension;
mod mutate;
mod pbt;
mod web_mobile;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(2)
        }
    }
}

fn run(args: &[String]) -> Result<ExitCode, String> {
    let Some((cmd, rest)) = args.split_first() else {
        print_root_help();
        return Ok(ExitCode::from(2));
    };

    match cmd.as_str() {
        "mutate" => mutate::run(rest),
        "pbt" => pbt::run(rest),
        "build-extension" => extension::run(rest),
        "build-web" => web_mobile::run_build_web(rest),
        "build-android" => web_mobile::run_build_android(rest),
        "android-keygen" => web_mobile::run_android_keygen(rest),
        "build-ios" => web_mobile::run_build_ios(rest),
        "-h" | "--help" | "help" => {
            print_root_help();
            Ok(ExitCode::SUCCESS)
        }
        other => Err(format!(
            "unknown xtask subcommand `{other}` (expected `mutate`, `pbt`, `build-extension`, `build-web`, `build-android`, `android-keygen`, or `build-ios`; run with `--help`)"
        )),
    }
}

fn print_root_help() {
    println!(
        "\
Folio workspace task runner

Usage:
  cargo mutate [OPTIONS]            Run bounded, hardware-scaled cargo-mutants checks
  cargo pbt    [OPTIONS]            Discover and run workspace property-based test suites
  cargo xtask build-extension       Package Folio Substack Bridge (.xpi and .zip)
  cargo xtask build-web             Build WebAssembly (WebGPU + WebGL2 fallback) and PWA bundle
  cargo xtask build-android         Package signed native Rust Android APK
  cargo xtask android-keygen        Generate PKCS12 Android release signing keystore
  cargo xtask build-ios             Package native Rust iOS/iPadOS Folio.app

Run `cargo mutate --help` or `cargo pbt --help` for subcommand options."
    );
}
