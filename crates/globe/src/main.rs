use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    // The process that owns the agents is this program too. It has no window,
    // so it starts before any of GPUI does.
    if let [first, data] = args.as_slice()
        && first == "host"
    {
        return globe_host::main(data.into());
    }
    globe::run();
    ExitCode::SUCCESS
}
