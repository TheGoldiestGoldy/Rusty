// SPDX-License-Identifier: GPL-3.0-or-later
//! The VST3 worker's main thread (launch 03): the editor (`IPlugView` with
//! `kPlatformTypeX11EmbedWindowID`, through `vst3-host`) in Rusty's own X11
//! window, and the Linux `IRunLoop` timers/fds the editor registers.
use crate::editor_window::{EditorWindow, WindowEvent};
use crate::vst3_stream::Vst3Reports;
use crate::worker_link::{MainJob, MainLink, MainReply, WakeReader, poll_fds};
use daw_engine::plugin_editor::{EditorCommand, EditorFailure, Notice, notice};
use std::os::fd::AsRawFd;
use std::sync::atomic::Ordering;
use std::time::Duration;
use vst3_host::plugin::LiveControl;

/// VSTGUI editors paint only when the run loop is serviced: ~60 Hz.
const RUN_LOOP_PERIOD: Duration = Duration::from_millis(16);
const IDLE_POLL: Duration = Duration::from_millis(100);
const JOBS_PER_TICK: usize = 8;

struct OpenEditor {
    window: EditorWindow,
    resizable: bool,
    announced: bool,
}

pub struct MainLoop {
    link: MainLink,
    wake: WakeReader,
    editor: Option<OpenEditor>,
}

impl MainLoop {
    pub fn new(link: MainLink, wake: WakeReader) -> Self {
        Self {
            link,
            wake,
            editor: None,
        }
    }

    pub fn run(
        &mut self,
        plugin: &mut LiveControl,
        mut reports: Vst3Reports,
        mut restart: impl FnMut(),
    ) {
        loop {
            restart();
            let (touched, dirty) = plugin.take_live_edit_feedback();
            if let Some(id) = touched {
                self.link.reply(MainReply::Notice(Notice {
                    kind: notice::PARAM_TOUCHED,
                    value: id,
                }));
            }
            if dirty {
                self.link.reply(MainReply::Notice(Notice {
                    kind: notice::STATE_DIRTY,
                    value: 0,
                }));
            }
            let mut queue_drained = false;
            for _ in 0..JOBS_PER_TICK {
                let Ok(job) = self.link.jobs.try_recv() else {
                    queue_drained = true;
                    break;
                };
                match job {
                    MainJob::Editor(EditorCommand::Open { title }) => self.open(plugin, &title),
                    MainJob::Editor(EditorCommand::Close) => self.close(plugin, true),
                    MainJob::SaveState => {
                        self.link.reply(MainReply::State(
                            plugin.save_state().map_err(|error| error.to_string()),
                        ));
                    }
                    MainJob::ParamReport { touched, refresh } => {
                        self.link
                            .reply(MainReply::Report(reports.report(plugin, touched, refresh)));
                    }
                }
            }
            if self.link.done.load(Ordering::Acquire) {
                break;
            }
            self.window_events(plugin);
            if self.editor.is_some() {
                plugin.service_run_loop();
                let resize = plugin.take_editor_resize_request();
                if let (Some((width, height)), Some(editor)) = (resize, self.editor.as_mut()) {
                    let _ = editor.window.resize(
                        width.max(1) as u32,
                        height.max(1) as u32,
                        editor.resizable,
                    );
                }
            }
            let mut polled = vec![(self.wake.as_raw_fd(), libc::POLLIN)];
            if let Some(editor) = &self.editor {
                polled.push((editor.window.as_raw_fd(), libc::POLLIN));
            }
            let timeout = if !queue_drained {
                Duration::ZERO
            } else if self.editor.is_some() {
                RUN_LOOP_PERIOD
            } else {
                IDLE_POLL
            };
            if poll_fds(&polled, timeout)[0] != 0 {
                self.wake.drain();
            }
        }
        self.close(plugin, false);
    }

    fn notice(&self, kind: u8, value: u32) {
        self.link.reply(MainReply::Notice(Notice { kind, value }));
    }

    fn open(&mut self, plugin: &mut LiveControl, title: &str) {
        if self.editor.is_some() {
            return self.notice(notice::EDITOR_OPEN, 0);
        }

        if !plugin.has_editor() {
            return self.notice(notice::EDITOR_FAILED, EditorFailure::NoEditor as u32);
        }
        let mut window = match EditorWindow::create(title, 640, 480, false) {
            Ok(window) => window,
            Err(_) => {
                return self.notice(notice::EDITOR_FAILED, EditorFailure::NoDisplay as u32);
            }
        };
        // SAFETY: on Linux vst3-host passes this value to `IPlugView::attached`
        // as an X11 window id (kPlatformTypeX11EmbedWindowID); the window
        // lives until `close` has detached the view.
        let parent = unsafe { vst3_host::WindowHandle::from_raw(window.id() as usize as *mut _) };
        if plugin.open_editor(parent).is_err() {
            return self.notice(notice::EDITOR_FAILED, EditorFailure::Refused as u32);
        }
        let size = plugin.attached_editor_size().ok().flatten();
        let resizable = plugin.attached_editor_can_resize().unwrap_or(false);
        let (width, height) = size.unwrap_or((640, 480));
        let shown = window
            .resize(width.max(1) as u32, height.max(1) as u32, resizable)
            .and_then(|()| window.set_resizable(resizable))
            .and_then(|()| window.map());
        if shown.is_err() {
            let _ = plugin.close_editor();
            return self.notice(notice::EDITOR_FAILED, EditorFailure::Refused as u32);
        }
        self.editor = Some(OpenEditor {
            window,
            resizable,
            announced: false,
        });
    }

    fn close(&mut self, plugin: &mut LiveControl, tell: bool) {
        if let Some(editor) = self.editor.take() {
            let _ = plugin.close_editor();
            // The window goes only after the view was detached from it.
            drop(editor);
        }
        if tell {
            self.notice(notice::EDITOR_CLOSED, 0);
        }
    }

    fn window_events(&mut self, plugin: &mut LiveControl) {
        let events = match self
            .editor
            .as_mut()
            .map(|editor| editor.window.poll_events())
        {
            Some(Ok(events)) => events,
            Some(Err(_)) => vec![WindowEvent::CloseRequested],
            None => return,
        };
        for event in events {
            match event {
                WindowEvent::CloseRequested => return self.close(plugin, true),
                WindowEvent::Mapped => {
                    if let Some(editor) = self.editor.as_mut()
                        && !editor.announced
                    {
                        editor.announced = true;
                        self.notice(notice::EDITOR_OPEN, 0);
                    }
                }
                WindowEvent::Resized(width, height) => {
                    let Some(editor) = self.editor.as_mut() else {
                        continue;
                    };
                    if !editor.resizable {
                        continue;
                    }
                    let accepted = plugin.resize_editor(width as i32, height as i32);
                    if let Ok((w, h)) = accepted
                        && (w as u32, h as u32) != (width, height)
                    {
                        let _ = editor.window.resize(w.max(1) as u32, h.max(1) as u32, true);
                    }
                }
            }
        }
    }
}
