//! Panels of the workbench in native windows of their own. They load the same page as the main
//! window, which reads from its URL what to show. Contract: `docs/V035_CONTRACT.md`.

use openhighway_core::{DetachedPanelKind, DetachedWindowInfo, OpenDetachedWindowRequest};
use serde_json::Value;
use std::fmt::Display;
use std::sync::{Mutex, PoisonError};
use tauri::{
    AppHandle, Manager, Runtime, State, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    Window, WindowEvent,
};

use crate::native;
use crate::workspace::Answer;

/// Label that Tauri gives the window of `tauri.conf.json`.
pub const MAIN_WINDOW: &str = "main";
/// `capabilities/default.json` has it as well: without it, a window could not listen to events.
const LABEL_PREFIX: &str = "panel-";

const DEFAULT_SIZE: (f64, f64) = (1180.0, 780.0);
const MIN_SIZE: (f64, f64) = (640.0, 420.0);

/// Held while a window is looked up and created, so that two requests do not both create it.
#[derive(Default)]
pub struct Opening(Mutex<()>);

/// The name of a panel in JSON, URLs and labels.
fn slug(panel: DetachedPanelKind) -> String {
    let name = serde_json::to_value(panel).unwrap_or_default();
    name.as_str().unwrap_or_default().into()
}

fn label_of(panel: DetachedPanelKind) -> String {
    format!("{LABEL_PREFIX}{}", slug(panel))
}

/// None for the main window.
fn panel_of(label: &str) -> Option<DetachedPanelKind> {
    let slug = label.strip_prefix(LABEL_PREFIX)?;
    serde_json::from_value(Value::from(slug)).ok()
}

/// `index.html?detached=layout&projectId=...`
fn page(req: &OpenDetachedWindowRequest) -> Result<String, String> {
    // Only for its query.
    let mut url = Url::parse("tauri://localhost/index.html").map_err(text)?;
    let optional = [
        ("projectId", &req.project_id),
        ("projectPath", &req.project_path),
        ("doc", &req.document_id),
    ];
    url.query_pairs_mut()
        .append_pair("detached", &slug(req.panel))
        .extend_pairs(
            optional
                .iter()
                .filter_map(|(name, value)| Some((name, value.as_deref()?))),
        );
    // Only form decoders understand `+`. A real one is `%2B` here.
    let query = url.query().unwrap_or_default().replace('+', "%20");
    Ok(format!("index.html?{query}"))
}

fn text(error: impl Display) -> String {
    error.to_string()
}

fn info<R: Runtime>(window: &WebviewWindow<R>) -> Option<DetachedWindowInfo> {
    Some(DetachedWindowInfo {
        label: window.label().into(),
        panel: panel_of(window.label())?,
        title: window.title().unwrap_or_default(),
    })
}

/// Opens the window of a panel. If there is one already, it gets the title and comes to the front,
/// and keeps showing what it does.
// Async, because creating a window in a synchronous command blocks forever on Windows.
#[tauri::command]
pub async fn open_detached_window<R: Runtime>(
    app: AppHandle<R>,
    opening: State<'_, Opening>,
    req: OpenDetachedWindowRequest,
) -> Answer<DetachedWindowInfo> {
    let label = label_of(req.panel);
    let _turn = opening.0.lock().unwrap_or_else(PoisonError::into_inner);
    let window = match app.get_webview_window(&label) {
        Some(window) => {
            window.set_title(&req.title).map_err(text)?;
            window.unminimize().map_err(text)?;
            window.set_focus().map_err(text)?;
            window
        }
        None => {
            let size =
                |given: Option<f64>, default: f64, min: f64| given.unwrap_or(default).max(min);
            let width = size(req.width, DEFAULT_SIZE.0, MIN_SIZE.0);
            let height = size(req.height, DEFAULT_SIZE.1, MIN_SIZE.1);
            let page = WebviewUrl::App(page(&req)?.into());
            let window = WebviewWindowBuilder::new(&app, &label, page)
                .title(&req.title)
                .inner_size(width, height)
                .min_inner_size(MIN_SIZE.0, MIN_SIZE.1)
                .background_color(native::BACKGROUND)
                .browser_accelerator_keys(false)
                // Until it has its place.
                .visible(false)
                .build()
                .map_err(text)?;
            native::disable_browser_menu(&window);
            native::fit_on_screen(&window, MIN_SIZE, None);
            window.show().map_err(text)?;
            let _ = window.set_focus();
            window
        }
    };
    Ok(DetachedWindowInfo {
        label: window.label().into(),
        panel: req.panel,
        title: req.title,
    })
}

