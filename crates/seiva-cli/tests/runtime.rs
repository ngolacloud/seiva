//! How the CLI behaves as a process: who gets the signal that stops it, what a reader
//! that leaves early does to it, and what the code it generates puts on the wire.

#![cfg(unix)]

use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn seiva(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_seiva"));
    command.args(args).current_dir(dir);
    command
}

fn project(name: &str) -> PathBuf {
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("runtime-{name}"));
    if tmp.exists() {
        std::fs::remove_dir_all(&tmp).expect("clearing the scratch dir");
    }
    std::fs::create_dir_all(&tmp).expect("creating the scratch dir");
    let out = seiva(&tmp, &["project", "new", "shop"]).output();
    assert!(out.expect("seiva").status.success());
    tmp.join("shop")
}

fn kill(signal: &str, pid: &str) -> bool {
    Command::new("kill")
        .args([signal, pid])
        .stderr(Stdio::null())
        .status()
        .expect("kill")
        .success()
}

/// Waits up to ten seconds for `ready`.
fn wait_for<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "no {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn stopping_seiva_stops_the_server_it_started() {
    let root = project("sigterm");
    let bin = root.join("fake-bin");
    std::fs::create_dir_all(&bin).expect("fake-bin");
    // A stand-in for `cargo run`, which becomes the server the same way. `start` first
    // asks for `cargo watch`, which is not there.
    let cargo = bin.join("cargo");
    std::fs::write(
        &cargo,
        "#!/bin/sh\n[ \"$1\" = run ] || exit 1\necho $$ > server.tmp\nmv server.tmp server.pid\nexec sleep 30\n",
    )
    .expect("a cargo");
    std::fs::set_permissions(&cargo, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    // A shell that stays as the parent of what it is given, as `sh` does on the Linux CI
    // runner; the one on macOS steps aside by itself and would hide the defect.
    let sh = bin.join("sh");
    std::fs::write(&sh, "#!/bin/sh\neval \"$2\"\nexit $?\n").expect("an sh");
    std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let manifest = std::fs::read_to_string(root.join("seiva.toml")).expect("seiva.toml");
    std::fs::write(
        root.join("seiva.toml"),
        manifest.replace("[tasks]\n", "[tasks]\nserve = \"cargo run\"\n"),
    )
    .expect("a task");
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );

    // `start` refuses a port in use, and 8080 may well be.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("a free port")
        .port()
        .to_string();
    for args in [
        &["start", "--no-watch", "--port", &port][..],
        &["task", "serve"],
    ] {
        let pid_file = root.join("server.pid");
        let _ = std::fs::remove_file(&pid_file);
        let mut child = seiva(&root, args)
            .env("PATH", &path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("seiva");
        let server = wait_for("server", || std::fs::read_to_string(&pid_file).ok());
        let server = server.trim();
        assert!(kill("-TERM", &child.id().to_string()));
        let status = child.wait().expect("waiting for seiva");
        let survived = kill("-0", server);
        if survived {
            kill("-KILL", server);
        }
        assert!(!survived, "{args:?}: the server outlived seiva");
        assert_eq!(status.signal(), Some(15), "{args:?}: {status}");
    }
}

#[test]
fn a_reader_that_leaves_early_changes_nothing() {
    let root = project("pipe");
    let closed = || {
        let (ours, theirs) = UnixStream::pair().expect("a pair");
        drop(theirs);
        Stdio::from(OwnedFd::from(ours))
    };
    for args in [
        &["--help"][..],
        &["module", "new", "orders"],
        &["lint"],
        &["version"],
        &["completion", "bash"],
        &["module", "new", "notes", "--dry-run"],
    ] {
        let status = seiva(&root, args)
            .stdout(closed())
            .stderr(closed())
            .status()
            .expect("seiva");
        assert_eq!(status.code(), Some(0), "{args:?}");
    }
    assert!(root.join("modules/orders/facade/src/lib.rs").is_file());
}

#[test]
fn a_generated_module_sends_its_ids_as_strings() {
    let root = project("wire-id");
    for (name, shape, facade) in [
        ("orders", "layered", "modules/orders/facade/src/lib.rs"),
        ("notes", "lite", "modules/notes/src/facade.rs"),
    ] {
        let out = seiva(&root, &["module", "new", name, "--shape", shape]).output();
        assert!(out.expect("seiva").status.success());
        let source = std::fs::read_to_string(root.join(facade)).expect(facade);
        assert!(source.contains("pub id: WireId,"), "{facade}");
        assert!(!source.contains("u128"), "{facade}: {source}");
    }
}
