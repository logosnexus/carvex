//! Command-line entry point for CarveX.
#![cfg_attr(not(test), deny(clippy::print_stdout, clippy::print_stderr))]

fn main() {
    let code = match carvex::cli::run() {
        Ok(code) => code,
        Err(err) => {
            carvex::ui::fatal(&err);
            1
        }
    };
    // Let the display thread print everything that is queued before exiting.
    carvex::ui::shutdown();
    std::process::exit(code);
}
