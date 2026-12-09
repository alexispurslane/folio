fn main() -> iced::Result {
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "-V" | "--version" => {
                println!("folio {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "-h" | "--help" => {
                println!(
                    "folio {} - native WYSIWYG Markdown focus writer\n\nUsage: folio [FILES...]\n\nOptions:\n  -h, --help     Show this help message\n  -V, --version  Show version information",
                    env!("CARGO_PKG_VERSION")
                );
                return Ok(());
            }
            _ => {}
        }
    }
    folio_ui::run()
}
