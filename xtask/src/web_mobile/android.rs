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

const DEFAULT_RELEASE_KEYSTORE_REL_PARTS: &[&str] = &[".config", "folio", "android-release.jks"];
const DEFAULT_RELEASE_KEY_ALIAS: &str = "folio-release";
const RELEASE_KEYSTORE_DNAME: &str = "CN=Folio Release,O=Alexis Purslane,C=US";
const ENV_ANDROID_RELEASE_SIGN: &str = "FOLIO_ANDROID_RELEASE_SIGN";
const ENV_ANDROID_KEYSTORE: &str = "FOLIO_ANDROID_KEYSTORE";
const ENV_ANDROID_KEY_ALIAS: &str = "FOLIO_ANDROID_KEY_ALIAS";
const ENV_ANDROID_KEYSTORE_PASS_FILE: &str = "FOLIO_ANDROID_KEYSTORE_PASS_FILE";
const ENV_ANDROID_KEYSTORE_PASS: &str = "FOLIO_ANDROID_KEYSTORE_PASS";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AndroidSigningPolicy {
    Auto,
    RequireRelease,
    ForceDebug,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AndroidPassSource {
    File(PathBuf),
    EnvVar(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ResolvedAndroidSigning {
    Release {
        keystore: PathBuf,
        alias: String,
        pass_source: AndroidPassSource,
    },
    Debug {
        keystore: PathBuf,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct AndroidSigningEnv {
    home: Option<PathBuf>,
    release_sign_required: bool,
    keystore: Option<PathBuf>,
    key_alias: Option<String>,
    pass_file: Option<PathBuf>,
    has_pass_env_var: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AndroidKeygenOpts {
    out_keystore: Option<PathBuf>,
    pass_file: Option<PathBuf>,
    alias: String,
    force: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GeneratedAndroidKeystore {
    keystore: PathBuf,
    pass_file: PathBuf,
    alias: String,
    sha256_fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AndroidBuildOpts {
    abi: AndroidAbiSelection,
    out_apk: Option<PathBuf>,
    dev: bool,
    signing_policy: AndroidSigningPolicy,
    keystore: Option<PathBuf>,
    key_alias: Option<String>,
    keystore_pass_file: Option<PathBuf>,
}

fn default_release_keystore_path(home: &Path) -> PathBuf {
    let mut path = home.to_path_buf();
    for part in DEFAULT_RELEASE_KEYSTORE_REL_PARTS {
        path.push(part);
    }
    path
}

fn sibling_pass_file(keystore: &Path) -> PathBuf {
    keystore.with_extension("pass")
}

fn next_arg_value(args: &[String], index: usize, flag: &str) -> Result<String, String> {
    args.get(index + 1)
        .cloned()
        .ok_or_else(|| format!("missing value after {flag}"))
}

fn non_empty_arg_value(args: &[String], index: usize, flag: &str) -> Result<String, String> {
    let value = next_arg_value(args, index, flag)?;
    if value.trim().is_empty() {
        return Err(format!("{flag} value must not be empty"));
    }
    Ok(value)
}

fn set_signing_policy(
    current: &mut Option<AndroidSigningPolicy>,
    next: AndroidSigningPolicy,
) -> Result<(), String> {
    if let Some(existing) = *current
        && existing != next
    {
        return Err("cannot pass both --release-sign and --debug-sign".to_owned());
    }
    *current = Some(next);
    Ok(())
}

fn non_empty_env_var(name: &str) -> Option<String> {
    env::var(name).ok().filter(|val| !val.trim().is_empty())
}

impl AndroidSigningEnv {
    fn from_process_env() -> Self {
        Self {
            home: env::var_os("HOME").map(PathBuf::from),
            release_sign_required: env::var(ENV_ANDROID_RELEASE_SIGN)
                .ok()
                .is_some_and(|v| v == "1"),
            keystore: env::var_os(ENV_ANDROID_KEYSTORE)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            key_alias: non_empty_env_var(ENV_ANDROID_KEY_ALIAS),
            pass_file: env::var_os(ENV_ANDROID_KEYSTORE_PASS_FILE)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            has_pass_env_var: env::var_os(ENV_ANDROID_KEYSTORE_PASS)
                .is_some_and(|v| !v.is_empty()),
        }
    }
}

fn parse_android_opts(args: &[String]) -> Result<AndroidBuildOpts, String> {
    let mut abi = AndroidAbiSelection::Single(AndroidAbi::Arm64V8a);
    let mut out_apk: Option<PathBuf> = None;
    let mut dev = false;
    let mut signing_policy: Option<AndroidSigningPolicy> = None;
    let mut keystore: Option<PathBuf> = None;
    let mut key_alias: Option<String> = None;
    let mut keystore_pass_file: Option<PathBuf> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--abi" => {
                let raw = next_arg_value(args, i, "--abi")?;
                abi = AndroidAbiSelection::parse(&raw)?;
                i += 2;
            }
            "--out" => {
                out_apk = Some(PathBuf::from(next_arg_value(args, i, "--out")?));
                i += 2;
            }
            "--dev" => {
                dev = true;
                i += 1;
            }
            "--release-sign" => {
                set_signing_policy(&mut signing_policy, AndroidSigningPolicy::RequireRelease)?;
                i += 1;
            }
            "--debug-sign" => {
                set_signing_policy(&mut signing_policy, AndroidSigningPolicy::ForceDebug)?;
                i += 1;
            }
            "--keystore" => {
                keystore = Some(PathBuf::from(next_arg_value(args, i, "--keystore")?));
                i += 2;
            }
            "--key-alias" => {
                key_alias = Some(non_empty_arg_value(args, i, "--key-alias")?);
                i += 2;
            }
            "--keystore-pass-file" => {
                keystore_pass_file = Some(PathBuf::from(next_arg_value(
                    args,
                    i,
                    "--keystore-pass-file",
                )?));
                i += 2;
            }
            other => return Err(format!("unexpected argument `{other}`")),
        }
    }
    Ok(AndroidBuildOpts {
        abi,
        out_apk,
        dev,
        signing_policy: signing_policy.unwrap_or(AndroidSigningPolicy::Auto),
        keystore,
        key_alias,
        keystore_pass_file,
    })
}

/// Entry point for `cargo xtask android-keygen`.
pub fn run_android_keygen(args: &[String]) -> Result<ExitCode, String> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "\
Generate a PKCS12 Android release signing keystore and 0600 password file

Usage:
  cargo xtask android-keygen [--out <KEYSTORE_PATH>] [--pass-file <PASS_PATH>] [--alias <ALIAS>] [--force]"
        );
        return Ok(ExitCode::SUCCESS);
    }

    let opts = parse_android_keygen_opts(args)?;
    let home = env::var_os("HOME").map(PathBuf::from);
    let generated = generate_android_release_keystore(&opts, home.as_deref())?;
    println!("Generated Android release signing keystore:");
    println!("  keystore:           {}", generated.keystore.display());
    println!("  password file:      {}", generated.pass_file.display());
    println!("  alias:              {}", generated.alias);
    println!("  SHA-256 fingerprint: {}", generated.sha256_fingerprint);
    Ok(ExitCode::SUCCESS)
}

fn parse_android_keygen_opts(args: &[String]) -> Result<AndroidKeygenOpts, String> {
    let mut out_keystore: Option<PathBuf> = None;
    let mut pass_file: Option<PathBuf> = None;
    let mut alias = DEFAULT_RELEASE_KEY_ALIAS.to_owned();
    let mut force = false;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => {
                out_keystore = Some(PathBuf::from(next_arg_value(args, i, "--out")?));
                i += 2;
            }
            "--pass-file" => {
                pass_file = Some(PathBuf::from(next_arg_value(args, i, "--pass-file")?));
                i += 2;
            }
            "--alias" => {
                alias = non_empty_arg_value(args, i, "--alias")?;
                i += 2;
            }
            "--force" => {
                force = true;
                i += 1;
            }
            other => return Err(format!("unexpected argument `{other}`")),
        }
    }
    Ok(AndroidKeygenOpts {
        out_keystore,
        pass_file,
        alias,
        force,
    })
}

