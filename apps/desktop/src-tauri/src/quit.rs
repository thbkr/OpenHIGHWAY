//! Keeps the application from quitting before the page has asked about unsaved changes and running jobs.
//! Contract: `docs/V097_CONTRACT.md`, section 2.
//!
//! On macOS, that takes a menu of our own, which also leaves undoing to the page. Contract:
//! `docs/V0911_ALLCLEAR_CONTRACT.md`, section 1.2.

use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Emitter, ExitRequestApi, Manager, Runtime, State};

use crate::DesktopState;
use crate::windows::MAIN_WINDOW;

/// Asks the page of the main window whether the application may quit. It answers with [`confirm_app_quit`].
const QUIT_REQUESTED_EVENT: &str = "openhighway://quit-requested";

/// Whether the application may quit without asking.
#[derive(Default)]
pub struct QuitGate {
    allow_exit: AtomicBool,
}

impl QuitGate {
    /// Whether the page has to be asked first. Without the main window, nobody could answer: it is closed only
    /// after its page has asked the same.
    fn must_ask(&self, has_main_window: bool) -> bool {
        has_main_window && !self.allow_exit.load(Ordering::SeqCst)
    }

    fn open(&self) {
        self.allow_exit.store(true, Ordering::SeqCst);
    }
}

/// Handles `RunEvent::ExitRequested`.
pub fn on_exit_requested<R: Runtime>(app: &AppHandle<R>, api: &ExitRequestApi) {
    if ask_page(app) {
        api.prevent_exit();
    }
}

/// Asks the page if that is necessary, and tells whether it is.
fn ask_page<R: Runtime>(app: &AppHandle<R>) -> bool {
    let main = app.get_webview_window(MAIN_WINDOW);
    // Before `setup` has ended, there is nothing to lose.
    let Some(state) = app.try_state::<DesktopState>() else {
        return false;
    };
    let Some(main) = main.filter(|_| state.quit.must_ask(true)) else {
        return false;
    };
    // The question must be visible. A window that cannot come to the front can still show it.
    if main.is_minimized().unwrap_or(false) {
        let _ = main.unminimize();
    }
    let _ = main.set_focus();
    let _ = app.emit_to(MAIN_WINDOW, QUIT_REQUESTED_EVENT, ());
    true
}

/// The page allows it, so the application quits. `RunEvent::Exit` stops whatever is still running.
#[tauri::command]
pub fn confirm_app_quit<R: Runtime>(app: AppHandle<R>, state: State<'_, DesktopState>) {
    state.quit.open();
    app.exit(0);
}

/// The Quit item of the menu that [`menu`] makes.
#[cfg(any(target_os = "macos", test))]
const QUIT_ITEM: &str = "openhighway-quit";

/// An item of the Edit menu that tells the page of the window what to do. That of the system only knows what was typed
/// into the page, and not what its editors do, and it also changes fields that are hidden.
#[cfg(any(target_os = "macos", test))]
struct EditItem {
    id: &'static str,
    /// The same as that of the item of the system.
    text: &'static str,
    shortcut: &'static str,
    event: &'static str,
}

#[cfg(any(target_os = "macos", test))]
const EDIT_ITEMS: [EditItem; 2] = [
    EditItem {
        id: "openhighway-undo",
        text: "Undo",
        shortcut: "Cmd+Z",
        event: "openhighway://edit-undo",
    },
    EditItem {
        id: "openhighway-redo",
        text: "Redo",
        shortcut: "Cmd+Shift+Z",
        event: "openhighway://edit-redo",
    },
];

/// The default menu of Tauri with other items for Quit, Undo and Redo. The Quit item of the system (Cmd+Q) ends the
/// process without `RunEvent::ExitRequested`, so that nobody could be asked.
#[cfg(target_os = "macos")]
pub fn menu<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<tauri::menu::Menu<R>> {
    use tauri::menu::{Menu, MenuItem};

    let menu = Menu::default(app)?;
    // The first menu is that of the application, and ends with Quit.
    let items = menu.items()?;
    if let Some(own) = items.first().and_then(|item| item.as_submenu())
        && let Some(last) = own.items()?.last().and_then(|i| i.as_predefined_menuitem())
    {
        own.remove(last)?;
        let text = format!("Quit {}", app.package_info().name);
        let quit = MenuItem::with_id(app, QUIT_ITEM, text, true, Some("Cmd+Q"))?;
        own.append(&quit)?;
    }
    replace_edit_items(app, &menu)?;
    Ok(menu)
}

