use folio_ui::{CliAction, parse_cli_args};

fn main() -> iced::Result {
    match parse_cli_args(std::env::args().skip(1)) {
        Ok(CliAction::PrintVersion) => {
            println!("folio {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Ok(CliAction::PrintHelp) => {
            println!("{}", folio_ui::app::cli_usage());
            Ok(())
        }
        Ok(CliAction::Run(paths)) => folio_ui::run_with_paths(paths),
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(2);
        }
    }
}
