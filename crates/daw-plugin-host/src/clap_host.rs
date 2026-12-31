// SPDX-License-Identifier: GPL-3.0-or-later
//! Rusty's CLAP host callbacks and the worker's main-thread loop (launch 03).
//!
//! The main thread owns the plug-in instance: the editor (CLAP `gui`), the
//! timers and file descriptors a plug-in GUI registers (`timer-support`,
//! `posix-fd-support`), its `on_main_thread` callbacks, state and value
//! text. The audio thread (see `clap_stream`) owns only the processor.
use crate::editor_window::{EditorWindow, WindowEvent, scale_factor};
use crate::worker_link::{MainJob, MainLink, MainReply, WakeReader, Waker, poll_fds};
use clack_extensions::gui::{
    GuiApiType, GuiConfiguration, GuiSize, HostGui, HostGuiImpl, PluginGui, Window as ClapWindow,
};
use clack_extensions::latency::{HostLatency, HostLatencyImpl};
use clack_extensions::log::{HostLog, HostLogImpl, LogSeverity};
use clack_extensions::params::{
    HostParams, HostParamsImplMainThread, HostParamsImplShared, ParamClearFlags, ParamRescanFlags,
};
use clack_extensions::posix_fd::{FdFlags, HostPosixFd, HostPosixFdImpl, PluginPosixFd};
use clack_extensions::state::{HostState as ClapHostState, HostStateImpl};
use clack_extensions::tail::{HostTail, HostTailImpl};
use clack_extensions::thread_check::{HostThreadCheck, HostThreadCheckImpl};
use clack_extensions::timer::{HostTimer, HostTimerImpl, PluginTimer, TimerId};
use clack_host::prelude::*;
use clack_host::utils::ClapId;
use daw_engine::plugin_editor::{EditorCommand, EditorFailure, Notice, notice};
use std::os::fd::{AsRawFd, RawFd};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Shortest timer period Rusty honours (CLAP: at least 30 Hz should work).
const MIN_TIMER_MS: u32 = 10;
/// Longest the main loop sleeps without a reason to wake.
const IDLE_POLL: Duration = Duration::from_millis(100);

#[derive(Clone, Copy)]
struct Timer {
    id: u32,
    period: Duration,
    due: Instant,
}

/// What plug-in GUI callbacks asked for, applied by the main loop.
#[derive(Default)]
struct GuiRequests {
    resize: Option<(u32, u32)>,
    hints_changed: bool,
    show: bool,
    hide: bool,
    /// `closed(was_destroyed)`: the user or a lost display closed the GUI.
    closed: Option<bool>,
}

/// State shared by every handler and the main loop.
pub struct HostState {
    waker: Waker,
    callback_requested: AtomicBool,
    pub restart_requested: AtomicBool,
    /// The plug-in asked for a block. Its window does when a knob is turned.
    pub process_requested: AtomicBool,
    pub flush_requested: AtomicBool,
    pub rescan_requested: AtomicBool,
    pub tail_changed: AtomicBool,
    dirty: AtomicBool,
    owner: std::thread::ThreadId,
    next_log: Mutex<Instant>,
    gui: Mutex<GuiRequests>,
    timers: Mutex<Vec<Timer>>,
    next_timer: AtomicU32,
    fds: Mutex<Vec<(RawFd, FdFlags)>>,
}

impl HostState {
    pub fn new(waker: Waker) -> Arc<Self> {
        Arc::new(Self {
            waker,
            callback_requested: AtomicBool::new(false),
            restart_requested: AtomicBool::new(false),
            process_requested: AtomicBool::new(false),
            flush_requested: AtomicBool::new(false),
            rescan_requested: AtomicBool::new(false),
            tail_changed: AtomicBool::new(false),
            dirty: AtomicBool::new(false),
            owner: std::thread::current().id(),
            next_log: Mutex::new(Instant::now()),
            gui: Mutex::new(GuiRequests::default()),
            timers: Mutex::new(Vec::new()),
            next_timer: AtomicU32::new(1),
            fds: Mutex::new(Vec::new()),
        })
    }