/// Puts [`EDIT_ITEMS`] in the places of those of the system in the Edit menu.
#[cfg(any(target_os = "macos", test))]
fn replace_edit_items<R: Runtime>(
    app: &AppHandle<R>,
    menu: &tauri::menu::Menu<R>,
) -> tauri::Result<()> {
    for submenu in menu.items()?.iter().filter_map(|item| item.as_submenu()) {
        if submenu.text()? != "Edit" {
            continue;
        }
        for (position, item) in submenu.items()?.iter().enumerate() {
            let Some(system) = item.as_predefined_menuitem() else {
                continue;
            };
            let text = system.text()?;
            let Some(own) = EDIT_ITEMS.iter().find(|own| own.text == text) else {
                continue;
            };
            let shortcut = Some(own.shortcut);
            let own = tauri::menu::MenuItem::with_id(app, own.id, own.text, true, shortcut)?;
            submenu.remove(system)?;
            submenu.insert(&own, position)?;
        }
    }
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
pub fn on_menu_event<R: Runtime>(app: &AppHandle<R>, event: tauri::menu::MenuEvent) {
    if event.id() == QUIT_ITEM {
        // Leads to `RunEvent::ExitRequested`.
        app.exit(0);
    } else if let Some(item) = EDIT_ITEMS.iter().find(|item| event.id() == item.id) {
        let windows = app.webview_windows().into_iter();
        let windows = windows.map(|(label, w)| (label, w.is_focused().unwrap_or(false)));
        let _ = app.emit_to(focused_window(windows), item.event, ());
    }
}

/// The label of the window that has the focus, among all with whether they have it. The main window if none does, for
/// example while a dialog of the system is open.
#[cfg(any(target_os = "macos", test))]
fn focused_window(windows: impl IntoIterator<Item = (String, bool)>) -> String {
    let mut windows = windows.into_iter();
    let focused = windows.find(|(_, is_focused)| *is_focused);
    focused.map_or_else(|| MAIN_WINDOW.into(), |(label, _)| label)
}

/// Quit in the Dock, AppleScript, and logging out. Unlike the menu, they make the system end the process, which only
/// asks the delegate of the application, and the one of Tauri does not answer.
#[cfg(target_os = "macos")]
pub mod terminate {
    use objc2::ffi::class_addMethod;
    use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
    use objc2::{MainThreadMarker, sel};
    use objc2_app_kit::{NSApplication, NSApplicationTerminateReply};
    use std::sync::OnceLock;
    use tauri::{AppHandle, Runtime};

    /// Whether the page was asked, so that the application has to wait.
    static ASK: OnceLock<Box<dyn Fn() -> bool + Send + Sync>> = OnceLock::new();

    /// What `applicationShouldTerminate:` takes and returns: an `NSUInteger`, the object, the selector and the sender.
    const TYPES: &std::ffi::CStr = c"Q@:@";

    type ShouldTerminate =
        extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject) -> NSApplicationTerminateReply;

    extern "C-unwind" fn should_terminate(
        _delegate: &AnyObject,
        _selector: Sel,
        _sender: *mut AnyObject,
    ) -> NSApplicationTerminateReply {
        answer(ASK.get().is_some_and(|ask| ask()))
    }

    /// The system must not wait for the page (`TerminateLater`), because it says nothing if the user cancels, and the
    /// application would hang. If the user agrees, [`super::confirm_app_quit`] quits.
    fn answer(is_asked: bool) -> NSApplicationTerminateReply {
        match is_asked {
            true => NSApplicationTerminateReply::TerminateCancel,
            false => NSApplicationTerminateReply::TerminateNow,
        }
    }

    /// Makes the delegate of the application ask the page. Without a delegate, everything stays as it is.
    pub fn guard<R: Runtime>(app: &AppHandle<R>) {
        let Some(thread) = MainThreadMarker::new() else {
            return;
        };
        let Some(delegate) = NSApplication::sharedApplication(thread).delegate() else {
            return;
        };
        let app = app.clone();
        if ASK.set(Box::new(move || super::ask_page(&app))).is_ok() {
            let delegate: &AnyObject = (*delegate).as_ref();
            add_to(delegate.class());
        }
    }

    /// Adds the method to a class. Returns false if it has one of its own, which stays.
    fn add_to(class: &AnyClass) -> bool {
        let function: ShouldTerminate = should_terminate;
        // SAFETY: Functions of any type may be passed on as `Imp`, and the runtime calls this one with the arguments
        // that `TYPES` describes, which are those of the function. Classes can get methods at any time.
        unsafe {
            let function = std::mem::transmute::<ShouldTerminate, Imp>(function);
            let class = std::ptr::from_ref(class).cast_mut();
            let selector = sel!(applicationShouldTerminate:);
            class_addMethod(class, selector, function, TYPES.as_ptr()).as_bool()
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use objc2::runtime::{ClassBuilder, NSObject};
        use objc2::{ClassType, Encode, msg_send};
        use std::sync::atomic::{AtomicBool, Ordering};

        #[test]
        fn the_system_waits_for_nobody() {
            use NSApplicationTerminateReply as Reply;
            assert_eq!(answer(true), Reply::TerminateCancel);
            assert_eq!(answer(false), Reply::TerminateNow);
            assert_eq!(Reply::ENCODING.to_string(), "Q");
        }

        #[test]
        fn a_delegate_without_an_answer_gets_one() {
            static MUST_ASK: AtomicBool = AtomicBool::new(true);
            let class = ClassBuilder::new(c"OpenHighwayTestDelegate", NSObject::class())
                .expect("a new class")
                .register();
            assert!(!class.responds_to(sel!(applicationShouldTerminate:)));
            assert!(add_to(class));
            assert!(!add_to(class), "the one that is there stays");
            assert!(class.responds_to(sel!(applicationShouldTerminate:)));

            let _ = ASK.set(Box::new(|| MUST_ASK.load(Ordering::SeqCst)));
            // SAFETY: `new` of `NSObject`, and the method that was just added.
            unsafe {
                let delegate: objc2::rc::Retained<NSObject> = msg_send![class, new];
                let sender: *mut AnyObject = std::ptr::null_mut();
                let ask = || -> NSApplicationTerminateReply {
                    msg_send![&*delegate, applicationShouldTerminate: sender]
                };
                assert_eq!(ask(), NSApplicationTerminateReply::TerminateCancel);
                MUST_ASK.store(false, Ordering::SeqCst);
                assert_eq!(ask(), NSApplicationTerminateReply::TerminateNow);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::tests::{invoke, window};
    use serde_json::json;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    use tauri::Listener;

    #[test]
    fn the_gate_only_opens_for_good() {
        let gate = QuitGate::default();
        assert!(!gate.allow_exit.load(Ordering::SeqCst));
        assert!(gate.must_ask(true) && gate.must_ask(true));
        assert!(!gate.must_ask(false), "nobody could answer");
        gate.open();
        assert!(!gate.must_ask(true) && !gate.must_ask(false));
        assert!(gate.allow_exit.load(Ordering::SeqCst));
    }

    /// Names as agreed with the UI.
    #[test]
    fn undo_and_redo_go_to_the_page() {
        let name = format!("openhighway-desktop-undo-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&root).unwrap();
        let main = window(&root, tauri::generate_handler![confirm_app_quit]);
        let app = main.app_handle().clone();
        let panel = tauri::WebviewWindowBuilder::new(&app, "panel-sources", Default::default());
        let panel = panel.build().unwrap();
        let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
        for event in ["openhighway://edit-undo", "openhighway://edit-redo"] {
            for window in [&main, &panel] {
                let (heard, label) = (Arc::clone(&heard), window.label().to_string());
                window.listen(event, move |given| {
                    assert_eq!(given.payload(), "null");
                    heard.lock().unwrap().push(format!("{label} {event}"));
                });
            }
        }
        for id in ["openhighway-undo", "openhighway-redo", "openhighway-other"] {
            on_menu_event(&app, tauri::menu::MenuEvent { id: id.into() });
        }
        // No window of this stand-in ever has the focus.
        assert_eq!(
            *heard.lock().unwrap(),
            [
                "main openhighway://edit-undo",
                "main openhighway://edit-redo"
            ]
        );

        // Quitting is as before. The stand-in panics when it is told to exit.
        let quit = catch_unwind(AssertUnwindSafe(|| {
            on_menu_event(
                &app,
                tauri::menu::MenuEvent {
                    id: QUIT_ITEM.into(),
                },
            )
        }));
        assert!(quit.is_err());
        assert_eq!(heard.lock().unwrap().len(), 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn events_of_the_menu_go_to_the_focused_window() {
        let focused = |windows: &[(&str, bool)]| {
            focused_window(windows.iter().map(|(label, is)| (label.to_string(), *is)))
        };
        let panel = [
            ("main", false),
            ("panel-logs", false),
            ("panel-sources", true),
        ];
        assert_eq!(focused(&panel), "panel-sources");
        assert_eq!(focused(&[("panel-logs", false), ("main", true)]), "main");
        assert_eq!(focused(&[("panel-logs", false)]), "main");
        assert_eq!(focused(&[]), "main");
    }

    /// The system only allows menus on the first thread of a process on macOS, which tests do not have.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn the_edit_menu_has_items_of_our_own() {
        use tauri::menu::{Menu, MenuItemKind};
        let app = tauri::test::mock_app();
        let menu = Menu::default(app.handle()).unwrap();
        let texts = |menu: &Menu<_>| {
            let submenus = menu.items().unwrap();
            let submenus = submenus.iter().map(|item| item.as_submenu().unwrap());
            let texts = submenus.map(|submenu| {
                let items = submenu.items().unwrap();
                let items = items.iter().map(|item| match item {
                    MenuItemKind::MenuItem(item) => format!("own {}", item.text().unwrap()),
                    MenuItemKind::Predefined(item) => item.text().unwrap(),
                    _ => "another kind".into(),
                });
                (submenu.text().unwrap(), items.collect::<Vec<_>>())
            });
            texts.collect::<Vec<_>>()
        };
        let mut expected = texts(&menu);
        replace_edit_items(app.handle(), &menu).unwrap();
        let edit = expected.iter_mut().find(|(text, _)| text == "Edit");
        let (_, edit) = edit.expect("an Edit menu");
        assert_eq!(edit[..2], ["Undo", "Redo"]);
        edit[0] = "own Undo".into();
        edit[1] = "own Redo".into();
        assert_eq!(texts(&menu), expected);

        let submenus = menu.items().unwrap();
        let mut submenus = submenus.iter().filter_map(|item| item.as_submenu());
        let edit = submenus.find(|submenu| submenu.text().unwrap() == "Edit");
        let items = edit.unwrap().items().unwrap();
        assert_eq!(*items[0].id(), "openhighway-undo");
        assert_eq!(*items[1].id(), "openhighway-redo");
    }

    /// Names as agreed with the UI.
    #[test]
    fn the_page_is_asked_until_it_confirms() {
        assert_eq!(QUIT_REQUESTED_EVENT, "openhighway://quit-requested");
        let name = format!("openhighway-desktop-quit-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&root).unwrap();
        let main = window(&root, tauri::generate_handler![confirm_app_quit]);
        let app = main.app_handle().clone();
        let asked = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&asked);
        main.listen("openhighway://quit-requested", move |event| {
            assert_eq!(event.payload(), "null");
            count.fetch_add(1, Ordering::SeqCst);
        });

        assert!(ask_page(&app) && ask_page(&app));
        assert_eq!(asked.load(Ordering::SeqCst), 2);
        // The stand-in for a window system panics when it is told to exit.
        let confirmed = catch_unwind(AssertUnwindSafe(|| {
            invoke(&main, "confirm_app_quit", json!({}))
        }));
        assert!(confirmed.is_err(), "it did not exit: {confirmed:?}");
        assert!(!ask_page(&app));
        assert_eq!(asked.load(Ordering::SeqCst), 2);
        std::fs::remove_dir_all(root).unwrap();
    }
}
