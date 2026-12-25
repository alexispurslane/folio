//! CLI utility invoked at Nix build time to compile SCOWL + Wiktionary into `en.fst`.

use folio_core::time::Instant;
use folio_spell::build_dictionary_fst;
use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let mut scowl_dir: Option<PathBuf> = None;
    let mut wiktionary_dz: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--scowl-dir" => scowl_dir = args.next().map(PathBuf::from),
            "--wiktionary-dz" => wiktionary_dz = args.next().map(PathBuf::from),
            "--output" => output = args.next().map(PathBuf::from),
            other => {
                eprintln!("Unknown argument: {other}");
                std::process::exit(2);
            }
        }
    }

    let (Some(scowl), Some(wiki), Some(out)) = (scowl_dir, wiktionary_dz, output) else {
        eprintln!(
            "Usage: folio-dict-build --scowl-dir <DIR> --wiktionary-dz <FILE> --output <FST>"
        );
        std::process::exit(2);
    };

    let t0 = Instant::now();
    match build_dictionary_fst(&scowl, &wiki, &out) {
        Ok(stats) => {
            eprintln!(
                "Built {} in {:.2}s: {} unique words ({} SCOWL, {} Wiktionary entries), {:.2} MiB FST",
                out.display(),
                t0.elapsed().as_secs_f64(),
                stats.total_words,
                stats.scowl_words,
                stats.wiktionary_entries,
                stats.fst_bytes as f64 / (1024.0 * 1024.0),
            );
        }
        Err(e) => {
            eprintln!("folio-dict-build failed: {e}");
            std::process::exit(1);
        }
    }
}
