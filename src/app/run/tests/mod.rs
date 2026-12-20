use super::*;

/// Parse an argv into a `Cli` the way the binary does.
fn parse(args: &[&str]) -> Cli {
    Cli::try_parse_from(args).expect("args should parse")
}

mod aureliaworks;
/// Run `f` with the binary's big stack.
fn with_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    // Clap's derive needs it in debug.
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap()
}

mod parse;
mod progress;
mod routing;
mod snapshots;