    fn gui(&self, update: impl FnOnce(&mut GuiRequests)) {
        if let Ok(mut gui) = self.gui.lock() {
            update(&mut gui);
        }
        self.waker.wake();
    }
}

pub struct HostShared(pub Arc<HostState>);

impl<'a> SharedHandler<'a> for HostShared {
    fn request_restart(&self) {
        self.0.restart_requested.store(true, Ordering::Release);
    }
    fn request_process(&self) {
        // The next block of the stream answers it. Without a stream, the
        // audio thread reads this with the next control packet.
        self.0.process_requested.store(true, Ordering::Release);
    }
    fn request_callback(&self) {
        self.0.callback_requested.store(true, Ordering::Release);
        self.0.waker.wake();
    }
}

impl HostGuiImpl for HostShared {
    fn resize_hints_changed(&self) {
        self.0.gui(|gui| gui.hints_changed = true);
    }

    fn request_resize(&self, size: GuiSize) -> Result<(), HostError> {
        self.0
            .gui(|gui| gui.resize = Some((size.width, size.height)));
        Ok(())
    }

    fn request_show(&self) -> Result<(), HostError> {
        self.0.gui(|gui| gui.show = true);
        Ok(())
    }

    fn request_hide(&self) -> Result<(), HostError> {
        self.0.gui(|gui| gui.hide = true);
        Ok(())
    }

    fn closed(&self, was_destroyed: bool) {
        // A GUI that was destroyed stays so, whatever another thread adds.
        self.0
            .gui(|gui| gui.closed = Some(was_destroyed || gui.closed == Some(true)));
    }
}

pub struct HostMain(pub Arc<HostState>);

impl<'a> MainThreadHandler<'a> for HostMain {}

impl HostLatencyImpl for HostMain {
    fn changed(&self) {
        // The stream worker reads latency after every successful activation.
    }
}

impl HostTimerImpl for HostMain {
    fn register_timer(&self, period_ms: u32) -> Result<TimerId, HostError> {
        let id = self.0.next_timer.fetch_add(1, Ordering::Relaxed);
        let period = Duration::from_millis(u64::from(period_ms.max(MIN_TIMER_MS)));
        self.0
            .timers
            .lock()
            .map_err(|_| HostError::Message("Timer table poisoned"))?
            .push(Timer {
                id,
                period,
                due: Instant::now() + period,
            });
        self.0.waker.wake();
        Ok(TimerId(id))
    }

    fn unregister_timer(&self, timer_id: TimerId) -> Result<(), HostError> {
        let mut timers = self
            .0
            .timers
            .lock()
            .map_err(|_| HostError::Message("Timer table poisoned"))?;
        let before = timers.len();
        timers.retain(|timer| timer.id != timer_id.0);
        if timers.len() == before {
            return Err(HostError::Message("Unknown timer"));
        }
        Ok(())
    }
}

impl HostPosixFdImpl for HostMain {
    fn register_fd(&self, fd: RawFd, flags: FdFlags) -> Result<(), HostError> {
        let mut fds = self
            .0
            .fds
            .lock()
            .map_err(|_| HostError::Message("Fd table poisoned"))?;
        if fds.iter().any(|(known, _)| *known == fd) {
            return Err(HostError::Message("Fd already registered"));
        }
        fds.push((fd, flags));
        self.0.waker.wake();
        Ok(())
    }

    fn modify_fd(&self, fd: RawFd, flags: FdFlags) -> Result<(), HostError> {
        let mut fds = self
            .0
            .fds
            .lock()
            .map_err(|_| HostError::Message("Fd table poisoned"))?;
        let entry = fds
            .iter_mut()
            .find(|(known, _)| *known == fd)
            .ok_or(HostError::Message("Unknown fd"))?;
        entry.1 = flags;
        self.0.waker.wake();
        Ok(())
    }

