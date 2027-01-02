//! Remembers how large the main window was, and whether it was maximized. Contract:
//! `docs/V0911_ALLCLEAR_CONTRACT.md`, section 2.

use openhighway_workspace::export_text;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, Runtime, Window, WindowEvent};

use crate::windows::MAIN_WINDOW;

/// Next to the list of recent projects.
const FILE: &str = "window_state.json";

/// Longer than a window takes to grow to its maximized size. macOS shows each step of that, and calls the window
/// maximized only at the end.
const ANIMATION: Duration = Duration::from_millis(400);

/// Larger than any screen, in logical pixels.
const MAX_SIDE: f64 = 100_000.0;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    pub maximized: bool,
    /// Of the window while it is not maximized, in logical pixels, without the title bar and the borders.
    pub width: f64,
    pub height: f64,
}

impl WindowState {
    /// None if there is no such file yet, or if it is damaged.
    fn load(file: &Path) -> Option<Self> {
        let state: Self = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
        state.is_valid().then_some(state)
    }

    fn save(&self, file: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        // Replaces the file in one step.
        export_text(&file.to_string_lossy(), &text).map_err(|e| e.to_string())
    }

    fn is_valid(&self) -> bool {
        let sides = [self.width, self.height];
        sides.iter().all(|side| (1.0..=MAX_SIDE).contains(side))
    }

    pub fn size(&self) -> (f64, f64) {
        (self.width, self.height)
    }
}

/// Follows the changes of the main window.
#[derive(Debug)]
struct Tracker {
    file: PathBuf,
    /// What is in the file.
    saved: Option<WindowState>,
    current: WindowState,
    /// The size when the window last started to change.
    before: (f64, f64),
    changed_at: Option<Instant>,
}

impl Tracker {
    fn resized(&mut self, size: (f64, f64), is_maximized: bool, now: Instant) {
        let last = self.changed_at.replace(now);
        let is_same_change = last.is_some_and(|last| now.duration_since(last) < ANIMATION);
        if !is_maximized {
            if !is_same_change {
                self.before = self.current.size();
            }
            (self.current.width, self.current.height) = size;
        } else if !self.current.maximized && is_same_change {
            // These were steps on the way there.
            (self.current.width, self.current.height) = self.before;
        }
        self.current.maximized = is_maximized;
    }

    fn save(&mut self) {
        if self.saved == Some(self.current) || !self.current.is_valid() {
            return;
        }
        // Tried once: without the file, the next start is like the first one.
        self.saved = Some(self.current);
        if let Err(e) = self.current.save(&self.file) {
            eprintln!("warning: the size of the window was not saved: {e}");
        }
    }
}

/// Nothing is followed before [`MainWindow::restore`].
#[derive(Default)]
pub struct MainWindow(Mutex<Option<Tracker>>);

impl MainWindow {
    /// Starts to follow the main window, and returns how it was when the application was last used. `size` is what it
    /// has now, in logical pixels.
    pub fn restore(&self, config_dir: &Path, size: (f64, f64)) -> Option<WindowState> {
        let file = config_dir.join(FILE);
        let saved = WindowState::load(&file);
        let current = saved.unwrap_or(WindowState {
            maximized: false,
            width: size.0,
            height: size.1,
        });
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(Tracker {
            file,
            saved,
            current,
            before: current.size(),
            changed_at: None,
        });
        saved
    }

    fn with(&self, work: impl FnOnce(&mut Tracker)) {
        let mut tracker = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(tracker) = tracker.as_mut() {
            work(tracker);
        }
    }
}

/// Keeps track of the main window. Its state is saved when it is closed, and also when the user goes to another
/// application, because this one may be killed later.
pub fn follow_main_window<R: Runtime>(window: &Window<R>, event: &WindowEvent) {
    if window.label() != MAIN_WINDOW {
        return;
    }
    match event {
        WindowEvent::Resized(_) => {
            if let Some((size, is_maximized)) = shown(window) {
                let main = window.state::<MainWindow>();
                main.with(|tracker| tracker.resized(size, is_maximized, Instant::now()));
            }
        }
        WindowEvent::Focused(false) | WindowEvent::Destroyed => save(window.app_handle()),
        _ => {}
    }
}

/// The logical size of a window, and whether it is maximized. None while it has a size that nobody has chosen, because it
/// is minimized or covers the whole screen. It is maximized again after that if it was before.
fn shown<R: Runtime>(window: &Window<R>) -> Option<((f64, f64), bool)> {
    if window.is_minimized().ok()? || window.is_fullscreen().ok()? {
        return None;
    }
    let size = window.inner_size().ok()?;
    if size.width == 0 || size.height == 0 {
        return None;
    }
    let size = size.to_logical::<f64>(window.scale_factor().ok()?);
    Some(((size.width, size.height), window.is_maximized().ok()?))
}

