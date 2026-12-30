fn main() -> std::process::ExitCode {
    if let Some(code) = globe_remote::forward_guard() {
        return code;
    }
    globe::run()
}