fn generate_random_base62_password(len: usize) -> Result<String, String> {
    #[cfg(unix)]
    {
        use std::io::Read;
        const BASE62: &[u8; 62] =
            b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
        // Rejection-sample bytes below 248 (4 * 62) so every base62 character is uniform.
        let mut file = fs::File::open("/dev/urandom")
            .map_err(|e| format!("failed to open /dev/urandom: {e}"))?;
        let mut out = String::with_capacity(len);
        let mut buf = [0u8; 64];
        while out.len() < len {
            let n = file
                .read(&mut buf)
                .map_err(|e| format!("failed to read /dev/urandom: {e}"))?;
            if n == 0 {
                return Err("unexpected EOF while reading /dev/urandom".to_owned());
            }
            let chars = buf[..n]
                .iter()
                .copied()
                .filter(|&byte| byte < 248)
                .take(len - out.len())
                .map(|byte| char::from(BASE62[usize::from(byte % 62)]));
            out.extend(chars);
        }
        Ok(out)
    }
    #[cfg(not(unix))]
    {
        let _ = len;
        Err("android-keygen requires a Unix host with /dev/urandom".to_owned())
    }
}

fn ensure_private_parent_dir(path: &Path) -> Result<(), String> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    if parent.as_os_str().is_empty() || parent.exists() {
        return Ok(());
    }
    fs::create_dir_all(parent)
        .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("failed to chmod 0700 {}: {e}", parent.display()))?;
    }
    Ok(())
}

