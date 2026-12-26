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
    // A click on a notification starts it like this, on Linux.
    let mut words = args.iter().filter_map(|word| word.to_str());
    let thread = words.find_map(|word| word.strip_prefix(globe_host::THREAD));
    globe::run(thread.map(str::to_owned));
    ExitCode::SUCCESS
}
