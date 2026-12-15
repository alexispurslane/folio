//! Release signing CLI for Folio hybrid classical + post-quantum (`Ed25519` + `ML-DSA-65`)
//! direct artifact signatures.
//!
//! Usage:
//!   folio-sign keygen <seckey_path> <pubkey_path>
//!   folio-sign sign   <seckey_path> <artifact_path> <sig_out_path>
//!   folio-sign verify <pubkey_path> <artifact_path> <sig_path>

use folio_integrations::release_sig::{
    HybridReleaseKeyPair, HybridReleasePublicKey, verify_artifact_file,
};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

fn write_private_file_no_clobber(path: &Path, contents: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path).map_err(|e| {
        format!(
            "refusing to overwrite or open secret key `{}`: {e}",
            path.display()
        )
    })?;
    file.write_all(contents)
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("failed to write secret key `{}`: {e}", path.display()))
}

fn cmd_keygen(seckey_path: &Path, pubkey_path: &Path) -> Result<(), String> {
    let (keypair, secret_text) = HybridReleaseKeyPair::generate_with_secret_text()?;
    let pubkey = keypair.public_key()?;
    write_private_file_no_clobber(seckey_path, secret_text.as_bytes())?;
    if let Some(parent) = pubkey_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;
    }
    fs::write(pubkey_path, pubkey.to_text())
        .map_err(|e| format!("failed to write public key `{}`: {e}", pubkey_path.display()))?;
    eprintln!(
        "Generated hybrid Ed25519 + ML-DSA-65 release keypair (fingerprint: {})",
        pubkey.fingerprint_hex()
    );
    Ok(())
}

fn cmd_sign(seckey_path: &Path, artifact_path: &Path, sig_out_path: &Path) -> Result<(), String> {
    let secret_text = fs::read_to_string(seckey_path)
        .map_err(|e| format!("failed to read secret key `{}`: {e}", seckey_path.display()))?;
    let keypair = HybridReleaseKeyPair::from_secret_text(&secret_text)?;
    let sig = keypair.sign_file(artifact_path)?;
    fs::write(sig_out_path, sig.to_text())
        .map_err(|e| format!("failed to write signature `{}`: {e}", sig_out_path.display()))?;
    Ok(())
}

fn cmd_verify(pubkey_path: &Path, artifact_path: &Path, sig_path: &Path) -> Result<(), String> {
    let pub_text = fs::read_to_string(pubkey_path)
        .map_err(|e| format!("failed to read public key `{}`: {e}", pubkey_path.display()))?;
    let pubkey = HybridReleasePublicKey::from_text(&pub_text)?;
    let sig_bytes = fs::read(sig_path)
        .map_err(|e| format!("failed to read signature `{}`: {e}", sig_path.display()))?;
    verify_artifact_file(artifact_path, &sig_bytes, &pubkey)?;
    eprintln!(
        "Verified {} (Ed25519 + ML-DSA-65, key {})",
        artifact_path.display(),
        pubkey.fingerprint_hex()
    );
    Ok(())
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("keygen") if args.len() == 3 => cmd_keygen(Path::new(&args[1]), Path::new(&args[2])),
        Some("sign") if args.len() == 4 => {
            cmd_sign(Path::new(&args[1]), Path::new(&args[2]), Path::new(&args[3]))
        }
        Some("verify") if args.len() == 4 => {
            cmd_verify(Path::new(&args[1]), Path::new(&args[2]), Path::new(&args[3]))
        }
        _ => Err(
            "usage:\n  folio-sign keygen <seckey_path> <pubkey_path>\n  folio-sign sign <seckey_path> <artifact_path> <sig_out_path>\n  folio-sign verify <pubkey_path> <artifact_path> <sig_path>"
                .to_owned(),
        ),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}
