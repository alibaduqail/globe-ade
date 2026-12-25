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
    if let [first, socket] = args.as_slice()
        && first == "board"
    {
        return globe_host::pipe::main(socket.as_ref());
    }
    globe::run();
    ExitCode::SUCCESS
}
