//! Tells when files of the workspace change, so that what other programs save shows up at once.
//!
//! On Linux, every directory is watched by itself. The ones of tools, such as `.git`, then cost nothing at
//! all, however much happens in them. macOS and Windows watch a whole tree at no cost.

use notify::event::{AccessKind, AccessMode, EventKind, EventKindMask, ModifyKind, RenameMode};
use notify::{Config, ErrorKind, Event, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use crate::files::CLOSED_DIRS;
use crate::locks::LOCKS_DIR;
use crate::paths::WORK_ROOT;

/// Saving a file is several steps, which are reported together. Counted from the first one, so that a
/// program that never stops writing delays nothing.
const DEBOUNCE: Duration = Duration::from_millis(150);
/// The same for the results of a run, while there are new ones all the time.
const BUSY_DEBOUNCE: Duration = Duration::from_secs(1);
/// How often to look whether the workspace is still the same directory.
const CHECK: Duration = Duration::from_secs(1);
/// How long to wait for the thread to end. It needs a moment at most, unless the system keeps it: macOS asks the user
/// whether the application may see a folder, and does not go on before that is answered.
const PATIENCE: Duration = Duration::from_millis(300);
/// A directory that contains this many others is no workspace. Upper levels go first.
const MAX_DIRECTORIES: usize = 50_000;
const WATCHES_SINGLE_DIRECTORIES: bool = cfg!(any(target_os = "linux", target_os = "android"));

enum Message {
    /// With the number of the watch that it comes from.
    Changed(u64, notify::Result<Event>),
    Stop,
}

/// Watches a directory until it is dropped. After that, no more reports begin.
///
/// The directory may be missing, be deleted, or be replaced by another one at any time.
#[derive(Debug)]
pub struct WorkspaceWatcher {
    root: PathBuf,
    stopping: Arc<AtomicBool>,
    messages: Sender<Message>,
    thread: Option<JoinHandle<()>>,
    /// Closed as soon as the thread has nothing left to do.
    ended: Receiver<()>,
}

impl WorkspaceWatcher {
    /// `on_change` gets what has changed, relative to `root` and with `/` on every system: files, and
    /// directories that are new or gone. It is called on a thread of its own, which has to be free
    /// again for the next changes. Returns before everything is watched, since that can take a moment.
    pub fn start(
        root: PathBuf,
        on_change: impl FnMut(Vec<String>) + Send + 'static,
    ) -> std::io::Result<Self> {
        let (messages, received) = channel();
        let stopping = Arc::new(AtomicBool::new(false));
        let worker = Worker {
            root: root.clone(),
            on_change,
            stopping: Arc::clone(&stopping),
            messages: messages.clone(),
            watch: None,
            watches: 0,
            batch: Batch::default(),
            last_results: None,
            complete_until: SystemTime::now(),
            is_stale: false,
            has_warned: false,
        };
        let (ending, ended) = channel();
        let thread = std::thread::Builder::new()
            .name("workspace-watcher".into())
            .spawn(move || {
                let _ending: Sender<()> = ending;
                worker.run(&received);
            })?;
        Ok(Self {
            root,
            stopping,
            messages,
            thread: Some(thread),
            ended,
        })
    }

    /// The directory as it was given.
    pub fn root(&self) -> &Path {
        &self.root
    }
}

impl Drop for WorkspaceWatcher {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
        let _ = self.messages.send(Message::Stop);
        // It would wait for itself if `on_change` was the last one to need this.
        let thread = self.thread.take();
        let Some(thread) = thread.filter(|t| t.thread().id() != std::thread::current().id()) else {
            return;
        };
        match self.ended.recv_timeout(PATIENCE) {
            // It ends by itself as soon as it can, and reports nothing before that. Whoever opens the next workspace
            // must not wait for it.
            Err(RecvTimeoutError::Timeout) => tracing::warn!(
                "The watcher of '{}' does not respond and is left alone",
                self.root.display()
            ),
            _ => drop(thread.join()),
        }
    }
}

