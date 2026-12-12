//! Command-line entry point for Lazare.
#![cfg_attr(not(test), deny(clippy::print_stdout, clippy::print_stderr))]

fn main() {
    let code = match lazare::cli::run() {
        Ok(code) => code,
        Err(err) => {
            lazare::ui::fatal(&err);
            1
        }
    };
    // Let the display thread print everything that is queued before exiting.
    lazare::ui::shutdown();
    std::process::exit(code);
}
