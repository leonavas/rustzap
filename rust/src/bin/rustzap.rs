fn main() -> std::process::ExitCode {
    rustzap::bridge::run(std::env::args_os())
}