/// Ordered by label.
#[tauri::command]
pub async fn list_detached_windows<R: Runtime>(
    app: AppHandle<R>,
) -> Answer<Vec<DetachedWindowInfo>> {
    let mut windows: Vec<_> = app.webview_windows().values().filter_map(info).collect();
    windows.sort_by(|a, b| a.label.cmp(&b.label));
    Ok(windows)
}

/// Tells whether there was such a window. The main window is none.
#[tauri::command]
pub async fn close_detached_window<R: Runtime>(app: AppHandle<R>, label: String) -> Answer<bool> {
    let window = panel_of(&label).and_then(|_| app.get_webview_window(&label));
    match window {
        Some(window) => window.close().map(|()| true).map_err(text),
        None => Ok(false),
    }
}

/// Changes the title of the window that calls it.
#[tauri::command]
pub async fn set_window_title<R: Runtime>(window: WebviewWindow<R>, title: String) -> Answer<()> {
    window.set_title(&title).map_err(text)
}

/// Closes all panels once the main window is gone. Otherwise, they would keep the application
/// running. Not before, since the page may ask the user whether to close it at all.
pub fn close_panels_with_main_window<R: Runtime>(window: &Window<R>, event: &WindowEvent) {
    if window.label() != MAIN_WINDOW || !matches!(event, WindowEvent::Destroyed) {
        return;
    }
    let windows = window.app_handle().webview_windows();
    for panel in windows.values().filter(|w| panel_of(w.label()).is_some()) {
        // Unlike `close`, their pages cannot prevent this.
        let _ = panel.destroy();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::tests::{invoke, window};
    use serde_json::json;

    fn request(value: Value) -> OpenDetachedWindowRequest {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn panels_have_stable_labels() {
        use DetachedPanelKind::*;
        let panels = [
            (Sources, "panel-sources"),
            (Config, "panel-config"),
            (Dashboard, "panel-dashboard"),
            (Layout, "panel-layout"),
            (Waveforms, "panel-waveforms"),
            (Sweep, "panel-sweep"),
            (Logs, "panel-logs"),
        ];
        for (panel, label) in panels {
            assert_eq!(label_of(panel), label);
            assert_eq!(panel_of(label), Some(panel));
        }
        for label in ["main", "layout", "panel-", "panel-other"] {
            assert_eq!(panel_of(label), None, "{label}");
        }
    }

    #[test]
    fn pages_get_everything_in_their_url() {
        let page = |value| page(&request(value)).unwrap();
        assert_eq!(
            page(json!({ "panel": "logs", "title": "Logs" })),
            "index.html?detached=logs"
        );
        let all = page(json!({
            "panel": "layout", "title": "", "project_id": "p&1",
            "project_path": r"C:\My chips\a+b.ohw", "document_id": "outputs/칩.gds#1",
        }));
        assert_eq!(
            all,
            "index.html?detached=layout&projectId=p%261\
             &projectPath=C%3A%5CMy%20chips%5Ca%2Bb.ohw&doc=outputs%2F%EC%B9%A9.gds%231"
        );
    }

    /// Names and arguments as agreed with the UI.
    #[test]
    fn commands_accept_the_agreed_arguments() {
        let name = format!("openhighway-desktop-windows-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&root).unwrap();
        let main = window(
            &root,
            tauri::generate_handler![
                open_detached_window,
                list_detached_windows,
                close_detached_window,
                set_window_title,
            ],
        );
        let ok = |cmd: &str, args: Value| invoke(&main, cmd, args).unwrap();

        assert_eq!(ok("list_detached_windows", json!({})), json!([]));
        let waves = json!({ "panel": "waveforms", "title": "Waveforms — A", "project_id": "a" });
        let opened = ok("open_detached_window", json!({ "req": waves }));
        assert_eq!(opened["label"], "panel-waveforms");
        assert_eq!(opened["panel"], "waveforms");
        assert_eq!(opened["title"], "Waveforms — A");
        ok(
            "open_detached_window",
            json!({ "req": { "panel": "logs", "title": "Logs" } }),
        );
        // No second one of the same panel.
        let again = json!({ "req": { "panel": "waveforms", "title": "B" } });
        assert_eq!(ok("open_detached_window", again)["title"], "B");
        let listed = ok("list_detached_windows", json!({}));
        let labels: Vec<_> = listed
            .as_array()
            .unwrap()
            .iter()
            .map(|w| &w["label"])
            .collect();
        assert_eq!(labels, ["panel-logs", "panel-waveforms"]);

        assert_eq!(
            ok("set_window_title", json!({ "title": "A*" })),
            Value::Null
        );
        for label in ["main", "panel-layout", "none"] {
            let closed = ok("close_detached_window", json!({ "label": label }));
            assert_eq!(closed, false, "{label}");
        }
        let closed = ok("close_detached_window", json!({ "label": "panel-logs" }));
        assert_eq!(closed, true);
        std::fs::remove_dir_all(root).unwrap();
    }
}