/// Whether nobody wants to know about changes of a path, which is relative to the workspace.
pub(crate) fn is_ignored(path: &Path) -> bool {
    let names: Vec<&str> = path
        .components()
        .map(|part| part.as_os_str().to_str().unwrap_or_default())
        .collect();
    let is_tool_dir = |name: &&str| *name != WORK_ROOT && CLOSED_DIRS.contains(name);
    let is_internal = match names[..] {
        [WORK_ROOT, ".scripts" | LOCKS_DIR, ..] => true,
        [WORK_ROOT, _, "logs" | "schematic-cache", ..] => true,
        // Those of tools that write next to their results. They grow during the whole run.
        [WORK_ROOT, .., name] => name.ends_with(".log"),
        _ => false,
    };
    is_internal || names.iter().any(is_tool_dir) || names.last().is_none_or(|n| is_temporary(n))
}

/// What programs write first to replace a file in one step, and what editors have next to a file that is
/// open.
fn is_temporary(name: &str) -> bool {
    let is_vim_swap = || {
        let (_, extension) = name.rsplit_once('.').unwrap_or_default();
        name.starts_with('.') && ["swp", "swo", "swx"].contains(&extension)
    };
    name.is_empty()
        || name.ends_with(".tmp")
        || name.ends_with('~')
        || name.starts_with(".#")
        || (name.starts_with('#') && name.ends_with('#'))
        || name.starts_with(".goutputstream-")
        || is_vim_swap()
}

/// Tells a directory from another one that has the same path later. Numbers of files are used again, so
/// they are not enough.
#[derive(Debug, Clone, PartialEq)]
struct Identity {
    file: (u64, u64),
    created: Option<SystemTime>,
}

impl Identity {
    /// None if there is no such directory.
    fn of(path: &Path) -> Option<Self> {
        let metadata = std::fs::metadata(path).ok().filter(|m| m.is_dir())?;
        #[cfg(unix)]
        let file = {
            use std::os::unix::fs::MetadataExt;
            (metadata.dev(), metadata.ino())
        };
        #[cfg(not(unix))]
        let file = (0, 0);
        Some(Self {
            file,
            created: metadata.created().ok(),
        })
    }
}

/// Which files of a directory are reported when the watch of it begins.
#[derive(Clone, Copy)]
enum Report {
    Nothing,
    ModifiedSince(SystemTime),
    Everything,
}

/// Changes that are reported together.
#[derive(Default)]
struct Batch {
    /// Whether the first thing that happened was that the file was created.
    paths: BTreeMap<PathBuf, bool>,
    due: Option<Instant>,
}

/// The directory as long as it is the same one.
struct Watch {
    number: u64,
    watcher: RecommendedWatcher,
    identity: Identity,
    /// Without symlinks, as macOS reports it.
    root: PathBuf,
    /// Those with a watch of their own.
    directories: BTreeSet<PathBuf>,
}

struct Worker<F> {
    root: PathBuf,
    on_change: F,
    stopping: Arc<AtomicBool>,
    messages: Sender<Message>,
    /// None as long as there is no such directory.
    watch: Option<Watch>,
    /// How many there have been.
    watches: u64,
    batch: Batch,
    /// When results of runs were reported last.
    last_results: Option<Instant>,
    /// Nothing was missed until then.
    complete_until: SystemTime,
    /// Whether to begin again, because changes may have been missed.
    is_stale: bool,
    has_warned: bool,
}

