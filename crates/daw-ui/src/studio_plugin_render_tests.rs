// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

struct Fixture {
    dir: PathBuf,
    request: PathBuf,
    input: PathBuf,
    output: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("rusty-render-job-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let request = dir.join("request.json");
        let input = dir.join("input.wav");
        let output = dir.join("output.wav");
        for path in [&request, &input, &output] {
            fs::write(path, b"partial").unwrap();
        }
        Self {
            dir,
            request,
            input,
            output,
        }
    }

    fn files(&self) -> RenderFiles {
        RenderFiles {
            request: Some(self.request.clone()),
            input: Some(self.input.clone()),
            output: Some(self.output.clone()),
        }
    }

    /// Which of request, input and output are still there.
    fn left(&self) -> [bool; 3] {
        [&self.request, &self.input, &self.output].map(|path| path.exists())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_panicking_render_leaves_none_of_its_files() {
    let fixture = Fixture::new("panic");
    let files = fixture.files();
    let (tx, rx) = mpsc::channel();
    let worker =
        std::thread::spawn(move || run_render_job(files, tx, || panic!("render worker died")));
    assert_eq!(rx.recv(), Err(mpsc::RecvError));
    assert_eq!(fixture.left(), [false; 3]);
    assert!(worker.join().is_err());
}

#[test]
fn a_failed_render_leaves_none_of_its_files() {
    let fixture = Fixture::new("failed");
    let (tx, rx) = mpsc::channel();
    run_render_job(fixture.files(), tx, || Err("no".into()));
    assert_eq!(rx.recv(), Ok(Err("no".into())));
    assert_eq!(fixture.left(), [false; 3]);
}

#[test]
fn a_finished_render_keeps_only_its_output() {
    let fixture = Fixture::new("finished");
    let (tx, rx) = mpsc::channel();
    let output = fixture.output.clone();
    run_render_job(fixture.files(), tx, || Ok(output));
    assert_eq!(rx.recv(), Ok(Ok(fixture.output.clone())));
    assert_eq!(fixture.left(), [false, false, true]);
}

#[test]
fn files_the_render_did_not_create_are_left_alone() {
    let fixture = Fixture::new("foreign");
    let files = RenderFiles {
        request: None,
        input: None,
        output: None,
    };
    let (tx, _rx) = mpsc::channel();
    run_render_job(files, tx, || Err("no".into()));
    assert_eq!(fixture.left(), [true; 3]);
}
