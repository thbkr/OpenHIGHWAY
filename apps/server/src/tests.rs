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
    let hardware = probe_hardware(DevicePreference::ForceCpu);
    router(Arc::new(AppState {
        renderer: select_render_backend(&hardware),
        hardware,
        layouts: LayoutStore::new(std::env::temp_dir()),
        runs: RunManager::new(std::env::temp_dir(), backends),
    }))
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
