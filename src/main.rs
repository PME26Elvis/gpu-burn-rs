fn main() {
    if let Err(error) = gpu_burn_rs::cli::entry() {
        eprintln!("Error: {error:#}");
        std::process::exit(1);
    }
}
