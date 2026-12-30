use super::{Decoder, History, Notice, Shell};
use crate::Fault;
use async_io::{Timer, block_on};
use futures_lite::FutureExt;
use globe_core::git::Workspace;
use std::time::Duration;

#[test]
fn utf8_survives_every_read_boundary_and_recovers_after_bad_bytes() {
    let bytes = b"a\xff\xe5\x90\x8d\xf0\x9f\x98\x80z";
    for cut in 0..=bytes.len() {
        let mut decoder = Decoder::default();
        let first = decoder.push(&bytes[..cut]);
        assert_eq!(first + &decoder.push(&bytes[cut..]), "a�名😀z");
    }
}

#[test]
fn clearing_history_keeps_an_unfinished_control_sequence_private() {
    let mut history = History::default();
    history.append("old\x1b]0;title");
    history.clear();
    history.append(" remainder\x07new");
    assert_eq!(history.tail(32), "new");
}

#[test]
fn replay_skips_clipped_sequences_and_keeps_executed_controls() {
    for (input, budget, expected) in [
        ("aaaa\nx名😀yz\n", 9, "😀yz\n"),
        ("\x1b[3\r\n1mREADY", 9, "\r\nREADY"),
        ("\x1b]0;title\x1b[?2004hREADY", 15, "\x1b[?2004hREADY"),
        ("\x1b]0;title\x1b\\READY", 10, "READY"),
        ("\x1bPpayload\x1b\\READY", 9, "READY"),
        ("\x1b[3\r\n1\x1b", 4, "\r\n\x1b"),
        ("\x1b[3\r\n1234567", 9, "\r\n"),
        ("\x1b[33mHELLO", 0, ""),
    ] {
        let mut history = History::default();
        for ch in input.chars() {
            history.append(ch.encode_utf8(&mut [0; 4]));
        }
        assert_eq!(history.tail(budget), expected, "{input:?}");
        assert_eq!(history.tail(usize::MAX), input);
    }
}

#[test]
fn replay_remembers_an_escaped_prefix_evicted_during_streaming() {
    let mut history = History::default();
    let limit = 512 * 1024;
    history.append("\x1b]0;");
    history.append(&"x".repeat(limit + 1));
    assert_eq!(history.tail(limit), "");
    history.append("title\x07ok");
    assert_eq!(history.tail(usize::MAX), "ok");
    history.append(&"a".repeat(limit - 1));
    assert_eq!(
        history.tail(usize::MAX),
        format!("k{}", "a".repeat(limit - 1))
    );
    history.append("名😀");
    assert_eq!(history.tail(6), "😀");
}

fn run_shell(command: &str) -> (String, Option<i32>, Option<i32>) {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().canonicalize().unwrap();
    let checked = Workspace::Project(path.clone()).check().unwrap();
    let mut shell = Shell::spawn(checked, 80, 24).unwrap();
    block_on(
        async {
            let pid = shell.pid;
            assert_eq!(
                shell.write(std::process::id(), "exit 99\n").await,
                Err(Fault::Stale)
            );
            shell.resize(91, 37).unwrap();
            shell.write(pid, command).await.unwrap();
            let mut output = String::new();
            loop {
                match shell.next().await.unwrap() {
                    Notice::Output(text) => {
                        assert!(!text.is_empty() && text.len() <= 16 * 1024);
                        output.push_str(&text);
                    }
                    Notice::Exited { code, signal } => {
                        assert_eq!(shell.write(pid, "exit\n").await, Err(Fault::Stale));
                        assert_eq!(shell.resize(80, 24), Err(Fault::Stale));
                        assert!(output.contains(path.to_str().unwrap()), "{output:?}");
                        return (output, code, signal);
                    }
                }
            }
        }
        .or(async {
            Timer::after(Duration::from_secs(10)).await;
            panic!("shell did not exit");
        }),
    )
}

#[test]
fn checked_shell_uses_the_requested_grid_and_drains_output_before_exit() {
    let (output, code, signal) = run_shell(
        "pwd -P; /bin/stty size; printf 'env=%s,%s,%s,%s,%s\\n' \"$TERM\" \"$COLORTERM\" \"$ENV\" \"$BASH_ENV\" \"$HISTFILE\"; exit 27\n",
    );
    assert_eq!((code, signal), (Some(27), None));
    assert!(output.contains("37 91"), "{output:?}");
    assert!(
        output.contains("env=xterm-256color,truecolor,/dev/null,/dev/null,/dev/null"),
        "{output:?}"
    );
}

#[test]
fn killed_shell_reports_its_signal_and_flushes_an_incomplete_character() {
    let (output, code, signal) = run_shell("pwd -P; printf 'partial=\\342'; kill -KILL \"$$\"\n");
    assert_eq!((code, signal), (None, Some(9)));
    assert!(output.ends_with("partial=�"), "{output:?}");
}