impl<F: FnMut(Vec<String>)> Worker<F> {
    fn run(mut self, messages: &Receiver<Message>) {
        self.check_root(Report::Nothing);
        let mut next_check = Instant::now() + CHECK;
        loop {
            let next = self.batch.due.map_or(next_check, |due| due.min(next_check));
            let wait = next.saturating_duration_since(Instant::now());
            match messages.recv_timeout(wait) {
                Ok(Message::Changed(number, event)) => self.receive(number, event),
                Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
            if self.stopping.load(Ordering::Relaxed) {
                return;
            }
            // There can be messages all the time.
            let now = Instant::now();
            if self.batch.due.is_some_and(|due| due <= now) {
                self.report();
            }
            if next_check <= now {
                self.check_root(Report::Everything);
                next_check = Instant::now() + CHECK;
            }
        }
    }

    /// Begins to watch the directory if it has appeared or is another one than before.
    fn check_root(&mut self, report: Report) {
        let identity = Identity::of(&self.root);
        let is_same = self.watch.as_ref().map(|watch| &watch.identity) == identity.as_ref();
        if is_same && !self.is_stale {
            self.complete_until = SystemTime::now();
            return;
        }
        let report = match self.watch.take() {
            // The times of files are not exact.
            Some(_) if is_same => {
                Report::ModifiedSince(self.complete_until - Duration::from_secs(2))
            }
            _ => report,
        };
        self.is_stale = false;
        let Some(identity) = identity else { return };
        self.complete_until = SystemTime::now();
        if let Err(e) = self.begin(identity, report) {
            self.watch = None;
            self.warn(&format!("Changes of files are not noticed: {e}"));
        }
    }

    fn begin(&mut self, identity: Identity, report: Report) -> notify::Result<()> {
        let root = self.root.canonicalize()?;
        self.watches += 1;
        let (number, messages) = (self.watches, self.messages.clone());
        let handler = move |event| {
            let _ = messages.send(Message::Changed(number, event));
        };
        // Neither reading a file nor linking to it changes it.
        let kinds = EventKindMask::CREATE
            | EventKindMask::REMOVE
            | EventKindMask::MODIFY_DATA
            | EventKindMask::MODIFY_NAME
            | EventKindMask::ACCESS_CLOSE;
        let config = Config::default()
            .with_follow_symlinks(false)
            .with_event_kinds(kinds);
        let mut watcher = RecommendedWatcher::new(handler, config)?;
        let mode = match WATCHES_SINGLE_DIRECTORIES {
            true => RecursiveMode::NonRecursive,
            false => RecursiveMode::Recursive,
        };
        watcher.watch(&root, mode)?;
        self.watch = Some(Watch {
            number,
            watcher,
            identity,
            root: root.clone(),
            directories: BTreeSet::from([root.clone()]),
        });
        self.enter(root, report);
        Ok(())
    }

    /// Watches everything below a directory as well, and reports what is there.
    fn enter(&mut self, directory: PathBuf, report: Report) {
        if !WATCHES_SINGLE_DIRECTORIES && matches!(report, Report::Nothing) {
            return;
        }
        let Some(watch) = &mut self.watch else { return };
        let (mut found, mut problem) = (Vec::new(), None);
        let mut waiting = VecDeque::from([directory]);
        while let Some(directory) = waiting.pop_front() {
            if self.stopping.load(Ordering::Relaxed) {
                return;
            }
            // Before looking into it, so that nothing gets lost in between.
            if WATCHES_SINGLE_DIRECTORIES && problem.is_none() {
                problem = watch.add(&directory).err();
            }
            // It may be gone again.
            let Ok(entries) = std::fs::read_dir(&directory) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let relative = path.strip_prefix(&watch.root).unwrap_or(&path);
                if is_ignored(relative) {
                    continue;
                }
                let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
                let is_reported = match report {
                    Report::Nothing => false,
                    Report::Everything => true,
                    Report::ModifiedSince(time) => {
                        let modified = entry.metadata().and_then(|m| m.modified());
                        !is_dir && modified.is_ok_and(|modified| modified >= time)
                    }
                };
                if is_reported {
                    found.push(relative.to_path_buf());
                }
                if is_dir {
                    waiting.push_back(path);
                }
            }
        }
        for path in found {
            self.add(path, false);
        }
        if let Some(problem) = problem {
            self.warn(&format!(
                "Changes of files are only noticed in a part of the workspace: {problem}"
            ));
        }
    }

