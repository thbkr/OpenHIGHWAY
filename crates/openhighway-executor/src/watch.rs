use chrono::Utc;
use openhighway_core::AppEvent;
use openhighway_workspace::WorkspaceWatcher;
use std::sync::Arc;

use crate::manager::{RunManager, lock};

impl RunManager {
    /// Tells subscribers from now on when files of the workspace change, whoever changes them. Follows
    /// [`Self::set_workspace_root`], and ends with [`Self::shutdown`].
    pub fn watch_workspace(&self) {
        let mut watcher = lock(&self.watcher);
        // Another workspace may have been opened in between.
        let root = self.workspace_root();
        if watcher.as_ref().is_some_and(|w| w.root() == root) || self.stopping.is_cancelled() {
            return;
        }
        // There is never more than one, so that nothing is reported after the event of the next one.
        *watcher = None;
        let hub = Arc::clone(&self.hub);
        let on_change = move |paths| {
            hub.publish(AppEvent::WorkspaceFilesChanged {
                paths,
                timestamp: Utc::now(),
            });
        };
        // Only fails if the system has no threads left. Everything else works without it.
        *watcher = WorkspaceWatcher::start(root, on_change).ok();
    }

    /// Watches the workspace that was opened now instead of the one before, if any was watched.
    pub(crate) fn follow_workspace(&self) {
        let is_watching = lock(&self.watcher).is_some();
        if is_watching {
            self.watch_workspace();
        }
    }

    pub(crate) fn stop_watching(&self) {
        *lock(&self.watcher) = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EventStream;
    use std::path::Path;
    use std::time::Duration;

    async fn changed(events: &mut EventStream) -> Vec<String> {
        let event = tokio::time::timeout(Duration::from_secs(20), events.next());
        match event.await.expect("nothing is reported") {
            Some(AppEvent::WorkspaceFilesChanged { paths, timestamp }) => {
                assert!((Utc::now() - timestamp).num_seconds() < 10);
                paths
            }
            event => panic!("{event:?}"),
        }
    }

    /// Waits until a workspace is watched.
    async fn begin(events: &mut EventStream, root: &Path) {
        for _ in 0..50 {
            std::fs::write(root.join("begin.v"), "").unwrap();
            let wait = tokio::time::timeout(Duration::from_millis(400), events.next());
            if wait.await.is_ok() {
                return;
            }
        }
        panic!("nothing is reported");
    }

    async fn is_silent(events: &mut EventStream) -> bool {
        let wait = Duration::from_millis(600);
        tokio::time::timeout(wait, events.next()).await.is_err()
    }

    #[tokio::test]
    async fn changes_by_other_programs_are_events() {
        let root = std::env::temp_dir().join(format!("openhighway-others-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("rtl")).unwrap();
        let path = |name: &str| root.join(name);
        std::fs::write(path("chip.ohw"), "{}").unwrap();
        std::fs::write(path("rtl/old.sv"), "").unwrap();
        let runs = RunManager::new(root.clone(), []);
        runs.watch_workspace();
        let mut events = runs.subscribe();
        begin(&mut events, &root).await;

        // A project, in place and by a file that takes its name.
        std::fs::write(path("chip.ohw"), "{\"name\": \"a\"}").unwrap();
        assert_eq!(changed(&mut events).await, ["chip.ohw"]);
        std::fs::write(path("chip.ohw.tmp"), "{\"name\": \"b\"}").unwrap();
        std::fs::rename(path("chip.ohw.tmp"), path("chip.ohw")).unwrap();
        assert_eq!(changed(&mut events).await, ["chip.ohw"]);

        std::fs::remove_file(path("rtl/old.sv")).unwrap();
        assert_eq!(changed(&mut events).await, ["rtl/old.sv"]);
        std::fs::write(path("rtl/new.sv"), "").unwrap();
        assert_eq!(changed(&mut events).await, ["rtl/new.sv"]);
        std::fs::remove_file(path("chip.ohw")).unwrap();
        assert_eq!(changed(&mut events).await, ["chip.ohw"]);

        runs.shutdown().await;
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn changes_of_the_open_workspace_are_events() {
        let base = std::env::temp_dir().join(format!("openhighway-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let [first, second] = ["first", "second"].map(|name| base.join(name));
        for root in [&first, &second] {
            std::fs::create_dir_all(root.join("rtl")).unwrap();
        }
        let save = |root: &Path| std::fs::write(root.join("rtl/top.sv"), "x").unwrap();
        let runs = RunManager::new(first.clone(), []);
        let mut events = runs.subscribe();
        // Not before somebody asks for it, which the CLI does not.
        save(&first);
        assert!(is_silent(&mut events).await);
        runs.set_workspace_root(second.clone());
        save(&second);
        assert!(is_silent(&mut events).await);
        runs.set_workspace_root(first.clone());

        runs.watch_workspace();
        begin(&mut events, &first).await;
        save(&first);
        assert_eq!(changed(&mut events).await, ["rtl/top.sv"]);
        // The same one is opened again.
        runs.set_workspace_root(first.clone());
        save(&first);
        assert_eq!(changed(&mut events).await, ["rtl/top.sv"]);

        runs.set_workspace_root(second.clone());
        begin(&mut events, &second).await;
        save(&first);
        assert!(is_silent(&mut events).await);
        save(&second);
        assert_eq!(changed(&mut events).await, ["rtl/top.sv"]);

        runs.shutdown().await;
        runs.watch_workspace();
        runs.set_workspace_root(first.clone());
        save(&first);
        save(&second);
        assert!(is_silent(&mut events).await);
        std::fs::remove_dir_all(base).unwrap();
    }
}
