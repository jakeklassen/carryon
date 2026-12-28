//! Checks hosts from a terminal:
//! `cargo run -p carryon-hosts --example verify -- local wsl:Ubuntu ssh:mini`.
//! `vault:mini:~/folder` checks a vault folder over SSH, creating it.

use std::time::Instant;

use carryon_hosts::{Connection, Host, verify, wsl};

fn main() {
    println!("distros: {:?}", wsl::distros());
    for arg in std::env::args().skip(1) {
        let start = Instant::now();
        let report = match arg.split_once(':') {
            Some(("wsl", distro)) => verify::verify(&Host::new(Connection::Wsl {
                distro: distro.into(),
            })),
            Some(("ssh", name)) => {
                verify::verify(&Host::new(Connection::ssh(name).expect("a host name")))
            }
            Some(("vault", rest)) => {
                let (name, path) = rest.split_once(':').expect("vault:host:path");
                let host = Host::new(Connection::ssh(name).expect("a host name"));
                verify::verify_vault(&host, path)
            }
            _ => verify::verify(&Host::new(Connection::ThisMachine)),
        };
        println!("\n{arg}: {:?} in {:?}", report.outcome(), start.elapsed());
        println!(
            "  has a vault: {}, helper: {:?}",
            report.has_vault, report.helper
        );
        for check in report.checks {
            println!("  {:?} {}: {}", check.outcome, check.name, check.detail);
            if let Some(fix) = check.fix {
                println!("      {fix}");
            }
        }
    }
}
