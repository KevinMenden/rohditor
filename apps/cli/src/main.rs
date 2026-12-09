mod cli;

/// Stack for the thread that runs the CLI: the size Linux gives its main thread.
/// Windows gives only 1 MiB, which the clap parser of a debug build overflows.
const STACK_BYTES: usize = 8 * 1024 * 1024;

fn main() -> anyhow::Result<()> {
    std::thread::Builder::new()
        .name("rohditor-cli".to_owned())
        .stack_size(STACK_BYTES)
        .spawn(cli::run)?
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}
