use std::io;
use std::process::ExitCode;

use ipc_filter_farm::{app, options, pipe_run, tools};

fn usage() {
    println!(
        "usage: ipc-filter-farm <subcommand> [options]\n\n\
         subcommands:\n\
         \x20 server     Run the multithreaded filter/echo IPC server\n\
         \x20 client     Run a pipelined IPC client\n\
         \x20 pipe-run   Launch anonymous pipe server and clients\n\
         \x20 clean-ipc  Reclaim owned leftover IPC resources after abnormal exit\n\
         \x20 inspect    Wait for channel readiness and print metadata / MQ limits\n\
         \x20 aggregate  Validate raw client/server CSVs and append a summary row"
    );
}

fn dispatch() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((cmd, rest)) = args.split_first() else {
        usage();
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    };
    match cmd.as_str() {
        "-h" | "--help" => {
            usage();
            Ok(())
        }
        "server" => match options::parse_app_options(rest, true)? {
            Some(opt) => app::run_server(opt),
            None => Ok(()),
        },
        "client" => match options::parse_app_options(rest, false)? {
            Some(opt) => app::run_client(opt),
            None => Ok(()),
        },
        "pipe-run" => pipe_run::run(rest),
        "clean-ipc" => tools::run_clean_ipc(rest),
        "inspect" => tools::run_inspect(rest),
        "aggregate" => tools::run_aggregate(rest),
        _ => Err(io::Error::from_raw_os_error(libc::EINVAL)),
    }
}

fn main() -> ExitCode {
    match dispatch() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ipc-filter-farm: {e}");
            ExitCode::FAILURE
        }
    }
}
