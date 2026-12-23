use super::*;
use async_trait::async_trait;
use axum::body::Body;
use futures_util::StreamExt;
use openhighway_core::*;
use openhighway_executor::{ExecContext, NodeOutcome};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Duration;
use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest};
use tower::ServiceExt;

/// ORFS configuration and graph, but every node just waits for cancellation.
struct WaitingBackend(OrfsBackend);

#[async_trait]
impl FlowBackend for WaitingBackend {
    fn info(&self) -> BackendInfo {
        self.0.info()
    }
    fn config_schema(&self) -> ConfigSchema {
        self.0.config_schema()
    }
    fn generate_config(&self, project: &ProjectManifest) -> Result<GeneratedConfigBundle> {
        self.0.generate_config(project)
    }
    fn build_flow_graph(&self, project: &ProjectManifest) -> Result<FlowGraph> {
        self.0.build_flow_graph(project)
    }
    fn parse_metrics(&self, raw: &BTreeMap<String, String>) -> Result<RunMetrics> {
        self.0.parse_metrics(raw)
    }
}

#[async_trait]
impl ExecutableBackend for WaitingBackend {
    async fn prepare(&self, _: &ExecContext) -> Result<()> {
        Ok(())
    }
    async fn run_node(&self, ctx: &ExecContext, _: &FlowNode) -> Result<NodeOutcome> {
        ctx.cancel.cancelled().await;
        Err(CoreError::Cancelled)
    }
}

fn app() -> Router {
    app_with([Arc::new(WaitingBackend(OrfsBackend::new())) as _])
}

fn app_with(backends: impl IntoIterator<Item = Arc<dyn ExecutableBackend>>) -> Router {
    app_in(std::env::temp_dir(), backends)
}

fn app_in(
    workspace: PathBuf,
    backends: impl IntoIterator<Item = Arc<dyn ExecutableBackend>>,
) -> Router {
    let hardware = probe_hardware(DevicePreference::ForceCpu);
    router(Arc::new(AppState::new(hardware, workspace, backends)))
}

/// A project as the TypeScript client serialises it.
fn project() -> Value {
    json!({
        "id": "p1", "name": "Demo", "domain": "digital", "pdk": "sky130hd",
        "backend_id": "orfs", "top_module": "counter", "source_files": ["counter.v"],
        "target": { "kind": "local" },
        "config": { "clock_period_ns": "8" }, "macros": [],
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z"
    })
}

