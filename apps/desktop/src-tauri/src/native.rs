//! What all windows of the application have in common, whether `tauri.conf.json` or [`crate::windows`]
//! creates them: they fit on their screen, and look like an application instead of a browser.

use tauri::{
    LogicalSize, Monitor, PhysicalPosition, PhysicalSize, Runtime, WebviewWindow, window::Color,
};

/// `--bg` in `apps/desktop/ui/src/style.css`, which is what a window shows before its page does.
/// `tauri.conf.json` has it as well.
pub const BACKGROUND: Color = Color(0x10, 0x12, 0x17, 0xff);

/// Between a window and the edges of the area it may cover, in logical pixels.
const MARGIN: f64 = 8.0;

/// For the title bar, in logical pixels, if its height is not known yet.
const TITLE_BAR: f64 = 40.0;

/// Like all numbers in [`Placement`], in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Area {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// Where a window is, and how large.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Placement {
    x: f64,
    y: f64,
    /// Without the title bar and the borders.
    width: f64,
    height: f64,
    /// The user cannot make it smaller than that.
    min_width: f64,
    min_height: f64,
}

impl Placement {
    /// With another size, but not below the smallest one.
    fn resized(self, width: f64, height: f64) -> Self {
        Self {
            width: width.max(self.min_width),
            height: height.max(self.min_height),
            ..self
        }
    }

    /// Makes the window as small as needed to fit into an area with its title bar and borders, and
    /// moves it into the area if it sticks out. `frame` is what those add to its size.
    fn fit(self, area: Area, margin: f64, frame: (f64, f64)) -> Self {
        let (width, min_width, x) = fit_side(
            (self.width, self.min_width, self.x),
            (area.x, area.width),
            margin,
            frame.0,
        );
        let (height, min_height, y) = fit_side(
            (self.height, self.min_height, self.y),
            (area.y, area.height),
            margin,
            frame.1,
        );
        Self {
            x,
            y,
            width,
            height,
            min_width,
            min_height,
        }
    }
}

/// Size, smallest size and position of one side of a window.
fn fit_side(
    (size, min, position): (f64, f64, f64),
    (start, length): (f64, f64),
    margin: f64,
    frame: f64,
) -> (f64, f64, f64) {
    let available = (length - 2.0 * margin - frame).floor().max(1.0);
    let is_inside = position >= start && position + size + frame <= start + length;
    let is_small_enough = size <= available;
    let size = size.min(available);
    let position = if is_inside && is_small_enough {
        position
    } else {
        let last = start + length - margin - frame - size;
        position.min(last).max(start + margin).round()
    };
    (size, min.min(available), position)
}

/// Makes sure that a new window does not reach behind the task bar or beyond the screen, whose size
/// in logical pixels shrinks with its scaling: 1920 x 1080 at 150 % are only 1280 x 720. `min_size` is
/// the smallest size of the window in logical pixels, which gives way if the screen is even smaller.
/// `size` is what the window should have instead of its current size, in logical pixels as well.
pub fn fit_on_screen<R: Runtime>(
    window: &WebviewWindow<R>,
    min_size: (f64, f64),
    size: Option<(f64, f64)>,
) {
    // A window in the wrong place is better than none, so nothing here is an error.
    let _ = try_to_fit(window, min_size, size);
}

fn try_to_fit<R: Runtime>(
    window: &WebviewWindow<R>,
    min_size: (f64, f64),
    size: Option<(f64, f64)>,
) -> tauri::Result<()> {
    let monitor = match window.current_monitor()? {
        Some(monitor) => Some(monitor),
        None => window.primary_monitor()?,
    };
    let has_area = |m: &Monitor| m.work_area().size.width > 0 && m.work_area().size.height > 0;
    let Some(monitor) = monitor.filter(has_area) else {
        // There is nothing to fit it into.
        return match size {
            Some((width, height)) => window.set_size(LogicalSize::new(width, height)),
            None => Ok(()),
        };
    };
    let (scale, work_area) = (monitor.scale_factor(), monitor.work_area());
    let area = Area {
        x: work_area.position.x.into(),
        y: work_area.position.y.into(),
        width: work_area.size.width.into(),
        height: work_area.size.height.into(),
    };
    let (inner, outer) = (window.inner_size()?, window.outer_size()?);
    let title_bar = match outer.height.saturating_sub(inner.height) {
        // Linux adds it only once the window is on the screen.
        0 => TITLE_BAR * scale,
        height => height.into(),
    };
    let frame = (outer.width.saturating_sub(inner.width).into(), title_bar);
    // Wayland does not tell.
    let position = window.outer_position().unwrap_or(work_area.position);
    let current = Placement {
        x: position.x.into(),
        y: position.y.into(),
        width: inner.width.into(),
        height: inner.height.into(),
        min_width: min_size.0 * scale,
        min_height: min_size.1 * scale,
    };
    // Not set before, because some systems take a while to change the size.
    let wanted = match size {
        Some((width, height)) => current.resized(width * scale, height * scale),
        None => current,
    };
    let fitted = wanted.fit(area, MARGIN * scale, frame);

    let min = |p: &Placement| (p.min_width, p.min_height);
    if min(&fitted) != min(&current) {
        let (width, height) = min(&fitted);
        window.set_min_size(Some(LogicalSize::new(width / scale, height / scale)))?;
    }
    let is_resized = (fitted.width, fitted.height) != (current.width, current.height);
    if is_resized {
        window.set_size(PhysicalSize::new(fitted.width as u32, fitted.height as u32))?;
    }
    // Window managers of Linux place a window themselves once it is shown.
    let is_moved = is_resized || (fitted.x, fitted.y) != (current.x, current.y);
    if is_moved && !cfg!(target_os = "linux") {
        window.set_position(PhysicalPosition::new(fitted.x as i32, fitted.y as i32))?;
    }
    Ok(())
}

