// SPDX-License-Identifier: Apache-2.0

//! fragcap command line binary.
//!
//! A shim over [`fragcap_cli::run`]. Every behavior and every test lives in the
//! library, so the whole command surface is driven from `run` without spawning
//! a process; this file only turns the library's [`fragcap_cli::Exit`] into the
//! process exit code.

use std::process::exit;

fn main() {
    #[cfg(windows)]
    {
        let mut args = std::env::args_os();
        args.next();
        if args.next().as_deref() == Some(std::ffi::OsStr::new(fragcap_cli::INTERNAL_HOST_GATE_ARG))
        {
            exit(fragcap_cli::run_internal_host_gate(args));
        }
    }
    exit(fragcap_cli::run(std::env::args_os()).code() as i32);
}
