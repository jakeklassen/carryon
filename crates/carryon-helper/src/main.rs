//! Started by Carryon, not by people. See the library.

use std::{
    env,
    io::{self, BufReader, BufWriter},
    process::ExitCode,
};

use carryon_helper::{BUILD, OTHER_VERSION, PROTOCOL, VERSION, work};

fn main() -> ExitCode {
    match env::args().nth(1).as_deref() {
        // The app reads this to tell whether it can use this helper, and
        // whether it has a newer one.
        Some("--version") => {
            println!("carryon-helper {PROTOCOL} {VERSION} {BUILD}");
            ExitCode::SUCCESS
        }
        // The app says which protocol it is about to speak.
        Some("serve") if env::args().nth(2) != Some(PROTOCOL.to_string()) => {
            eprintln!("the helper here is for {OTHER_VERSION}");
            ExitCode::FAILURE
        }
        Some("serve") => {
            let input = BufReader::new(io::stdin().lock());
            let output = BufWriter::new(io::stdout().lock());
            match work::serve(input, output) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("carryon-helper: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        _ => {
            eprintln!("Carryon uses this program to read and save Claude sessions here.");
            ExitCode::FAILURE
        }
    }
}
