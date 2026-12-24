//! Duydaş server: accounts, channels, messages and the gateway in one program. What it does is in
//! [`duydas_server::program`].

fn main() -> std::process::ExitCode {
    duydas_server::program::main()
}
