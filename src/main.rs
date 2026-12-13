fn main() {
    if let Err(e) = gogogoscraper::cli::execute() {
        eprintln!("Error: {e:#}");
        std::process::exit(1);
    }
}