/// Also for the end of the application, which does not close the window first.
pub fn save<R: Runtime>(app: &AppHandle<R>) {
    app.state::<MainWindow>().with(Tracker::save);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let name = format!("openhighway-window-{}-{name}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&dir);
            Self(dir)
        }

        fn file(&self) -> PathBuf {
            self.0.join("window_state.json")
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn state(maximized: bool, width: f64, height: f64) -> WindowState {
        WindowState {
            maximized,
            width,
            height,
        }
    }

    const DEFAULT: (f64, f64) = (1440.0, 900.0);

    #[test]
    fn the_next_start_gets_the_state_of_the_last_one() {
        let dir = Dir::new("next");
        let start = Instant::now();
        // The directory does not exist before the first start.
        let main = MainWindow::default();
        main.with(|_| panic!("nothing to follow yet"));
        assert_eq!(main.restore(&dir.0, DEFAULT), None);
        main.with(|tracker| {
            tracker.resized((1200.5, 700.0), false, start);
            tracker.resized((1920.0, 1040.0), true, start + Duration::from_secs(9));
            assert!(!dir.file().exists());
            tracker.save();
        });
        let text = std::fs::read_to_string(dir.file()).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            json!({ "maximized": true, "width": 1200.5, "height": 700.0 })
        );

        let main = MainWindow::default();
        let restored = main.restore(&dir.0, DEFAULT);
        assert_eq!(restored, Some(state(true, 1200.5, 700.0)));
        main.with(|tracker| {
            // Nothing has changed, so nothing is written.
            std::fs::remove_file(dir.file()).unwrap();
            tracker.save();
            assert!(!dir.file().exists());
            tracker.resized((1200.5, 700.0), false, start);
            tracker.save();
        });
        let restored = MainWindow::default().restore(&dir.0, DEFAULT);
        assert_eq!(restored, Some(state(false, 1200.5, 700.0)));
    }

    #[test]
    fn damaged_files_are_ignored_and_replaced() {
        let dir = Dir::new("damaged");
        std::fs::create_dir_all(&dir.0).unwrap();
        for text in [
            "",
            "{",
            "null",
            "[]",
            "{ \"maximized\": true }",
            "{ \"maximized\": 1, \"width\": 1440, \"height\": 900 }",
            "{ \"maximized\": true, \"width\": 0, \"height\": 900 }",
            "{ \"maximized\": true, \"width\": 1440, \"height\": -900 }",
            "{ \"maximized\": true, \"width\": 1e300, \"height\": 900 }",
            "{ \"maximized\": true, \"width\": 1e999, \"height\": 900 }",
            "{ \"maximized\": true, \"width\": null, \"height\": 900 }",
        ] {
            std::fs::write(dir.file(), text).unwrap();
            let main = MainWindow::default();
            assert_eq!(main.restore(&dir.0, DEFAULT), None, "{text}");
            main.with(Tracker::save);
            let replaced = WindowState::load(&dir.file());
            assert_eq!(replaced, Some(state(false, 1440.0, 900.0)), "{text}");
        }
        // Later versions may add something.
        let text = "{ \"maximized\": true, \"width\": 1000, \"height\": 700, \"x\": 1 }";
        std::fs::write(dir.file(), text).unwrap();
        let loaded = WindowState::load(&dir.file());
        assert_eq!(loaded, Some(state(true, 1000.0, 700.0)));

        // A size that is not known must not be saved.
        std::fs::remove_file(dir.file()).unwrap();
        let main = MainWindow::default();
        assert_eq!(main.restore(&dir.0, (0.0, 0.0)), None);
        main.with(Tracker::save);
        assert!(!dir.file().exists());
    }

    #[test]
    fn the_size_of_a_maximized_window_is_not_kept() {
        let dir = Dir::new("maximized");
        let main = MainWindow::default();
        main.restore(&dir.0, DEFAULT);
        let mut now = Instant::now();
        let mut resize = |wait: u64, size: (f64, f64), is_maximized: bool| {
            now += Duration::from_millis(wait);
            let mut current = None;
            main.with(|tracker| {
                tracker.resized(size, is_maximized, now);
                current = Some(tracker.current);
            });
            current.unwrap()
        };
        // In one step, as on Windows.
        let maximized = (1920.0, 1040.0);
        assert_eq!(resize(0, maximized, true), state(true, 1440.0, 900.0));
        assert_eq!(resize(900, DEFAULT, false), state(false, 1440.0, 900.0));

        // The user drags a corner, and maximizes the window a while later, as on macOS.
        for width in 0..100 {
            resize(16, (1200.0 + f64::from(width), 800.0), false);
        }
        for step in 0..10 {
            let size = (
                1300.0 + 60.0 * f64::from(step),
                800.0 + 20.0 * f64::from(step),
            );
            resize(if step == 0 { 900 } else { 16 }, size, false);
        }
        assert_eq!(resize(16, maximized, true), state(true, 1299.0, 800.0));
        // On another screen.
        let larger = (2560.0, 1400.0);
        assert_eq!(resize(16, larger, true), state(true, 1299.0, 800.0));
        // And back again.
        for step in 0..10 {
            let size = (
                1900.0 - 60.0 * f64::from(step),
                1000.0 - 20.0 * f64::from(step),
            );
            resize(if step == 0 { 900 } else { 16 }, size, false);
        }
        let restored = resize(16, (1299.0, 800.0), false);
        assert_eq!(restored, state(false, 1299.0, 800.0));
    }

    #[test]
    fn only_the_main_window_is_followed() {
        let dir = Dir::new("main");
        let app = tauri::test::mock_app();
        app.manage(MainWindow::default());
        let window = |label: &str| {
            let window = tauri::WebviewWindowBuilder::new(&app, label, Default::default());
            window.build().unwrap().as_ref().window()
        };
        let (main, panel) = (window(MAIN_WINDOW), window("panel-logs"));
        // Events may come before the application is ready.
        follow_main_window(&main, &WindowEvent::Focused(false));
        app.state::<MainWindow>().restore(&dir.0, DEFAULT);
        follow_main_window(&panel, &WindowEvent::Destroyed);
        follow_main_window(&main, &WindowEvent::Focused(true));
        assert!(!dir.file().exists());
        // The windows of this stand-in have no size, like minimized ones on Windows.
        follow_main_window(&main, &WindowEvent::Resized(Default::default()));
        for event in [WindowEvent::Focused(false), WindowEvent::Destroyed] {
            follow_main_window(&main, &event);
            let saved = WindowState::load(&dir.file());
            assert_eq!(saved, Some(state(false, 1440.0, 900.0)));
        }
    }
}