async fn post_json(app: &Router, path: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::post(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

async fn serve(app: Router) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

#[tokio::test]
async fn every_backend_is_served_the_same_way() {
    let app = app_with(flow_backends());
    let get = |path: String| {
        let request = Request::get(path).body(Body::empty()).unwrap();
        let response = app.clone().oneshot(request);
        async move {
            let body = response.await.unwrap().into_body();
            let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
            serde_json::from_slice::<Value>(&bytes).unwrap()
        }
    };
    let listed = get("/api/backends".into()).await;
    let ids: Vec<&str> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["librelane", "orfs", "spice"]);

    for (id, last_node) in [
        ("orfs", "finish"),
        ("librelane", "classic_flow"),
        ("spice", "summarize"),
    ] {
        let schema = get(format!("/api/schema/{id}")).await;
        assert_eq!(schema["backend_id"], id);

        // Defaults are enough for everything that is not required.
        let mut project = project();
        project["backend_id"] = json!(id);
        project["pdk"] = json!("sky130A");
        project["config"] = json!({});
        let (status, bundle) = post_json(&app, "/api/config/preview", project.clone()).await;
        assert_eq!(status, StatusCode::OK, "{id}: {bundle}");
        let (status, graph) = post_json(&app, "/api/flow/plan", project.clone()).await;
        assert_eq!(status, StatusCode::OK, "{id}: {graph}");
        let nodes = graph["nodes"].as_array().unwrap();
        assert_eq!(nodes.last().unwrap()["id"], last_node);

        project["source_files"] = json!([]);
        let (status, _) = post_json(&app, "/api/flow/run", json!({ "project": project })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{id}");
    }
}

#[tokio::test]
async fn run_and_cancel_are_streamed_over_the_websocket() {
    let app = app();
    let addr = serve(app.clone()).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/events"))
        .await
        .unwrap();

    let body = json!({ "project": project(), "target_node_id": "floorplan" });
    let (status, started) = post_json(&app, "/api/flow/run", body.clone()).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    let run_id = started["run_id"].as_str().unwrap().to_string();
    let (status, _) = post_json(&app, "/api/flow/run", body).await;
    assert_eq!(status, StatusCode::CONFLICT);

    let mut events: Vec<Value> = Vec::new();
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("timed out")
            .unwrap()
            .unwrap();
        let event: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
        if event["event"] == "node_status_changed" && event["status"] == "running" {
            assert_eq!(event["node_id"], "synth");
            let cancel = json!({ "run_id": run_id });
            let (status, _) = post_json(&app, "/api/flow/cancel", cancel).await;
            assert_eq!(status, StatusCode::ACCEPTED);
        }
        let done = event["event"] == "run_finished";
        events.push(event);
        if done {
            break;
        }
    }
    assert_eq!(events[0]["event"], "run_started");
    assert_eq!(events[0]["run_id"], run_id.as_str());
    let record = &events.last().unwrap()["record"];
    assert_eq!(record["run_id"], run_id.as_str());
    assert_eq!(record["succeeded"], false);
    assert!(
        events
            .iter()
            .any(|e| e["node_id"] == "floorplan" && e["status"] == "cancelled")
    );
}

#[tokio::test]
async fn invalid_requests_get_matching_status_codes() {
    let app = app();
    let with = |key: &str, value: Value| {
        let mut project = project();
        project[key] = value;
        json!({ "project": project })
    };
    let cases = [
        ("/api/flow/run", with("top_module", json!("a b")), 400),
        ("/api/flow/run", with("backend_id", json!("nope")), 404),
        (
            "/api/flow/run",
            json!({ "project": project(), "target_node_id": "nope" }),
            404,
        ),
        ("/api/flow/cancel", json!({ "run_id": "nope" }), 404),
    ];
    for (path, body, expected) in cases {
        let (status, reply) = post_json(&app, path, body).await;
        assert_eq!(status.as_u16(), expected, "{reply}");
        assert!(reply["error"].is_string());
    }
}

#[tokio::test]
async fn foreign_websites_are_rejected() {
    let app = app();
    let get = async |origin: &str| {
        let request = Request::get("/api/hw")
            .header("origin", origin)
            .body(Body::empty())
            .unwrap();
        app.clone().oneshot(request).await.unwrap()
    };
    for origin in [
        "http://localhost:5173",
        "http://127.0.0.1:7420",
        "http://[::1]:5173",
        "tauri://localhost",
    ] {
        let response = get(origin).await;
        assert_eq!(response.status(), StatusCode::OK, "{origin}");
        assert_eq!(response.headers()["access-control-allow-origin"], origin);
    }
    for origin in [
        "https://evil.example",
        "http://localhost.evil.example",
        "null",
    ] {
        assert_eq!(
            get(origin).await.status(),
            StatusCode::FORBIDDEN,
            "{origin}"
        );
    }

    let addr = serve(app.clone()).await;
    let mut request = format!("ws://{addr}/api/events")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("origin", HeaderValue::from_static("https://evil.example"));
    match tokio_tungstenite::connect_async(request).await {
        Err(tungstenite::Error::Http(r)) => assert_eq!(r.status(), StatusCode::FORBIDDEN),
        other => panic!("expected a rejected handshake, got {other:?}"),
    }
}

#[tokio::test]
async fn layouts_are_described_and_rendered() {
    let app = app();
    let get = async |id: &str| {
        let uri = format!("/api/viz/document?id={id}");
        let request = Request::get(uri).body(Body::empty()).unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await;
        let body: Value = serde_json::from_slice(&body.unwrap()).unwrap();
        (status, body)
    };
    let (status, info) = get("demo_soc").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(info["bounds_um"], json!([0.0, 0.0, 200.0, 200.0]));
    assert_eq!(info["layers"][1]["gds_layer"], 68);
    assert_eq!(get("missing.gds").await.0, StatusCode::NOT_FOUND);
    assert_eq!(get("../secret.gds").await.0, StatusCode::BAD_REQUEST);

    let mut frame = json!({
        "document_id": "demo_soc",
        "width_px": 40,
        "height_px": 30,
        "world_bounds_um": info["bounds_um"],
        "visible_layers": [],
        "show_overlays": true,
    });
    let request = Request::post("/api/viz/frame")
        .header("content-type", "application/json")
        .body(Body::from(frame.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.headers()["x-frame-width"], "40");
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await;
    assert_eq!(body.unwrap().len(), 40 * 30 * 4);

    frame["width_px"] = json!(1_000_000);
    let (status, _) = post_json(&app, "/api/viz/frame", frame).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await;
    let body = serde_json::from_slice(&bytes.unwrap()).unwrap_or_default();
    (status, body)
}

fn new_workspace(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("openhighway-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn projects_keep_their_run_history() {
    let root = new_workspace("server-projects");
    let app = app_in(
        root.clone(),
        [Arc::new(WaitingBackend(OrfsBackend::new())) as _],
    );

    let (_, templates) = call(&app, "GET", "/api/templates", None).await;
    let ids: Vec<&str> = templates
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "counter_sky130_orfs",
            "counter_sky130_librelane",
            "opamp_sky130_spice"
        ]
    );
    let create = json!({
        "template_id": "counter_sky130_orfs", "destination_dir": "chip", "project_name": "Chip"
    });
    let (status, opened) = post_json(&app, "/api/templates/create", create.clone()).await;
    assert_eq!(status, StatusCode::OK, "{opened}");
    assert_eq!(opened["path"], "chip/chip.ohw");
    assert_eq!(opened["runs"], json!([]));
    let (status, _) = post_json(&app, "/api/templates/create", create).await;
    assert_eq!(status, StatusCode::CONFLICT);

    // A finished run is in the history as soon as `run_finished` has been sent.
    let addr = serve(app.clone()).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/events"))
        .await
        .unwrap();
    let project = opened["project"].clone();
    let (_, started) = post_json(&app, "/api/flow/run", json!({ "project": project })).await;
    let run_id = started["run_id"].clone();
    post_json(&app, "/api/flow/cancel", json!({ "run_id": run_id })).await;
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), ws.next()).await;
        let message = message.expect("timed out").unwrap().unwrap();
        let event: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
        if event["event"] == "run_finished" {
            break;
        }
    }
    let id = project["id"].as_str().unwrap();
    let (_, runs) = call(&app, "GET", &format!("/api/runs/{id}"), None).await;
    assert_eq!(runs[0]["run_id"], run_id);

    let save = json!({ "path": "copy", "project": project });
    let (status, saved) = post_json(&app, "/api/project/save-as", save).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let mut save = json!({ "path": saved["path"], "project": project });
    save["project"]["name"] = json!("Renamed");
    let (_, saved) = post_json(&app, "/api/project/save", save).await;
    let open = json!({ "path": "copy.ohw" });
    let (_, reopened) = post_json(&app, "/api/project/open", open).await;
    assert_eq!(reopened["project"]["name"], "Renamed");
    assert_eq!(reopened["project"]["updated_at"], saved["updated_at"]);
    assert_eq!(reopened["runs"][0]["run_id"], run_id);
    let (_, recent) = call(&app, "GET", "/api/project/recent", None).await;
    assert_eq!(recent[0]["path"], "copy.ohw");
    assert_eq!(recent[1]["path"], "chip/chip.ohw");

    let def = ".openhighway-work/ID/results/sky130hd/counter/base/3_place.def".replace("ID", id);
    let text = "DESIGN counter ;\nUNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( 5000 4000 ) ;\n";
    let write = json!({ "path": def, "content": text, "create_dirs": true });
    call(&app, "PUT", "/api/files/write", Some(write)).await;
    let (_, found) = call(&app, "GET", &format!("/api/project/{id}/checkpoints"), None).await;
    assert_eq!(found[0]["node_id"], "place");
    assert_eq!(found[0]["def_path"], def);
    let (_, info) = call(&app, "GET", &format!("/api/viz/document?id={def}"), None).await;
    assert_eq!(info["bounds_um"], json!([0.0, 0.0, 5.0, 4.0]));

    let viewer = json!({ "viewer": "k_layout", "artifact_path": "copy.ohw" });
    let (status, _) = post_json(&app, "/api/viewer/open", viewer).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn files_are_managed_inside_the_workspace_only() {
    let root = new_workspace("server-files");
    let outside = new_workspace("server-outside");
    let app = app_in(root.clone(), []);

    let write = json!({ "path": "rtl/a.v", "content": "module a;" });
    let (status, _) = call(&app, "PUT", "/api/files/write", Some(write.clone())).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = post_json(&app, "/api/files/mkdir", json!({ "path": "rtl" })).await;
    assert_eq!(status, StatusCode::OK);
    let (_, written) = call(&app, "PUT", "/api/files/write", Some(write)).await;
    assert_eq!(written["size_bytes"], 9);
    let rename = json!({ "from": "rtl/a.v", "to": "rtl/b c.v" });
    let (_, entry) = post_json(&app, "/api/files/rename", rename).await;
    assert_eq!(entry["name"], "b c.v");
    let (_, read) = call(&app, "GET", "/api/files/read?path=rtl/b%20c.v", None).await;
    assert_eq!(read["content"], "module a;");
    let (_, tree) = call(&app, "GET", "/api/files/tree", None).await;
    assert_eq!(tree.as_array().unwrap().len(), 2);
    let (_, tree) = call(&app, "GET", "/api/files/tree?dir=rtl", None).await;
    assert_eq!(tree[0]["path"], "rtl/b c.v");
    let (status, _) = call(&app, "DELETE", "/api/files?path=rtl", None).await;
    assert_eq!(status, StatusCode::CONFLICT);

    // More than the default limit of the framework.
    let large = json!({ "path": "large.v", "content": "x".repeat(5_000_000) });
    let (status, _) = call(&app, "PUT", "/api/files/write", Some(large)).await;
    assert_eq!(status, StatusCode::OK);

    std::fs::write(outside.join("secret"), "x").unwrap();
    for path in ["../secret", "%2e%2e/secret", "/etc/passwd", "rtl/../../x"] {
        for (method, uri) in [("GET", "read"), ("GET", "tree"), ("DELETE", "")] {
            let uri = match uri {
                "" => format!("/api/files?path={path}&recursive=true"),
                name => format!("/api/files/{name}?path={path}&dir={path}"),
            };
            let (status, body) = call(&app, method, &uri, None).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {uri}: {body}");
        }
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        let (status, _) = call(&app, "GET", "/api/files/read?path=link/secret", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let write = json!({ "path": "link/new", "content": "x", "create_dirs": true });
        let (status, _) = call(&app, "PUT", "/api/files/write", Some(write)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!outside.join("new").exists());
    }

    let uri = "/api/files?path=rtl&recursive=true";
    let (_, deleted) = call(&app, "DELETE", uri, None).await;
    assert_eq!(deleted, json!({ "deleted": true }));
    assert!(!root.join("rtl").exists());
    std::fs::remove_dir_all(root).unwrap();
    std::fs::remove_dir_all(outside).unwrap();
}

#[tokio::test]
async fn the_doctor_reports_instead_of_failing() {
    let app = app_with(flow_backends());
    let request = json!({ "target": { "kind": "local" }, "backend_id": "nope" });
    let (status, _) = post_json(&app, "/api/doctor", request).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let request = json!({
        "target": { "kind": "docker", "image": "-invalid", "mounts": [] }, "backend_id": "orfs"
    });
    let (status, report) = post_json(&app, "/api/doctor", request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(report["target_kind"], "docker");
    assert_eq!(report["ready"], false);
    assert_eq!(report["checks"][0]["id"], "docker_daemon");
}