fn set_private_file_mode(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("failed to chmod 0600 {}: {e}", path.display()))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn write_private_pass_file(path: &Path, password: &str) -> Result<(), String> {
    use std::io::Write;
    ensure_private_parent_dir(path)?;
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(path)
        .map_err(|e| format!("failed to create password file {}: {e}", path.display()))?;
    writeln!(file, "{password}")
        .map_err(|e| format!("failed to write password file {}: {e}", path.display()))?;
    drop(file);
    set_private_file_mode(path)
}

fn read_keystore_sha256_fingerprint(
    keystore: &Path,
    alias: &str,
    pass_file: &Path,
) -> Result<String, String> {
    let output = Command::new("keytool")
        .arg("-list")
        .arg("-keystore")
        .arg(keystore)
        .arg("-storetype")
        .arg("PKCS12")
        .arg("-alias")
        .arg(alias)
        .arg("-storepass:file")
        .arg(pass_file)
        .output()
        .map_err(|e| format!("failed to run keytool -list: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "keytool -list exited with {}: {}",
            output.status,
            stderr.trim()
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in stdout.lines() {
        if (line.contains("SHA-256") || line.contains("SHA256"))
            && let Some((_, fp)) = line.split_once(':')
        {
            let trimmed = fp.trim();
            if !trimmed.is_empty() {
                return Ok(trimmed.to_owned());
            }
        }
    }
    Err(format!(
        "SHA-256 certificate fingerprint not found in `keytool -list` output for {}",
        keystore.display()
    ))
}

fn generate_android_release_keystore(
    opts: &AndroidKeygenOpts,
    home: Option<&Path>,
) -> Result<GeneratedAndroidKeystore, String> {
    let keystore = match &opts.out_keystore {
        Some(path) => path.clone(),
        None => {
            let home_dir = home.ok_or_else(|| {
                "HOME is not set; pass --out <KEYSTORE_PATH> explicitly".to_owned()
            })?;
            default_release_keystore_path(home_dir)
        }
    };
    let pass_file = opts
        .pass_file
        .clone()
        .unwrap_or_else(|| sibling_pass_file(&keystore));
    if pass_file == keystore {
        return Err("password file path must differ from keystore path".to_owned());
    }
    if keystore.exists() {
        if !opts.force {
            return Err(format!(
                "refusing to overwrite existing Android release keystore at {} (pass --force to replace it)",
                keystore.display()
            ));
        }
        // keytool -genkeypair fails when an existing keystore uses a different password.
        fs::remove_file(&keystore).map_err(|e| {
            format!(
                "failed to remove existing keystore {} before regeneration: {e}",
                keystore.display()
            )
        })?;
    }

    ensure_private_parent_dir(&keystore)?;
    let password = generate_random_base62_password(32)?;
    write_private_pass_file(&pass_file, &password)?;

    run_checked(
        Command::new("keytool")
            .arg("-genkeypair")
            .arg("-keystore")
            .arg(&keystore)
            .arg("-storetype")
            .arg("PKCS12")
            .arg("-alias")
            .arg(&opts.alias)
            .arg("-keyalg")
            .arg("RSA")
            .arg("-keysize")
            .arg("4096")
            .arg("-validity")
            .arg("10000")
            .arg("-dname")
            .arg(RELEASE_KEYSTORE_DNAME)
            .arg("-storepass:file")
            .arg(&pass_file)
            .arg("-keypass:file")
            .arg(&pass_file),
        "keytool -genkeypair (release)",
    )?;
    set_private_file_mode(&keystore)?;

    let sha256_fingerprint =
        read_keystore_sha256_fingerprint(&keystore, &opts.alias, &pass_file)?;
    Ok(GeneratedAndroidKeystore {
        keystore,
        pass_file,
        alias: opts.alias.clone(),
        sha256_fingerprint,
    })
}

fn resolve_release_pass_source(
    opts: &AndroidBuildOpts,
    env_cfg: &AndroidSigningEnv,
    keystore: &Path,
) -> Result<AndroidPassSource, String> {
    if let Some(path) = &opts.keystore_pass_file {
        return if path.is_file() {
            Ok(AndroidPassSource::File(path.clone()))
        } else {
            Err(format!(
                "Android keystore password file not found: {}",
                path.display()
            ))
        };
    }
    if let Some(path) = &env_cfg.pass_file {
        return if path.is_file() {
            Ok(AndroidPassSource::File(path.clone()))
        } else {
            Err(format!(
                "{ENV_ANDROID_KEYSTORE_PASS_FILE} points to missing file: {}",
                path.display()
            ))
        };
    }
    if env_cfg.has_pass_env_var {
        return Ok(AndroidPassSource::EnvVar(
            ENV_ANDROID_KEYSTORE_PASS.to_owned(),
        ));
    }
    let sibling = sibling_pass_file(keystore);
    if sibling.is_file() {
        return Ok(AndroidPassSource::File(sibling));
    }
    Err(format!(
        "Android release keystore password not found for {} (expected sibling {}, --keystore-pass-file, {ENV_ANDROID_KEYSTORE_PASS_FILE}, or {ENV_ANDROID_KEYSTORE_PASS})",
        keystore.display(),
        sibling.display()
    ))
}

fn resolve_release_signing(
    opts: &AndroidBuildOpts,
    env_cfg: &AndroidSigningEnv,
) -> Result<ResolvedAndroidSigning, String> {
    let keystore_opt = opts
        .keystore
        .clone()
        .or_else(|| env_cfg.keystore.clone())
        .or_else(|| env_cfg.home.as_deref().map(default_release_keystore_path));
    let Some(keystore) = keystore_opt else {
        return Err(format!(
            "Android release keystore not configured. Run `cargo xtask android-keygen` or set {ENV_ANDROID_KEYSTORE}."
        ));
    };
    if !keystore.is_file() {
        return Err(format!(
            "Android release keystore not found at {}. Run `cargo xtask android-keygen` or set {ENV_ANDROID_KEYSTORE}.",
            keystore.display()
        ));
    }
    let alias = opts
        .key_alias
        .clone()
        .or_else(|| env_cfg.key_alias.clone())
        .unwrap_or_else(|| DEFAULT_RELEASE_KEY_ALIAS.to_owned());
    let pass_source = resolve_release_pass_source(opts, env_cfg, &keystore)?;
    Ok(ResolvedAndroidSigning::Release {
        keystore,
        alias,
        pass_source,
    })
}

fn resolve_android_signing(
    opts: &AndroidBuildOpts,
    env_cfg: &AndroidSigningEnv,
    debug_keystore: &Path,
) -> Result<ResolvedAndroidSigning, String> {
    let effective_policy = match opts.signing_policy {
        AndroidSigningPolicy::ForceDebug => AndroidSigningPolicy::ForceDebug,
        AndroidSigningPolicy::RequireRelease => AndroidSigningPolicy::RequireRelease,
        AndroidSigningPolicy::Auto if opts.dev => AndroidSigningPolicy::ForceDebug,
        AndroidSigningPolicy::Auto if env_cfg.release_sign_required => {
            AndroidSigningPolicy::RequireRelease
        }
        AndroidSigningPolicy::Auto => AndroidSigningPolicy::Auto,
    };

    match effective_policy {
        AndroidSigningPolicy::ForceDebug => Ok(ResolvedAndroidSigning::Debug {
            keystore: debug_keystore.to_path_buf(),
        }),
        AndroidSigningPolicy::RequireRelease => resolve_release_signing(opts, env_cfg),
        AndroidSigningPolicy::Auto => match resolve_release_signing(opts, env_cfg) {
            Ok(release) => Ok(release),
            Err(_) => Ok(ResolvedAndroidSigning::Debug {
                keystore: debug_keystore.to_path_buf(),
            }),
        },
    }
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
  cargo xtask build-android [--abi arm64-v8a|x86_64|all] [--out <APK_PATH>] [--dev]
                            [--release-sign | --debug-sign]
                            [--keystore <PATH>] [--key-alias <ALIAS>] [--keystore-pass-file <PATH>]"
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
    let debug_keystore = root.join("target").join("android").join("debug.keystore");
    let signing_env = AndroidSigningEnv::from_process_env();
    let signing = resolve_android_signing(opts, &signing_env, &debug_keystore)?;
    if matches!(signing, ResolvedAndroidSigning::Debug { .. })
        && !opts.dev
        && opts.signing_policy == AndroidSigningPolicy::Auto
    {
        eprintln!(
            "note: no Android release keystore found; falling back to debug keystore ({}). Run `cargo xtask android-keygen` to generate a release signing key.",
            debug_keystore.display()
        );
    }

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

    align_and_sign_apk(&toolchain, &dirs.work, &base_apk, out_apk, &signing)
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
    toolchain: &AndroidToolchain,
    work: &Path,
    base_apk: &Path,
    out_apk: &Path,
    signing: &ResolvedAndroidSigning,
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

    if let ResolvedAndroidSigning::Debug { keystore } = signing {
        ensure_debug_keystore_at(keystore)?;
    }
    let idsig_path = idsig_sidecar_path(out_apk);
    if idsig_path.exists() {
        let _ = fs::remove_file(&idsig_path);
    }
    let apksigner = toolchain.build_tools.join("apksigner");
    let mut sign_cmd = Command::new(&apksigner);
    sign_cmd.args(apksigner_sign_args(signing, &aligned_apk, out_apk));
    run_checked(&mut sign_cmd, "apksigner sign")?;

    let mut verify_cmd = Command::new(&apksigner);
    verify_cmd.args(apksigner_verify_args(out_apk));
    run_checked(&mut verify_cmd, "apksigner verify")?;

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
///
/// Per `apksigner sign --help`, omitting `--key-pass` for a KeyStore key instructs `apksigner` to
/// reuse the `--ks-pass` password. Passing `--ks-pass file:<p>` and `--key-pass file:<p>` against
/// the same single-line password file fails at EOF when reading the second line.
fn apksigner_sign_args(
    signing: &ResolvedAndroidSigning,
    aligned_apk: &Path,
    out_apk: &Path,
) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = vec![
        "sign".into(),
        "--v4-signing-enabled".into(),
        "false".into(),
    ];
    match signing {
        ResolvedAndroidSigning::Release {
            keystore,
            alias,
            pass_source,
        } => {
            let mut ks_pass = std::ffi::OsString::new();
            match pass_source {
                AndroidPassSource::File(path) => {
                    ks_pass.push("file:");
                    ks_pass.push(path.as_os_str());
                }
                AndroidPassSource::EnvVar(var_name) => {
                    ks_pass.push("env:");
                    ks_pass.push(var_name);
                }
            }
            args.extend([
                "--ks".into(),
                keystore.as_os_str().to_os_string(),
                "--ks-key-alias".into(),
                alias.into(),
                "--ks-pass".into(),
                ks_pass,
            ]);
        }
        ResolvedAndroidSigning::Debug { keystore } => {
            args.extend([
                "--ks".into(),
                keystore.as_os_str().to_os_string(),
                "--ks-key-alias".into(),
                "androiddebugkey".into(),
                "--ks-pass".into(),
                "pass:android".into(),
                "--key-pass".into(),
                "pass:android".into(),
            ]);
        }
    }
    args.extend([
        "--out".into(),
        out_apk.as_os_str().to_os_string(),
        aligned_apk.as_os_str().to_os_string(),
    ]);
    args
}

fn apksigner_verify_args(out_apk: &Path) -> Vec<std::ffi::OsString> {
    vec![
        "verify".into(),
        "--print-certs".into(),
        out_apk.as_os_str().to_os_string(),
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

fn ensure_debug_keystore_at(ks: &Path) -> Result<(), String> {
    if let Some(parent) = ks.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    if ks.is_file() {
        return Ok(());
    }
    run_checked(
        Command::new("keytool")
            .arg("-genkeypair")
            .arg("-v")
            .arg("-keystore")
            .arg(ks)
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
    )
}

#[cfg(test)]
mod tests {
    use super::{
        AndroidAbi, AndroidAbiSelection, AndroidBuildOpts, AndroidKeygenOpts, AndroidPassSource,
        AndroidSigningEnv, AndroidSigningPolicy, DEFAULT_RELEASE_KEY_ALIAS,
        ENV_ANDROID_KEYSTORE_PASS, ResolvedAndroidSigning, apksigner_sign_args,
        apksigner_verify_args, generate_android_release_keystore, idsig_sidecar_path,
        parse_android_keygen_opts, parse_android_opts, resolve_android_signing,
    };
    use std::ffi::OsStr;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

    struct TestTempDir {
        path: PathBuf,
    }

    impl TestTempDir {
        fn new() -> Self {
            let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("folio-xtask-android-test-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("should create temp test directory");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    fn touch(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("should create parent dir");
        }
        fs::write(path, b"placeholder").expect("should write placeholder file");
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
                signing_policy: AndroidSigningPolicy::Auto,
                keystore: None,
                key_alias: None,
                keystore_pass_file: None,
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
                signing_policy: AndroidSigningPolicy::Auto,
                keystore: None,
                key_alias: None,
                keystore_pass_file: None,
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
    fn parse_android_opts_parses_signing_flags_and_rejects_conflicts() {
        let rel = parse_android_opts(&args(&[
            "--release-sign",
            "--keystore",
            "/tmp/r.jks",
            "--key-alias",
            "my-key",
            "--keystore-pass-file",
            "/tmp/r.pass",
        ]))
        .expect("release signing options should parse");
        assert_eq!(rel.signing_policy, AndroidSigningPolicy::RequireRelease);
        assert_eq!(rel.keystore, Some(PathBuf::from("/tmp/r.jks")));
        assert_eq!(rel.key_alias.as_deref(), Some("my-key"));
        assert_eq!(rel.keystore_pass_file, Some(PathBuf::from("/tmp/r.pass")));

        let dbg = parse_android_opts(&args(&["--debug-sign"])).expect("debug-sign should parse");
        assert_eq!(dbg.signing_policy, AndroidSigningPolicy::ForceDebug);

        assert!(parse_android_opts(&args(&["--release-sign", "--debug-sign"])).is_err());
        assert!(parse_android_opts(&args(&["--keystore"])).is_err());
        assert!(parse_android_opts(&args(&["--key-alias"])).is_err());
        assert!(parse_android_opts(&args(&["--key-alias", ""])).is_err());
        assert!(parse_android_opts(&args(&["--keystore-pass-file"])).is_err());
    }

    #[test]
    fn parse_android_keygen_opts_parses_defaults_and_overrides() {
        let defaults = parse_android_keygen_opts(&[]).expect("default keygen opts should parse");
        assert_eq!(
            defaults,
            AndroidKeygenOpts {
                out_keystore: None,
                pass_file: None,
                alias: DEFAULT_RELEASE_KEY_ALIAS.to_owned(),
                force: false,
            }
        );

        let custom = parse_android_keygen_opts(&args(&[
            "--out",
            "/tmp/k.jks",
            "--pass-file",
            "/tmp/k.pass",
            "--alias",
            "custom",
            "--force",
        ]))
        .expect("custom keygen opts should parse");
        assert_eq!(
            custom,
            AndroidKeygenOpts {
                out_keystore: Some(PathBuf::from("/tmp/k.jks")),
                pass_file: Some(PathBuf::from("/tmp/k.pass")),
                alias: "custom".to_owned(),
                force: true,
            }
        );

        assert!(parse_android_keygen_opts(&args(&["--out"])).is_err());
        assert!(parse_android_keygen_opts(&args(&["--pass-file"])).is_err());
        assert!(parse_android_keygen_opts(&args(&["--alias"])).is_err());
        assert!(parse_android_keygen_opts(&args(&["--alias", ""])).is_err());
        assert!(parse_android_keygen_opts(&args(&["--unknown"])).is_err());
    }

    #[test]
    fn resolve_android_signing_require_release_never_falls_back_to_debug() {
        let tmp = TestTempDir::new();
        let debug_ks = tmp.path().join("debug.keystore");
        let opts_req = parse_android_opts(&args(&["--release-sign"])).expect("opts should parse");
        let env_missing = AndroidSigningEnv {
            home: Some(tmp.path().to_path_buf()),
            ..AndroidSigningEnv::default()
        };

        let err_cli = resolve_android_signing(&opts_req, &env_missing, &debug_ks)
            .expect_err("RequireRelease via CLI with missing keystore must fail");
        assert!(
            err_cli.contains("android-keygen") && err_cli.contains("FOLIO_ANDROID_KEYSTORE"),
            "error should explain how to configure release keystore, got: {err_cli}"
        );

        let opts_auto = parse_android_opts(&[]).expect("opts should parse");
        let env_req = AndroidSigningEnv {
            home: Some(tmp.path().to_path_buf()),
            release_sign_required: true,
            ..AndroidSigningEnv::default()
        };
        assert!(
            resolve_android_signing(&opts_auto, &env_req, &debug_ks).is_err(),
            "RequireRelease via env with missing keystore must fail"
        );

        let release_ks = tmp.path().join("release.jks");
        touch(&release_ks);
        let env_no_pass = AndroidSigningEnv {
            keystore: Some(release_ks.clone()),
            ..AndroidSigningEnv::default()
        };
        assert!(
            resolve_android_signing(&opts_req, &env_no_pass, &debug_ks).is_err(),
            "RequireRelease with keystore but no password source must fail"
        );

        let opts_req_dev =
            parse_android_opts(&args(&["--release-sign", "--dev"])).expect("opts should parse");
        assert!(
            resolve_android_signing(&opts_req_dev, &env_missing, &debug_ks).is_err(),
            "RequireRelease with --dev and missing keystore must still fail"
        );

        let sibling_pass = tmp.path().join("release.pass");
        touch(&sibling_pass);
        assert_eq!(
            resolve_android_signing(&opts_req_dev, &env_no_pass, &debug_ks)
                .expect("RequireRelease with --dev and valid key must resolve Release"),
            ResolvedAndroidSigning::Release {
                keystore: release_ks.clone(),
                alias: DEFAULT_RELEASE_KEY_ALIAS.to_owned(),
                pass_source: AndroidPassSource::File(sibling_pass.clone()),
            }
        );

        let env_pass_ks = tmp.path().join("env-only.jks");
        touch(&env_pass_ks);
        let env_var_pass = AndroidSigningEnv {
            keystore: Some(env_pass_ks.clone()),
            has_pass_env_var: true,
            ..AndroidSigningEnv::default()
        };
        assert_eq!(
            resolve_android_signing(&opts_req, &env_var_pass, &debug_ks)
                .expect("env var password source should resolve"),
            ResolvedAndroidSigning::Release {
                keystore: env_pass_ks,
                alias: DEFAULT_RELEASE_KEY_ALIAS.to_owned(),
                pass_source: AndroidPassSource::EnvVar(ENV_ANDROID_KEYSTORE_PASS.to_owned()),
            }
        );

        let cli_ks = tmp.path().join("cli.jks");
        let cli_pass = tmp.path().join("cli.pass");
        touch(&cli_ks);
        touch(&cli_pass);
        let opts_override = parse_android_opts(&args(&[
            "--release-sign",
            "--keystore",
            cli_ks.to_str().expect("utf8 path"),
            "--key-alias",
            "cli-alias",
            "--keystore-pass-file",
            cli_pass.to_str().expect("utf8 path"),
        ]))
        .expect("override opts should parse");
        let env_other = AndroidSigningEnv {
            keystore: Some(release_ks),
            key_alias: Some("env-alias".to_owned()),
            pass_file: Some(sibling_pass),
            has_pass_env_var: true,
            ..AndroidSigningEnv::default()
        };
        assert_eq!(
            resolve_android_signing(&opts_override, &env_other, &debug_ks)
                .expect("CLI overrides should win over env"),
            ResolvedAndroidSigning::Release {
                keystore: cli_ks,
                alias: "cli-alias".to_owned(),
                pass_source: AndroidPassSource::File(cli_pass),
            }
        );
    }

    #[test]
    fn resolve_android_signing_auto_uses_release_when_present_else_debug() {
        let tmp = TestTempDir::new();
        let debug_ks = tmp.path().join("debug.keystore");
        let opts_auto = parse_android_opts(&[]).expect("opts should parse");
        let env_cfg = AndroidSigningEnv {
            home: Some(tmp.path().to_path_buf()),
            ..AndroidSigningEnv::default()
        };

        assert_eq!(
            resolve_android_signing(&opts_auto, &env_cfg, &debug_ks)
                .expect("Auto without release keystore should fall back to Debug"),
            ResolvedAndroidSigning::Debug {
                keystore: debug_ks.clone(),
            }
        );

        let default_ks = tmp
            .path()
            .join(".config")
            .join("folio")
            .join("android-release.jks");
        let default_pass = default_ks.with_extension("pass");
        touch(&default_ks);
        touch(&default_pass);

        assert_eq!(
            resolve_android_signing(&opts_auto, &env_cfg, &debug_ks)
                .expect("Auto with default release keystore should use Release"),
            ResolvedAndroidSigning::Release {
                keystore: default_ks,
                alias: DEFAULT_RELEASE_KEY_ALIAS.to_owned(),
                pass_source: AndroidPassSource::File(default_pass),
            }
        );

        let opts_dev = parse_android_opts(&args(&["--dev"])).expect("opts should parse");
        assert_eq!(
            resolve_android_signing(&opts_dev, &env_cfg, &debug_ks)
                .expect("--dev should force Debug even when release keystore exists"),
            ResolvedAndroidSigning::Debug {
                keystore: debug_ks.clone(),
            }
        );

        let opts_dbg = parse_android_opts(&args(&["--debug-sign"])).expect("opts should parse");
        assert_eq!(
            resolve_android_signing(&opts_dbg, &env_cfg, &debug_ks)
                .expect("--debug-sign should force Debug even when release keystore exists"),
            ResolvedAndroidSigning::Debug { keystore: debug_ks }
        );
    }

    #[test]
    fn apksigner_args_use_file_or_env_and_never_pass_literal_secret_for_release() {
        let release_file = ResolvedAndroidSigning::Release {
            keystore: PathBuf::from("/tmp/release.jks"),
            alias: "folio-release".to_owned(),
            pass_source: AndroidPassSource::File(PathBuf::from("/tmp/release.pass")),
        };
        let file_args = apksigner_sign_args(
            &release_file,
            Path::new("/tmp/aligned.apk"),
            Path::new("/tmp/folio.apk"),
        );
        let file_pairs: Vec<(&OsStr, &OsStr)> = file_args
            .windows(2)
            .map(|w| (w[0].as_os_str(), w[1].as_os_str()))
            .collect();
        assert!(file_pairs.contains(&(OsStr::new("--v4-signing-enabled"), OsStr::new("false"))));
        assert!(file_pairs.contains(&(OsStr::new("--ks"), OsStr::new("/tmp/release.jks"))));
        assert!(file_pairs.contains(&(OsStr::new("--ks-key-alias"), OsStr::new("folio-release"))));
        assert!(file_pairs.contains(&(
            OsStr::new("--ks-pass"),
            OsStr::new("file:/tmp/release.pass")
        )));
        assert!(
            !file_args.iter().any(|a| a.to_string_lossy().starts_with("pass:")),
            "release apksigner args must never pass literal pass:<secret>: {file_args:?}"
        );
        assert!(
            !file_args.iter().any(|a| a == OsStr::new("--key-pass")),
            "release file signing must omit --key-pass so apksigner does not read line 2: {file_args:?}"
        );

        let release_env = ResolvedAndroidSigning::Release {
            keystore: PathBuf::from("/tmp/release.jks"),
            alias: "folio-release".to_owned(),
            pass_source: AndroidPassSource::EnvVar(ENV_ANDROID_KEYSTORE_PASS.to_owned()),
        };
        let env_args = apksigner_sign_args(
            &release_env,
            Path::new("/tmp/aligned.apk"),
            Path::new("/tmp/folio.apk"),
        );
        let env_pairs: Vec<(&OsStr, &OsStr)> = env_args
            .windows(2)
            .map(|w| (w[0].as_os_str(), w[1].as_os_str()))
            .collect();
        assert!(env_pairs.contains(&(
            OsStr::new("--ks-pass"),
            OsStr::new("env:FOLIO_ANDROID_KEYSTORE_PASS")
        )));
        assert!(!env_args.iter().any(|a| a.to_string_lossy().starts_with("pass:")));

        let debug = ResolvedAndroidSigning::Debug {
            keystore: PathBuf::from("/tmp/debug.keystore"),
        };
        let dbg_args = apksigner_sign_args(
            &debug,
            Path::new("/tmp/aligned.apk"),
            Path::new("/tmp/folio.apk"),
        );
        let dbg_pairs: Vec<(&OsStr, &OsStr)> = dbg_args
            .windows(2)
            .map(|w| (w[0].as_os_str(), w[1].as_os_str()))
            .collect();
        assert!(dbg_pairs.contains(&(OsStr::new("--v4-signing-enabled"), OsStr::new("false"))));
        assert!(dbg_pairs.contains(&(OsStr::new("--ks-key-alias"), OsStr::new("androiddebugkey"))));
        assert!(dbg_pairs.contains(&(OsStr::new("--ks-pass"), OsStr::new("pass:android"))));
        assert!(dbg_pairs.contains(&(OsStr::new("--key-pass"), OsStr::new("pass:android"))));
        assert_eq!(
            idsig_sidecar_path(Path::new("/tmp/folio.apk")),
            PathBuf::from("/tmp/folio.apk.idsig")
        );
        assert_eq!(
            apksigner_verify_args(Path::new("/tmp/folio.apk")),
            vec![
                std::ffi::OsString::from("verify"),
                std::ffi::OsString::from("--print-certs"),
                std::ffi::OsString::from("/tmp/folio.apk"),
            ]
        );
    }

    #[test]
    fn android_keygen_creates_pkcs12_keystore_enforces_0600_and_protects_overwrite() {
        let tmp = TestTempDir::new();
        let nested = tmp.path().join("nested");
        let ks_path = nested.join("android-release.jks");
        let expected_pass_path = nested.join("android-release.pass");

        let opts = AndroidKeygenOpts {
            out_keystore: Some(ks_path.clone()),
            pass_file: None,
            alias: DEFAULT_RELEASE_KEY_ALIAS.to_owned(),
            force: false,
        };
        let first = generate_android_release_keystore(&opts, Some(tmp.path()))
            .expect("first keygen should create PKCS12 keystore");
        assert_eq!(first.keystore, ks_path);
        assert_eq!(first.pass_file, expected_pass_path);
        assert_eq!(first.alias, DEFAULT_RELEASE_KEY_ALIAS);
        assert!(ks_path.is_file());
        assert!(expected_pass_path.is_file());

        let first_pass = fs::read_to_string(&expected_pass_path).expect("should read pass file");
        let trimmed_pass = first_pass.trim();
        assert_eq!(trimmed_pass.len(), 32);
        assert!(trimmed_pass.chars().all(|c| c.is_ascii_alphanumeric()));
        assert!(
            !first.sha256_fingerprint.is_empty() && first.sha256_fingerprint.contains(':'),
            "expected colon-delimited SHA-256 fingerprint, got {:?}",
            first.sha256_fingerprint
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let ks_mode = fs::metadata(&ks_path)
                .expect("ks metadata")
                .permissions()
                .mode()
                & 0o777;
            let pass_mode = fs::metadata(&expected_pass_path)
                .expect("pass metadata")
                .permissions()
                .mode()
                & 0o777;
            let dir_mode = fs::metadata(&nested)
                .expect("parent dir metadata")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(ks_mode, 0o600, "keystore must be 0600");
            assert_eq!(pass_mode, 0o600, "pass file must be 0600");
            assert_eq!(dir_mode, 0o700, "created parent directory must be 0700");
        }

        let list_status = Command::new("keytool")
            .arg("-list")
            .arg("-keystore")
            .arg(&ks_path)
            .arg("-storetype")
            .arg("PKCS12")
            .arg("-alias")
            .arg(DEFAULT_RELEASE_KEY_ALIAS)
            .arg("-storepass:file")
            .arg(&expected_pass_path)
            .status()
            .expect("keytool -list should execute");
        assert!(list_status.success(), "generated keystore must open with keytool");

        let original_ks_bytes = fs::read(&ks_path).expect("should read original keystore");
        let overwrite_err = generate_android_release_keystore(&opts, Some(tmp.path()))
            .expect_err("keygen without --force must refuse to overwrite existing keystore");
        assert!(
            overwrite_err.contains("--force"),
            "overwrite error should mention --force, got: {overwrite_err}"
        );
        assert_eq!(fs::read(&ks_path).expect("re-read keystore"), original_ks_bytes);
        assert_eq!(
            fs::read_to_string(&expected_pass_path).expect("re-read pass file"),
            first_pass
        );

        let force_opts = AndroidKeygenOpts {
            force: true,
            ..opts
        };
        let second = generate_android_release_keystore(&force_opts, Some(tmp.path()))
            .expect("keygen with --force should overwrite existing keystore");
        assert_ne!(
            second.sha256_fingerprint, first.sha256_fingerprint,
            "forced regeneration must emit a fresh keypair"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&ks_path)
                    .expect("ks metadata")
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(&expected_pass_path)
                    .expect("pass metadata")
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }
}
