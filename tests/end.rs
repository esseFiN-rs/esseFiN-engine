//! What a program is told when the system asks it to end.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use essefin_engine::runtime;

const ME: &str = "ESSEFIN_TEST_ENDS";

fn ask(child: &Child, signal: &str) {
    assert!(Command::new("kill").args([signal, &child.id().to_string()]).status().unwrap().success());
}

/// This test starts itself again: that one is asked.
#[test]
fn the_first_time_it_ends_by_itself_and_the_second_at_once() {
    if std::env::var_os(ME).is_some() {
        let asked = runtime::asked_to_end();
        std::thread::sleep(Duration::from_millis(300));
        let say = |what: &str| {
            println!("{what}");
            std::io::stdout().flush().unwrap();
        };
        say("\nhere");
        runtime::handle().block_on(asked);
        say("\nasked");
        std::thread::sleep(Duration::from_secs(20));
        return;
    }
    for (signal, number) in [("-TERM", 15), ("-INT", 2)] {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "the_first_time_it_ends_by_itself_and_the_second_at_once", "--nocapture"])
            .env(ME, "1")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok);
        assert!(lines.any(|l| l == "here"));
        ask(&child, signal);
        assert!(lines.any(|l| l == "asked"), "it still runs");
        let start = Instant::now();
        ask(&child, signal);
        assert_eq!(child.wait().unwrap().code(), Some(128 + number));
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