    fn receive(&mut self, number: u64, event: notify::Result<Event>) {
        let Some(watch) = self.watch.as_ref().filter(|w| w.number == number) else {
            return;
        };
        let event = match event {
            Ok(event) if !event.need_rescan() => event,
            // There were more events than the system can keep.
            _ => {
                self.is_stale = true;
                return;
            }
        };
        match event.kind {
            EventKind::Access(AccessKind::Close(AccessMode::Write)) => {}
            EventKind::Access(_) | EventKind::Modify(ModifyKind::Metadata(_)) => return,
            // Both parts have been reported by themselves.
            EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => return,
            _ => {}
        }
        // Windows also tells that a directory has changed if something in it has.
        let is_only_content = matches!(
            event.kind,
            EventKind::Access(_) | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Any)
        );
        // macOS still says so when the file is deleted later.
        let is_created = matches!(event.kind, EventKind::Create(_)) && !cfg!(target_os = "macos");
        let root = watch.root.clone();
        for path in event.paths {
            // Of the directory itself, only `check_root` takes care.
            let Ok(relative) = path.strip_prefix(&root) else {
                continue;
            };
            // Programs write a file in many steps.
            if is_ignored(relative) || (is_only_content && self.batch.paths.contains_key(relative))
            {
                continue;
            }
            let relative = relative.to_path_buf();
            match path.symlink_metadata() {
                Ok(metadata) if metadata.is_dir() => {
                    if !is_only_content {
                        self.add(relative, is_created);
                        self.leave(&path);
                        self.enter(path, Report::Everything);
                    }
                }
                Ok(_) => self.add(relative, is_created),
                Err(_) => {
                    self.add(relative, is_created);
                    self.leave(&path);
                }
            }
        }
    }

    /// Forgets the watches of a directory that is not there any more. If it was moved, they would report
    /// changes with its old name.
    fn leave(&mut self, directory: &Path) {
        if let Some(watch) = self.watch.as_mut().filter(|_| WATCHES_SINGLE_DIRECTORIES) {
            watch.remove(directory);
        }
    }

    fn add(&mut self, path: PathBuf, is_created: bool) {
        let now = Instant::now();
        let is_busy = path.starts_with(WORK_ROOT)
            && (self.last_results).is_some_and(|last| now.duration_since(last) < BUSY_DEBOUNCE);
        let due = now + if is_busy { BUSY_DEBOUNCE } else { DEBOUNCE };
        // A file of the user does not wait for the results that are already there.
        self.batch.due = Some(self.batch.due.map_or(due, |earlier| earlier.min(due)));
        self.batch.paths.entry(path).or_insert(is_created);
    }

    fn report(&mut self) {
        let batch = std::mem::take(&mut self.batch);
        let root = self.watch.as_ref().map_or(&self.root, |watch| &watch.root);
        let mut paths = Vec::new();
        for (path, is_created) in batch.paths {
            // Nobody has seen a file that was only there for a moment.
            if is_created && root.join(&path).symlink_metadata().is_err() {
                continue;
            }
            if path.starts_with(WORK_ROOT) {
                self.last_results = Some(Instant::now());
            }
            // No other names can be opened, either.
            let names = path.components().map(|part| part.as_os_str().to_str());
            if let Some(names) = names.collect::<Option<Vec<_>>>() {
                paths.push(names.join("/"));
            }
        }
        // Looking at the files can take long as well.
        if !paths.is_empty() && !self.stopping.load(Ordering::Relaxed) {
            (self.on_change)(paths);
        }
    }

    /// Only once, since the reason stays the same.
    fn warn(&mut self, text: &str) {
        if !std::mem::replace(&mut self.has_warned, true) {
            tracing::warn!("{text} ({})", self.root.display());
        }
    }
}

impl Watch {
    /// Fails if there can be no more watches.
    fn add(&mut self, directory: &Path) -> notify::Result<()> {
        if self.directories.contains(directory) {
            return Ok(());
        }
        if self.directories.len() == MAX_DIRECTORIES {
            return Err(notify::Error::generic("it has too many directories"));
        }
        let added = self.watcher.watch(directory, RecursiveMode::NonRecursive);
        match added {
            Ok(()) => {
                self.directories.insert(directory.into());
                Ok(())
            }
            Err(e) if matches!(e.kind, ErrorKind::MaxFilesWatch) => Err(notify::Error::generic(
                "the system does not allow more watches (fs.inotify.max_user_watches)",
            )),
            // It is gone, or belongs to somebody else.
            Err(_) => Ok(()),
        }
    }

    fn remove(&mut self, directory: &Path) {
        let below = self.directories.range(directory.to_path_buf()..);
        let below = below.take_while(|path| path.starts_with(directory));
        for path in below.cloned().collect::<Vec<_>>() {
            // Fails if the system has done so already.
            let _ = self.watcher.unwatch(&path);
            self.directories.remove(&path);
        }
    }
}