/// Turns off the context menu of the browser. Its keyboard shortcuts, such as F5, which would reload the
/// page and lose what the user has not saved, are turned off by `browserAcceleratorKeys` in
/// `tauri.conf.json` and by the builder of the detached windows.
#[cfg(windows)]
pub fn disable_browser_menu<R: Runtime>(window: &WebviewWindow<R>) {
    // Everything works without this, so failures only cost the menu.
    let _ = window.with_webview(|webview| {
        let _ = unsafe { webview2::disable_context_menu(&webview.controller()) };
    });
}

#[cfg(not(windows))]
pub fn disable_browser_menu<R: Runtime>(_: &WebviewWindow<R>) {}

#[cfg(windows)]
mod webview2 {
    use webview2_com::ContextMenuRequestedEventHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2_11, ICoreWebView2Controller,
    };
    use windows_core::Interface;

    /// # Safety
    /// Only on the thread of the window.
    pub unsafe fn disable_context_menu(
        controller: &ICoreWebView2Controller,
    ) -> windows_core::Result<()> {
        unsafe {
            let webview = controller.CoreWebView2()?;
            webview
                .Settings()?
                .SetAreDefaultContextMenusEnabled(false)?;
            // WebView2 looks at this setting when it starts to load a page, which it may have done already.
            let handler =
                ContextMenuRequestedEventHandler::create(Box::new(|_, request| match request {
                    Some(request) => request.SetHandled(true),
                    None => Ok(()),
                }));
            let mut token = 0;
            webview
                .cast::<ICoreWebView2_11>()?
                .add_ContextMenuRequested(&handler, &mut token)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    /// The configuration that the application is built with.
    fn main_window() -> Value {
        let config: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        config["app"]["windows"][0].clone()
    }

    #[test]
    fn windows_have_the_background_of_the_page() {
        let style = include_str!("../../ui/src/style.css");
        let Color(red, green, blue, alpha) = BACKGROUND;
        let color = format!("#{red:02x}{green:02x}{blue:02x}");
        assert!(style.contains(&format!("--bg: {color};")), "{color}");
        assert_eq!(alpha, 0xff);
        assert_eq!(main_window()["backgroundColor"], json!(color));
    }

    #[test]
    fn the_main_window_ignores_the_shortcuts_of_the_browser() {
        assert_eq!(main_window()["browserAcceleratorKeys"], json!(false));
    }

    /// macOS only tells a user that the application needs a later version if `Info.plist` does, and the
    /// application comes with slang.
    #[test]
    fn everything_needs_the_same_version_of_macos() {
        let config: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let version = &config["bundle"]["macOS"]["minimumSystemVersion"];
        let version = version.as_str().unwrap();
        let slang = include_str!("../../../../.github/actions/slang/build.sh");
        let option = format!("-DCMAKE_OSX_DEPLOYMENT_TARGET={version})");
        assert!(slang.contains(&option), "{option}");
        let release = include_str!("../../../../.github/workflows/release.yml");
        let variable = format!("MACOSX_DEPLOYMENT_TARGET: \"{version}\"");
        assert!(release.contains(&variable), "{variable}");
    }

    /// The title bar and the borders of Windows 11 at 100 %, without scaling.
    const FRAME: (f64, f64) = (16.0, 39.0);
    const TASK_BAR: f64 = 48.0;

    /// Opens a window of the given logical size on a screen of Windows 11, whose task bar is at the bottom.
    fn open(screen: (f64, f64), scale: f64, size: (f64, f64), at: (f64, f64)) -> (Placement, Area) {
        let area = Area {
            x: 0.0,
            y: 0.0,
            width: screen.0,
            height: screen.1 - TASK_BAR * scale,
        };
        let window = Placement {
            x: at.0,
            y: at.1,
            width: size.0 * scale,
            height: size.1 * scale,
            min_width: 1024.0 * scale,
            min_height: 640.0 * scale,
        };
        let frame = (FRAME.0 * scale, FRAME.1 * scale);
        (window.fit(area, MARGIN * scale, frame), area)
    }

    #[test]
    fn windows_stay_above_the_task_bar_at_any_scaling() {
        let screens = [(1366.0, 768.0), (1920.0, 1080.0), (2560.0, 1440.0)];
        for screen in screens {
            for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
                for at in [(0.0, 0.0), (200.0, 200.0), (-40.0, 900.0)] {
                    let (window, area) = open(screen, scale, (1440.0, 900.0), at);
                    let right = window.x + window.width + FRAME.0 * scale;
                    let bottom = window.y + window.height + FRAME.1 * scale;
                    let what = format!("{screen:?} at {scale}, {at:?}: {window:?}");
                    assert!(window.x >= area.x && right <= area.width, "{what}");
                    assert!(window.y >= area.y && bottom <= area.height, "{what}");
                    // Otherwise, the system would make it larger again.
                    assert!(window.min_width <= window.width, "{what}");
                    assert!(window.min_height <= window.height, "{what}");
                }
            }
        }
    }

    #[test]
    fn windows_that_fit_are_left_alone() {
        let (window, _) = open((2560.0, 1440.0), 1.0, (1440.0, 900.0), (104.0, 104.0));
        assert_eq!((window.x, window.y), (104.0, 104.0));
        assert_eq!((window.width, window.height), (1440.0, 900.0));
        assert_eq!((window.min_width, window.min_height), (1024.0, 640.0));
        // Up to the edge.
        let (window, _) = open((1456.0, 987.0), 1.0, (1440.0, 900.0), (0.0, 0.0));
        assert_eq!((window.x, window.width), (8.0, 1424.0));
    }

    /// The screen may be another one than when the size was saved.
    #[test]
    fn saved_sizes_have_to_fit_as_well() {
        let restore = |screen: (f64, f64), scale: f64, size: (f64, f64)| {
            let (window, area) = open(screen, scale, (1440.0, 900.0), (0.0, 0.0));
            // As it was before it was fitted.
            let window = Placement {
                min_width: 1024.0 * scale,
                min_height: 640.0 * scale,
                ..window
            };
            let frame = (FRAME.0 * scale, FRAME.1 * scale);
            let wanted = window.resized(size.0 * scale, size.1 * scale);
            let fitted = wanted.fit(area, MARGIN * scale, frame);
            assert!(fitted.x + fitted.width + frame.0 <= area.width);
            assert!(fitted.y + fitted.height + frame.1 <= area.height);
            (
                (fitted.width / scale).round(),
                (fitted.height / scale).round(),
            )
        };
        let full_hd = (1920.0, 1080.0);
        assert_eq!(restore(full_hd, 1.0, (1200.0, 700.0)), (1200.0, 700.0));
        assert_eq!(restore(full_hd, 1.0, (1600.0, 950.0)), (1600.0, 950.0));
        // Saved on a larger screen, or without scaling.
        assert_eq!(restore(full_hd, 1.0, (2500.0, 1300.0)), (1888.0, 977.0));
        assert_eq!(restore(full_hd, 1.5, (1600.0, 950.0)), (1248.0, 617.0));
        // By an earlier version that allowed less, or by hand.
        assert_eq!(restore(full_hd, 1.0, (10.0, 10.0)), (1024.0, 640.0));
    }

    #[test]
    fn windows_move_into_the_area_of_their_own_screen() {
        // To the left of the first one, with a task bar at the top.
        let area = Area {
            x: -1920.0,
            y: 40.0,
            width: 1920.0,
            height: 1040.0,
        };
        let window = Placement {
            x: -700.0,
            y: 0.0,
            width: 1180.0,
            height: 780.0,
            min_width: 640.0,
            min_height: 420.0,
        };
        let fitted = window.fit(area, 8.0, (16.0, 39.0));
        assert_eq!((fitted.x, fitted.y), (-1204.0, 48.0));
        assert_eq!((fitted.width, fitted.height), (1180.0, 780.0));
    }
}
