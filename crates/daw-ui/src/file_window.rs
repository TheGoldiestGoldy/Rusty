// SPDX-License-Identifier: GPL-3.0-or-later
//! Native file and question windows that run beside the interface. Waiting
//! for one on the interface thread would freeze Rusty until it closes.
use std::{
    io::Read,
    process::{Child, Command, Stdio},
    sync::mpsc,
};

/// How the user left the window.
#[derive(Debug, PartialEq)]
pub(crate) enum Answer {
    /// Confirmed, with the window's raw output.
    Confirmed(Vec<u8>),
    Cancelled,
    Failed(String),
}

/// One open window. Dropping it closes the window.
pub(crate) struct FileWindow {
    child: Child,
    output: mpsc::Receiver<Vec<u8>>,
}

impl FileWindow {
    pub(crate) fn open(command: &mut Command) -> Result<Self, String> {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| format!("open file window: {error}"))?;
        let mut pipe = child.stdout.take().expect("stdout is piped");
        let (sender, output) = mpsc::channel();
        let reader = std::thread::Builder::new()
            .name("rusty-file-window".into())
            .spawn(move || {
                let mut bytes = Vec::new();
                let _ = pipe.read_to_end(&mut bytes);
                let _ = sender.send(bytes);
            });
        // From here on, dropping the window also closes the child.
        let window = Self { child, output };
        reader.map_err(|error| format!("read file window: {error}"))?;
        Ok(window)
    }

    /// The answer once the window has closed. Never waits.
    pub(crate) fn poll(&mut self) -> Option<Answer> {
        let status = match self.child.try_wait() {
            Ok(None) => return None,
            Ok(Some(status)) => status,
            Err(error) => return Some(Answer::Failed(format!("file window: {error}"))),
        };
        let output = match self.output.try_recv() {
            Ok(output) => output,
            // The process has gone; its last output is still being read.
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => {
                return Some(Answer::Failed("file window closed unexpectedly".into()));
            }
        };
        Some(match status.code() {
            Some(0) => Answer::Confirmed(output),
            Some(1) => Answer::Cancelled,
            _ => Answer::Failed(format!("file window failed ({status})")),
        })
    }
}

impl Drop for FileWindow {
    fn drop(&mut self) {
        // Both are harmless when the window has already closed.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn shell(script: &str) -> FileWindow {
        FileWindow::open(Command::new("sh").args(["-c", script])).unwrap()
    }

    fn answer(mut window: FileWindow) -> Answer {
        let started = Instant::now();
        loop {
            if let Some(answer) = window.poll() {
                return answer;
            }
            assert!(started.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn polling_never_waits_for_an_open_window() {
        let mut window = shell("sleep 30");
        let started = Instant::now();
        assert_eq!(window.poll(), None);
        drop(window);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn exit_codes_become_answers() {
        assert_eq!(
            answer(shell("echo /a/b.wav")),
            Answer::Confirmed(b"/a/b.wav\n".to_vec())
        );
        assert_eq!(answer(shell("exit 1")), Answer::Cancelled);
        assert!(matches!(answer(shell("exit 5")), Answer::Failed(_)));
        assert!(FileWindow::open(&mut Command::new("/no/such/rusty-window")).is_err());
    }

    #[test]
    fn output_larger_than_a_pipe_buffer_is_complete() {
        let Answer::Confirmed(output) = answer(shell("head -c 300000 /dev/zero")) else {
            panic!("the window confirmed");
        };
        assert_eq!(output.len(), 300_000);
    }
}
