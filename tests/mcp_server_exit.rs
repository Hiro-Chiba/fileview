//! A command started by the MCP server must not outlive it.
#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::Duration;

#[test]
fn a_signal_that_ends_the_server_stops_the_running_command() {
    let temp = tempfile::tempdir().unwrap();
    let makefile = "all:\n\t@echo $$$$ > pid.tmp; mv pid.tmp pid; exec sleep 60\n";
    fs::write(temp.path().join("Makefile"), makefile).unwrap();
    let mut server = Command::new(env!("CARGO_BIN_EXE_fv"))
        .arg("--mcp-server")
        .arg(temp.path())
        .env("HOME", temp.path())
        .env("XDG_CACHE_HOME", temp.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let call = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_build","arguments":{"command":"make"}}}"#;
    writeln!(server.stdin.as_mut().unwrap(), "{call}").unwrap();

    let wait_for = |done: &dyn Fn() -> bool| {
        (0..1000).any(|_| {
            sleep(Duration::from_millis(10));
            done()
        })
    };
    let pid_file = temp.path().join("pid");
    let started = wait_for(&|| pid_file.exists());
    // SAFETY: the server is a child that has not been waited for.
    unsafe { libc::kill(server.id() as libc::pid_t, libc::SIGTERM) };
    server.wait().unwrap();

    assert!(started, "the build did not start");
    let command: libc::pid_t = fs::read_to_string(pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // SAFETY: signal 0 only checks whether the process exists.
    assert!(wait_for(&|| unsafe { libc::kill(command, 0) != 0 }));
}