    fn unregister_fd(&self, fd: RawFd) -> Result<(), HostError> {
        let mut fds = self
            .0
            .fds
            .lock()
            .map_err(|_| HostError::Message("Fd table poisoned"))?;
        let before = fds.len();
        fds.retain(|(known, _)| *known != fd);
        if fds.len() == before {
            return Err(HostError::Message("Unknown fd"));
        }
        Ok(())
    }
}

thread_local! {
    static AUDIO_THREAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn set_audio_thread(active: bool) {
    AUDIO_THREAD.set(active);
}

impl HostThreadCheckImpl for HostShared {
    fn is_main_thread(&self) -> bool {
        std::thread::current().id() == self.0.owner
    }

    fn is_audio_thread(&self) -> bool {
        AUDIO_THREAD.get()
    }
}

impl HostLogImpl for HostShared {
    fn log(&self, severity: LogSeverity, message: &str) {
        if AUDIO_THREAD.get() {
            return;
        }
        let now = Instant::now();
        if let Ok(mut next) = self.0.next_log.try_lock()
            && now >= *next
        {
            *next = now + Duration::from_secs(1);
            drop(next);
            eprintln!(
                "CLAP {severity:?}: {}",
                message.chars().take(512).collect::<String>().escape_debug()
            );
        }
    }
}

impl HostParamsImplShared for HostShared {
    fn request_flush(&self) {
        self.0.flush_requested.store(true, Ordering::Release);
    }
}

impl HostParamsImplMainThread for HostMain {
    fn rescan(&self, flags: ParamRescanFlags) {
        if !flags.is_empty() {
            self.0.rescan_requested.store(true, Ordering::Release);
        }
    }

    fn clear(&self, _: ClapId, _: ParamClearFlags) {
        // Saved automation lanes belong to the project. A plug-in cannot delete them.
    }
}

impl HostStateImpl for HostMain {
    fn mark_dirty(&self) {
        self.0.dirty.store(true, Ordering::Release);
        self.0.waker.wake();
    }
}

pub struct HostAudio(pub Arc<HostState>);

impl AudioProcessorHandler<'_> for HostAudio {}

impl HostTailImpl for HostAudio {
    fn changed(&mut self) {
        self.0.tail_changed.store(true, Ordering::Release);
    }
}

pub struct RustyHost;

impl HostHandlers for RustyHost {
    type Shared<'a> = HostShared;
    type MainThread<'a> = HostMain;
    type AudioProcessor<'a> = HostAudio;

    fn declare_extensions(builder: &mut HostExtensions<Self>, _shared: &Self::Shared<'_>) {
        builder
            .register::<HostGui>()
            .register::<HostLatency>()
            .register::<HostLog>()
            .register::<HostParams>()
            .register::<ClapHostState>()
            .register::<HostTail>()
            .register::<HostThreadCheck>()
            .register::<HostTimer>()
            .register::<HostPosixFd>();
    }
}

pub fn host_info() -> Result<HostInfo, String> {
    HostInfo::new(
        "Slate Studio",
        "Rustie",
        "https://github.com/TheGoldiestGoldy/Rustie",
        "0.1",
    )
    .map_err(|e| e.to_string())
}

/// The plug-in editor while it is open.
enum OpenEditor {
    /// Embedded in Rusty's own X11 top-level window.
    Embedded {
        window: Box<EditorWindow>,
        resizable: bool,
        announced: bool,
    },
    /// The plug-in's own floating window.
    Floating,
}

/// Main-thread jobs that need plug-in calls beyond the editor; supplied by
/// the stream worker (state save, parameter report).
pub trait MainJobs {
    fn service_restart(&mut self, plugin: &mut PluginInstance<RustyHost>);
    fn param_list(
        &mut self,
        plugin: &PluginInstance<RustyHost>,
    ) -> Vec<(
        daw_engine::plugin_params::PluginParamInfo,
        daw_engine::plugin_params::PluginParamValue,
    )>;
    fn save_state(&mut self, plugin: &mut PluginInstance<RustyHost>) -> Result<Vec<u8>, String>;
    fn param_report(
        &mut self,
        plugin: &mut PluginInstance<RustyHost>,
        touched: &[(u32, f64)],
        refresh: bool,
    ) -> Vec<daw_engine::plugin_params::PluginParamValue>;
}

/// The worker's main thread: runs until the audio thread is done.
pub struct MainLoop {
    state: Arc<HostState>,
    link: MainLink,
    wake: WakeReader,
    gui: Option<PluginGui>,
    timer: Option<PluginTimer>,
    posix_fd: Option<PluginPosixFd>,
    editor: Option<OpenEditor>,
}

impl MainLoop {
    pub fn new(
        plugin: &PluginInstance<RustyHost>,
        state: Arc<HostState>,
        link: MainLink,
        wake: WakeReader,
    ) -> Self {
        let shared = plugin.plugin_shared_handle();
        Self {
            state,
            link,
            wake,
            gui: shared.get_extension::<PluginGui>(),
            timer: shared.get_extension::<PluginTimer>(),
            posix_fd: shared.get_extension::<PluginPosixFd>(),
            editor: None,
        }
    }

    pub fn run(&mut self, plugin: &mut PluginInstance<RustyHost>, jobs: &mut impl MainJobs) {
        loop {
            jobs.service_restart(plugin);
            if self.state.rescan_requested.swap(false, Ordering::AcqRel) {
                self.link
                    .reply(MainReply::ParamList(jobs.param_list(plugin)));
            }
            self.handle_jobs(plugin, jobs);
            if self.state.dirty.swap(false, Ordering::AcqRel) {
                self.link.reply(MainReply::Notice(Notice {
                    kind: notice::STATE_DIRTY,
                    value: 0,
                }));
            }
            if self.link.done.load(Ordering::Acquire) {
                // Anything the audio thread sent before leaving is answered
                // above; nobody reads further replies.
                break;
            }
            if self.state.callback_requested.swap(false, Ordering::AcqRel) {
                plugin.call_on_main_thread_callback();
            }
            self.handle_gui_requests(plugin);
            self.handle_window_events(plugin);
            self.fire_timers(plugin);

            let plugin_fds = self
                .state
                .fds
                .lock()
                .map(|fds| fds.clone())
                .unwrap_or_default();
            let mut polled = vec![(self.wake.as_raw_fd(), libc::POLLIN)];
            if let Some(OpenEditor::Embedded { window, .. }) = &self.editor {
                polled.push((window.as_raw_fd(), libc::POLLIN));
            }
            let first_plugin_fd = polled.len();
            for (fd, flags) in &plugin_fds {
                let mut events = 0;
                if flags.contains(FdFlags::READ) {
                    events |= libc::POLLIN;
                }
                if flags.contains(FdFlags::WRITE) {
                    events |= libc::POLLOUT;
                }
                polled.push((*fd, events));
            }
            let revents = poll_fds(&polled, self.next_timeout());
            if revents[0] != 0 {
                self.wake.drain();
            }
            if let Some(posix_fd) = self.posix_fd {
                for ((fd, _), revent) in plugin_fds.iter().zip(&revents[first_plugin_fd..]) {
                    let mut flags = FdFlags::empty();
                    if revent & libc::POLLIN != 0 {
                        flags |= FdFlags::READ;
                    }
                    if revent & libc::POLLOUT != 0 {
                        flags |= FdFlags::WRITE;
                    }
                    if revent & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                        flags |= FdFlags::ERROR;
                    }
                    if !flags.is_empty() {
                        posix_fd.on_fd(&plugin.plugin_handle(), *fd, flags);
                    }
                }
            }
        }
        self.close_editor(plugin, false);
    }

    fn next_timeout(&self) -> Duration {
        let now = Instant::now();
        self.state
            .timers
            .lock()
            .ok()
            .and_then(|timers| timers.iter().map(|timer| timer.due).min())
            .map_or(IDLE_POLL, |due| {
                due.saturating_duration_since(now).min(IDLE_POLL)
            })
    }

    fn fire_timers(&mut self, plugin: &mut PluginInstance<RustyHost>) {
        let Some(timer_ext) = self.timer else {
            return;
        };
        let now = Instant::now();
        let due: Vec<u32> = match self.state.timers.lock() {
            Ok(mut timers) => timers
                .iter_mut()
                .filter(|timer| timer.due <= now)
                .map(|timer| {
                    // Skip missed ticks instead of firing a burst.
                    timer.due = now + timer.period;
                    timer.id
                })
                .collect(),
            Err(_) => return,
        };
        for id in due {
            timer_ext.on_timer(&plugin.plugin_handle(), TimerId(id));
        }
    }

    fn handle_jobs(&mut self, plugin: &mut PluginInstance<RustyHost>, jobs: &mut impl MainJobs) {
        while let Ok(job) = self.link.jobs.try_recv() {
            match job {
                MainJob::SaveState => {
                    let state = jobs.save_state(plugin);
                    self.link.reply(MainReply::State(state));
                }
                MainJob::ParamReport { touched, refresh } => {
                    let report = jobs.param_report(plugin, &touched, refresh);
                    self.link.reply(MainReply::Report(report));
                }
                MainJob::Editor(EditorCommand::Open { title }) => self.open_editor(plugin, &title),
                MainJob::Editor(EditorCommand::Close) => self.close_editor(plugin, true),
            }
        }
    }

    fn notice(&self, kind: u8, value: u32) {
        self.link.reply(MainReply::Notice(Notice { kind, value }));
    }

    fn fail(&self, failure: EditorFailure) {
        self.notice(notice::EDITOR_FAILED, failure as u32);
    }

    fn open_editor(&mut self, plugin: &mut PluginInstance<RustyHost>, title: &str) {
        if self.editor.is_some() {
            // Already open: say so again so Rusty's card catches up.
            self.notice(notice::EDITOR_OPEN, 0);
            return;
        }
        let Some(gui) = self.gui else {
            return self.fail(EditorFailure::NoEditor);
        };
        // What still waits was asked of an earlier GUI.
        self.take_gui_requests();

        let handle = plugin.plugin_handle();
        let embedded = GuiConfiguration {
            api_type: GuiApiType::X11,
            is_floating: false,
        };
        let floating = GuiConfiguration {
            api_type: GuiApiType::X11,
            is_floating: true,
        };
        if gui.is_api_supported(&handle, embedded) {
            // The X11 window first: without a display there is no editor.
            let mut window = match EditorWindow::create(title, 640, 480, false) {
                Ok(window) => window,
                Err(_) => return self.fail(EditorFailure::NoDisplay),
            };
            if gui.create(&handle, embedded).is_err() {
                return self.fail(EditorFailure::Refused);
            }
            let _ = gui.set_scale(&handle, scale_factor());
            let size = gui.get_size(&handle).unwrap_or(GuiSize {
                width: 640,
                height: 480,
            });
            let resizable = gui.can_resize(&handle);
            let ready = window
                .resize(size.width, size.height, resizable)
                .and_then(|()| window.set_resizable(resizable));
            // SAFETY: the window outlives the GUI: `close_editor` destroys
            // the GUI before the window is dropped.
            let parented = ready.is_ok()
                && unsafe {
                    gui.set_parent(&handle, ClapWindow::from_x11_handle(window.id().into()))
                }
                .is_ok();
            if !parented || window.map().is_err() || gui.show(&handle).is_err() {
                gui.destroy(&handle);
                return self.fail(EditorFailure::Refused);
            }
            self.editor = Some(OpenEditor::Embedded {
                window: Box::new(window),
                resizable,
                announced: false,
            });
        } else if gui.is_api_supported(&handle, floating) {
            if gui.create(&handle, floating).is_err() {
                return self.fail(EditorFailure::Refused);
            }
            let _ = gui.set_scale(&handle, scale_factor());
            if let Ok(title) = std::ffi::CString::new(title.replace('\0', "")) {
                gui.suggest_title(&handle, &title);
            }
            if gui.show(&handle).is_err() {
                gui.destroy(&handle);
                return self.fail(EditorFailure::Refused);
            }
            self.editor = Some(OpenEditor::Floating);
            self.notice(notice::EDITOR_OPEN, 0);
        } else {
            self.fail(EditorFailure::NoEditor);
        }
    }

    fn take_gui_requests(&self) -> GuiRequests {
        self.state
            .gui
            .lock()
            .map(|mut gui| std::mem::take(&mut *gui))
            .unwrap_or_default()
    }

    /// Destroy the GUI (then its window). `tell` reports the close.
    fn close_editor(&mut self, plugin: &mut PluginInstance<RustyHost>, tell: bool) {
        // The plug-in may have lost its GUI a moment before this.
        let was_destroyed = self.take_gui_requests().closed == Some(true);
        self.destroy_editor(plugin, tell, was_destroyed);
    }

    /// `was_destroyed`: the plug-in said that its GUI is gone. It then waits
    /// for `destroy` as the answer, and CLAP allows no other GUI call.
    fn destroy_editor(
        &mut self,
        plugin: &mut PluginInstance<RustyHost>,
        tell: bool,
        was_destroyed: bool,
    ) {
        if let Some(editor) = self.editor.take() {
            if let Some(gui) = self.gui {
                let handle = plugin.plugin_handle();
                if !was_destroyed {
                    let _ = gui.hide(&handle);
                }
                gui.destroy(&handle);
            }
            // The window goes only after the plug-in let go of it.
            drop(editor);
            // Whatever it asked for while closing no longer applies.
            self.take_gui_requests();
        }
        if tell {
            self.notice(notice::EDITOR_CLOSED, 0);
        }
    }

    fn handle_gui_requests(&mut self, plugin: &mut PluginInstance<RustyHost>) {
        let requests = self.take_gui_requests();
        let Some(gui) = self.gui else { return };
        if self.editor.is_none() {
            return;
        }
        if let Some(was_destroyed) = requests.closed {
            self.destroy_editor(plugin, true, was_destroyed);
            return;
        }
        if requests.hide {
            self.close_editor(plugin, true);
            return;
        }
        if let Some(OpenEditor::Embedded {
            window, resizable, ..
        }) = &mut self.editor
        {
            if requests.hints_changed {
                *resizable = gui.can_resize(&plugin.plugin_handle());
                let _ = window.set_resizable(*resizable);
            }
            if let Some((width, height)) = requests.resize {
                let _ = window.resize(width, height, *resizable);
            }
        }
    }

    fn handle_window_events(&mut self, plugin: &mut PluginInstance<RustyHost>) {
        let events = match &mut self.editor {
            Some(OpenEditor::Embedded { window, .. }) => match window.poll_events() {
                Ok(events) => events,
                // The display went away: the editor is gone.
                Err(_) => vec![WindowEvent::CloseRequested],
            },
            _ => return,
        };
        for event in events {
            match event {
                WindowEvent::CloseRequested => {
                    self.close_editor(plugin, true);
                    return;
                }
                WindowEvent::Mapped => {
                    if let Some(OpenEditor::Embedded { announced, .. }) = &mut self.editor
                        && !*announced
                    {
                        *announced = true;
                        self.notice(notice::EDITOR_OPEN, 0);
                    }
                }
                WindowEvent::Resized(width, height) => self.user_resized(plugin, width, height),
            }
        }
    }

    /// The user dragged the window edge: let the plug-in pick its size.
    fn user_resized(&mut self, plugin: &mut PluginInstance<RustyHost>, width: u32, height: u32) {
        let Some(gui) = self.gui else { return };
        let Some(OpenEditor::Embedded {
            window, resizable, ..
        }) = &mut self.editor
        else {
            return;
        };
        if !*resizable {
            return;
        }

        let handle = plugin.plugin_handle();
        let wanted = GuiSize { width, height };
        let size = gui.adjust_size(&handle, wanted).unwrap_or(wanted);
        if gui.set_size(&handle, size).is_ok() && size != wanted {
            let _ = window.resize(size.width, size.height, true);
        }
    }
}
