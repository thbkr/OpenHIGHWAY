use super::*;
use async_trait::async_trait;
use axum::body::Body;
use futures_util::StreamExt;
use openhighway_core::*;
use openhighway_executor::{ExecContext, NodeOutcome};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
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

#[tokio::test]
async fn a_used_port_is_a_clear_error() {
    let first = listen(([127, 0, 0, 1], 0).into()).await.unwrap();
    let addr = first.local_addr().unwrap();
    let message = listen(addr).await.unwrap_err();
    let expected = format!("port {} is already in use", addr.port());
    assert!(message.starts_with(&expected), "{message}");
    // The server has nothing at the root, so a browser would show an error there.
    let health = format!("http://{addr}/api/health answers");
    assert!(message.contains(&health), "{message}");
}

#[test]
fn the_server_has_a_help_and_a_version() {
    use clap::error::ErrorKind;
    for (option, kind) in [
        ("--help", ErrorKind::DisplayHelp),
        ("--version", ErrorKind::DisplayVersion),
        ("-V", ErrorKind::DisplayVersion),
        ("--port", ErrorKind::UnknownArgument),
    ] {
        let result = Cli::try_parse_from(["openhighway-server", option]);
        assert_eq!(result.err().unwrap().kind(), kind, "{option}");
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

#[tokio::test]
async fn requests_that_do_not_fit_are_answered_with_json() {
    let app = app();
    let send = async |request: Request| {
        let response = app.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        let length = parts.headers.get(header::CONTENT_LENGTH);
        assert!(length.is_none_or(|length| length == bytes.len().to_string().as_str()));
        assert_eq!(parts.headers[header::CONTENT_TYPE], "application/json");
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        (parts.status, body["error"].as_str().unwrap().to_string())
    };
    let post = |path: &str, kind: Option<&str>, body: &str| {
        let request = kind.into_iter().fold(Request::post(path), |request, kind| {
            request.header(header::CONTENT_TYPE, kind)
        });
        request.body(Body::from(body.to_string())).unwrap()
    };
    let json = Some("application/json");
    // One route of each kind of module.
    for path in [
        "/api/flow/run",
        "/api/digital/lec",
        "/api/analog/monte-carlo/start",
        "/api/ams/cosim",
    ] {
        let (status, error) = send(post(path, json, "{\"project\": {\"id\": 7}}")).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}");
        assert!(
            error.contains("invalid type: integer `7`"),
            "{path}: {error}"
        );
        let (status, error) = send(post(path, json, "{")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        assert!(error.contains("EOF"), "{path}: {error}");
        let (status, error) = send(post(path, None, "{}")).await;
        assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{path}");
        assert!(error.contains("application/json"), "{path}: {error}");
    }
    let request = Request::get("/api/analog/monte-carlo");
    let (status, error) = send(request.body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(error.contains("project_id"), "{error}");
}

#[tokio::test]
async fn the_power_of_a_simulation_is_served() {
    let root =
        std::env::temp_dir().join(format!("openhighway-server-power-{}", std::process::id()));
    let power = root.join(".openhighway-work/p1/power");
    std::fs::create_dir_all(&power).unwrap();
    let app = app_in(root.clone(), [Arc::new(OrfsBackend::new()) as _]);
    let get = async |path: &str| {
        let request = Request::get(path).body(Body::empty()).unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX);
        (status, body.await.unwrap())
    };
    let (path, result) = (
        "/api/digital/dynamic-power",
        "/api/digital/dynamic-power/p1",
    );
    assert_eq!(get(result).await, (StatusCode::OK, "null".into()));
    let kept = json!({
        "project_id": "p1", "engine": "opensta", "activity_path": "a.vcd", "format": "vcd",
        "scope": "tb/dut", "dynamic_power": { "total_mw": 1.5 }, "duration_ms": 10,
    });
    std::fs::write(power.join("dynamic_power.json"), kept.to_string()).unwrap();
    let (_, body) = get(result).await;
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["scope"], "tb/dut");

    let request = |file: &str| {
        let ir_drop = true;
        json!({ "project": project(), "activity_path": file, "run_dynamic_ir_drop": ir_drop })
    };
    for (file, expected) in [
        ("missing.vcd", StatusCode::NOT_FOUND),
        ("../outside.vcd", StatusCode::BAD_REQUEST),
    ] {
        let (status, reply) = post_json(&app, path, request(file)).await;
        assert_eq!(status, expected, "{reply}");
    }
    // Without a body, and with one that says nothing.
    let cancel = format!("{path}/cancel");
    let bare = Request::post(&cancel).body(Body::empty()).unwrap();
    let response = app.clone().oneshot(bare).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let (status, reply) = post_json(&app, &cancel, json!({})).await;
    assert_eq!(
        (status, reply),
        (StatusCode::OK, json!({ "cancelled": false }))
    );
    std::fs::remove_dir_all(root).unwrap();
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
        ("librelane", "signoff"),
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
            let (status, reply) = post_json(&app, "/api/flow/cancel", cancel).await;
            assert_eq!(status, StatusCode::ACCEPTED);
            assert_eq!(reply, json!({ "run_id": run_id, "cancelled": true }));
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
    // Someone may confirm the question whether to cancel a run after it has ended.
    let cancel = json!({ "run_id": run_id });
    let (status, reply) = post_json(&app, "/api/flow/cancel", cancel).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reply, json!({ "run_id": run_id, "cancelled": false }));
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

/// A view of the whole demo from above.
fn view_3d() -> Value {
    json!({
        "document_id": "demo_soc",
        "width_px": 40,
        "height_px": 30,
        "camera": {
            "target_um": [100.0, 100.0, 1.0], "yaw_deg": 45.0, "pitch_deg": 80.0, "distance_um": 400.0,
        },
    })
}

#[tokio::test]
async fn layouts_are_shown_in_three_dimensions() {
    let app = app();
    let (status, stack) = call(&app, "GET", "/api/viz/stack?id=demo_soc", None).await;
    assert_eq!(status, StatusCode::OK, "{stack}");
    assert_eq!(stack["document_id"], "demo_soc");
    assert_eq!(stack["pdk"], "sky130");
    assert_eq!(stack["stack_source"], "pdk_builtin");
    let layers = stack["layers"].as_array().unwrap();
    assert_eq!(layers.last().unwrap()["name"], "met3");
    assert_eq!(layers.last().unwrap()["z_max_um"], 3.64);
    let (status, _) = call(&app, "GET", "/api/viz/stack?id=missing.gds", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&app, "GET", "/api/viz/stack", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let draw = async |path: &str, req: &Value| {
        let request = Request::post(path)
            .header("content-type", "application/json")
            .body(Body::from(req.to_string()))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers().clone();
        assert_eq!(headers["x-frame-width"], "40");
        assert_eq!(headers["x-frame-height"], "30");
        assert_eq!(headers["x-render-backend"], "rayon-cpu");
        // All boxes of the layout and the silicon.
        assert_eq!(headers["x-rendered-primitives"], "422");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await;
        (headers["content-type"].clone(), body.unwrap())
    };
    let mut req = view_3d();
    let (content_type, rgba) = draw("/api/viz/render3d", &req).await;
    assert_eq!(content_type, "application/octet-stream");
    assert_eq!(rgba.len(), 40 * 30 * 4);
    assert!(rgba.chunks(4).any(|pixel| pixel != &rgba[..4]));
    let (content_type, picture) = draw("/api/viz/render3d/png", &req).await;
    assert_eq!(content_type, "image/png");
    assert!(picture.starts_with(b"\x89PNG\r\n"));

    for path in ["/api/viz/render3d", "/api/viz/render3d/png"] {
        for (key, value, expected) in [
            ("width_px", json!(1_000_000), StatusCode::BAD_REQUEST),
            (
                "roi_bounds_um",
                json!([1, 1, 1, 1]),
                StatusCode::BAD_REQUEST,
            ),
            ("document_id", json!("missing.gds"), StatusCode::NOT_FOUND),
        ] {
            let mut req = req.clone();
            req[key] = value;
            let (status, reply) = post_json(&app, path, req).await;
            assert_eq!(status, expected, "{path} {key}: {reply}");
            assert!(reply["error"].is_string(), "{reply}");
        }
    }

    // --- Click
    req["roi_bounds_um"] = json!([0.0, 0.0, 200.0, 200.0]);
    let pick =
        |x: f64, y: f64, viewport: &Value| json!({ "viewport": viewport, "x_px": x, "y_px": y });
    let (status, reply) = post_json(&app, "/api/viz/pick3d", pick(20.0, 15.0, &req)).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(
        (&reply["document_id"], &reply["x_px"]),
        (&json!("demo_soc"), &json!(20.0))
    );
    let hit = &reply["hit"];
    assert!(
        hit["kind"].is_string() && hit["hit_point_um"].is_array(),
        "{reply}"
    );
    let (status, reply) = post_json(&app, "/api/viz/pick3d", pick(0.5, 0.5, &req)).await;
    assert_eq!(
        (status, reply.get("hit")),
        (StatusCode::OK, None),
        "{reply}"
    );
    req["document_id"] = json!("missing.gds");
    let (status, _) = post_json(&app, "/api/viz/pick3d", pick(1.0, 1.0, &req)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // --- Via pillars
    let of = |id: &str| json!({ "document_id": id, "max_pillars": 5 });
    let (status, reply) = post_json(&app, "/api/viz/via-pillars", of("demo_soc")).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["pillars"], json!([]));
    assert!(
        reply["warnings"][0]
            .as_str()
            .unwrap()
            .contains("no via layers"),
        "{reply}"
    );
    let (status, _) = post_json(&app, "/api/viz/via-pillars", of("missing.gds")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// A click on a cell of a placed design tells which one it is.
#[tokio::test]
async fn a_click_in_three_dimensions_finds_the_instance() {
    let root = std::env::temp_dir().join(format!("openhighway-server-v110-{}", std::process::id()));
    let results = ".openhighway-work/p1/results/sky130hd/top/base";
    std::fs::create_dir_all(root.join(results)).unwrap();
    let layout = format!("{results}/3_place.def");
    let text = "VERSION 5.8 ;\nDESIGN top ;\nUNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( 10000 10000 ) ;\n\
        COMPONENTS 1 ;\n- u1 inv + PLACED ( 3000 3000 ) N ;\nEND COMPONENTS\n\
        NETS 1 ;\n- n1 ( u1 A ) + USE SIGNAL ;\nEND NETS\nEND DESIGN\n";
    std::fs::write(root.join(&layout), text).unwrap();
    let cells = "MACRO inv\n  SIZE 4 BY 4 ;\nEND inv\n";
    std::fs::write(root.join(format!("{layout}.cells")), cells).unwrap();
    let app = app_in(root.clone(), []);
    let mut viewport = view_3d();
    viewport["document_id"] = json!(layout);
    viewport["camera"]["target_um"] = json!([5.0, 5.0, 0.0]);
    viewport["camera"]["distance_um"] = json!(20.0);
    let pick = json!({ "viewport": viewport, "x_px": 20.0, "y_px": 15.0, "project_id": "p1" });
    let (status, reply) = post_json(&app, "/api/viz/pick3d", pick).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let hit = &reply["hit"];
    assert_eq!(hit["instance_name"], "u1", "{reply}");
    assert_eq!(hit["cell_type"], "inv");
    assert_eq!(hit["nets"], json!(["n1"]));
    std::fs::remove_dir_all(root).unwrap();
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

/// Same fields as in the UI.
#[tokio::test]
async fn viewers_accept_what_they_should_show() {
    let root = new_workspace("server-viewers");
    let app = app_in(root.clone(), []);
    let open = async |more: Value| {
        let mut body = json!({ "viewer": "vs_code", "artifact_path": "../secret.v" });
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let (status, answer) = post_json(&app, "/api/viewer/open", body).await;
        (status, answer["error"].as_str().unwrap().to_string())
    };
    for options in [
        json!({}),
        json!({ "line": 7 }),
        json!({ "pdk": "sky130A", "cell_name": "ota", "line": 7 }),
        json!({ "pdk": null, "cell_name": null, "line": null }),
    ] {
        let (status, error) = open(options).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(error.contains("../secret.v"), "{error}");
    }
    // They are not just ignored.
    for options in [
        json!({ "line": "seven" }),
        json!({ "line": -1 }),
        json!({ "pdk": 1 }),
        json!({ "cell_name": 1 }),
    ] {
        let (status, error) = open(options).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{error}");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn changes_of_files_are_streamed_over_the_websocket() {
    let root = new_workspace("server-watch");
    for directory in [".git", "rtl", ".openhighway-work/p1/logs"] {
        std::fs::create_dir_all(root.join(directory)).unwrap();
    }
    let hardware = probe_hardware(DevicePreference::ForceCpu);
    let state = Arc::new(AppState::new(hardware, root.clone(), []));
    state.runs.watch_workspace();
    let addr = serve(router(Arc::clone(&state))).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/events"))
        .await
        .unwrap();
    let mut next = async |wait| {
        let message = tokio::time::timeout(Duration::from_millis(wait), ws.next()).await;
        let message = message.ok()?.unwrap().unwrap();
        let event: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
        Some(event)
    };
    let save = |path: &str| std::fs::write(root.join(path), "x").unwrap();
    // It takes a moment until everything is watched.
    for _ in 0..50 {
        save("begin.v");
        if next(400).await.is_some() {
            break;
        }
    }
    let mut fastest = Duration::MAX;
    for _ in 0..5 {
        save(".git/index");
        save(".openhighway-work/p1/logs/1_synth.log");
        assert_eq!(next(400).await, None);
        let start = std::time::Instant::now();
        save("rtl/top.sv");
        let event = next(20_000).await.unwrap();
        fastest = fastest.min(start.elapsed());
        assert_eq!(event["event"], "workspace_files_changed");
        assert_eq!(event["paths"], json!(["rtl/top.sv"]));
        assert!(event["timestamp"].as_str().unwrap().contains('T'));
    }
    // The computer may be busy, but not every time.
    assert!(fastest < Duration::from_millis(200), "{fastest:?}");

    state.runs.shutdown().await;
    save("rtl/top.sv");
    assert_eq!(next(600).await, None);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn changes_of_a_project_file_by_others_are_a_conflict() {
    let root = new_workspace("server-conflicts");
    let app = app_in(root.clone(), []);
    let create = json!({
        "template_id": "counter_sky130_orfs", "destination_dir": "", "project_name": "Chip"
    });
    let (_, created) = post_json(&app, "/api/templates/create", create).await;
    let (_, opened) = post_json(&app, "/api/project/open", json!({ "path": "chip.ohw" })).await;
    let hash = opened["file_hash"].clone();
    assert_eq!(hash.as_str().unwrap().len(), 64);
    assert_eq!(created["file_hash"], hash);
    let save = async |name: &str, key: &str, hash: &Value| {
        let mut body = json!({ "path": "chip.ohw", "project": opened["project"] });
        body["project"]["name"] = json!(name);
        if !key.is_empty() {
            body[key] = hash.clone();
        }
        post_json(&app, "/api/project/save", body).await
    };
    let file = root.join("chip.ohw");
    let read = || std::fs::read_to_string(&file).unwrap();

    let (status, first) = save("First", "expected_file_hash", &hash).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let (status, second) = save("Second", "expectedFileHash", &first["file_hash"]).await;
    assert_eq!(status, StatusCode::OK, "{second}");

    let theirs = read().replace("Second", "Theirs");
    std::fs::write(&file, &theirs).unwrap();
    for key in ["expected_file_hash", "expectedFileHash"] {
        let (status, body) = save("Mine", key, &second["file_hash"]).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let error = "conflict: PROJECT_CONFLICT: project file changed on disk since it was loaded";
        assert_eq!(body, json!({ "error": error }));
        assert_eq!(read(), theirs);
    }
    // Not a hash at all, which must not count as none.
    let (status, _) = save("Mine", "expected_file_hash", &json!(1)).await;
    assert!(status.is_client_error());
    assert_eq!(read(), theirs);

    for key in ["", "expected_file_hash"] {
        let (status, forced) = save("Mine", key, &Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{forced}");
        assert!(read().contains("\"Mine\""));
        let (_, opened) = post_json(&app, "/api/project/open", json!({ "path": "chip.ohw" })).await;
        assert_eq!(opened["file_hash"], forced["file_hash"]);
        std::fs::write(&file, &theirs).unwrap();
    }

    std::fs::remove_file(&file).unwrap();
    let (status, _) = save("Mine", "expected_file_hash", &second["file_hash"]).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(!file.exists());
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

/// The server may have been started anywhere.
#[cfg(unix)]
#[tokio::test]
async fn the_doctor_only_uses_the_workspace_with_a_project() {
    let root = new_workspace("server-doctor");
    let app = app_in(root.clone(), flow_backends());
    let work = root.join(".openhighway-work");
    let request = json!({ "target": { "kind": "local" }, "backend_id": "spice" });
    let (status, report) = post_json(&app, "/api/doctor", request.clone()).await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert!(!work.exists());

    let saved = json!({ "path": "a.ohw", "project": project() });
    let (status, saved) = post_json(&app, "/api/project/save-as", saved).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    post_json(&app, "/api/doctor", request).await;
    assert!(work.is_dir());
    std::fs::remove_dir_all(root).unwrap();
}

/// Same shapes as in `protocol.ts`.
#[tokio::test]
async fn waveforms_are_listed_described_and_queried() {
    let root = new_workspace("server-waveforms");
    let app = app_in(root.clone(), flow_backends());
    let work = root.join(".openhighway-work/p1/sim");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(
        work.join("waves.vcd"),
        "$timescale 1ns $end\n$scope module tb $end\n$var wire 1 ! clk $end\n$upscope $end\n\
         $enddefinitions $end\n#0\n0!\n#5\n1!\n#10\n0!\n",
    )
    .unwrap();

    let (status, listed) = call(&app, "GET", "/api/waveforms/p1", None).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["format"], "vcd");
    let id = listed[0]["path"].as_str().unwrap();
    assert_eq!(id, ".openhighway-work/p1/sim/waves.vcd");

    for (id, signals) in [(id, 1), ("demo_waveform", 6)] {
        let uri = format!("/api/waveform/info?id={id}");
        let (status, info) = call(&app, "GET", &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{info}");
        assert_eq!(info["document_id"], id);
        assert_eq!(info["signals"].as_array().unwrap().len(), signals);
    }
    let query = json!({
        "document_id": id, "signal_ids": ["tb.clk"], "x_range": [0.0, 10.0],
        "max_buckets": 100,
    });
    let (status, reply) = post_json(&app, "/api/waveform/query", query).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let series = &reply["series"][0];
    assert_eq!(series["signal_id"], "tb.clk");
    assert_eq!(series["transitions"].as_array().unwrap().len(), 3);

    for (id, expected) in [
        ("none.vcd", 404),
        ("../secret.vcd", 400),
        ("notes.txt", 400),
    ] {
        let uri = format!("/api/waveform/info?id={id}");
        let (status, reply) = call(&app, "GET", &uri, None).await;
        assert_eq!(status.as_u16(), expected, "{id}: {reply}");
        assert!(reply["error"].is_string());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("/etc", root.join("outside")).unwrap();
        let uri = "/api/waveform/info?id=outside/passwd.vcd";
        let (status, reply) = call(&app, "GET", uri, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn sweeps_are_streamed_and_listed() {
    let root = new_workspace("server-sweeps");
    let app = app_in(
        root.clone(),
        [Arc::new(WaitingBackend(OrfsBackend::new())) as _],
    );
    let addr = serve(app.clone()).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/events"))
        .await
        .unwrap();
    let mut request = json!({
        "project": project(), "name": "Clock",
        "axes": [{ "key": "clock_period_ns", "label": "Clock", "values": [5, 6, 7] }],
        "max_parallel": 1, "target_node_id": "synth",
    });
    let (status, started) = post_json(&app, "/api/sweep/run", request.clone()).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    let cancel = json!({ "sweep_id": started["sweep_id"] });
    let (status, _) = post_json(&app, "/api/sweep/run", request.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT);

    let sweep = loop {
        let message = tokio::time::timeout(Duration::from_secs(10), ws.next());
        let message = message.await.expect("timed out").unwrap().unwrap();
        let event: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
        assert_eq!(event["event"], "sweep_updated");
        let sweep = event["sweep"].clone();
        if sweep["completed"] == true {
            break sweep;
        }
        if sweep["points"][0]["status"] == "running" {
            let (status, reply) = post_json(&app, "/api/sweep/cancel", cancel.clone()).await;
            assert_eq!(status, StatusCode::ACCEPTED);
            assert_eq!(reply, json!({ "cancelled": true }));
        }
    };
    assert_eq!(sweep["cancelled"], true);
    assert_eq!(sweep["points"][2]["status"], "cancelled");
    let (_, listed) = call(&app, "GET", "/api/sweeps/p1", None).await;
    assert_eq!(listed, json!([sweep]));

    let (status, _) = post_json(&app, "/api/sweep/cancel", cancel).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    request["axes"] = json!([]);
    let (status, reply) = post_json(&app, "/api/sweep/run", request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn simulations_and_diagnostics_answer_in_the_agreed_form() {
    let root = new_workspace("server-analysis");
    let app = app_in(root.clone(), flow_backends());
    std::fs::write(root.join("counter.v"), "module counter; endmodule").unwrap();
    let mut sim = json!({
        "project": project(), "testbench_file": "tb.v", "top_module": null,
        "simulator": "iverilog",
    });
    let (status, _) = post_json(&app, "/api/sim/rtl", sim.clone()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    std::fs::write(
        root.join("tb.v"),
        "module tb; reg a = 0; initial #1 a = 1; endmodule",
    )
    .unwrap();
    sim["plusargs"] = json!(["+A; reboot"]);
    sim["testbench_file"] = json!("tb.v");
    let (status, reply) = post_json(&app, "/api/sim/rtl", sim.clone()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    sim["plusargs"] = json!(["+DUMP_VCD"]);
    // Succeeds only where Icarus Verilog is installed. The answer has the same form anyway.
    let (status, reply) = post_json(&app, "/api/sim/rtl", sim).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["simulator_used"], "iverilog");
    if reply["succeeded"] == true {
        let uri = format!(
            "/api/waveform/info?id={}",
            reply["waveform_path"].as_str().unwrap()
        );
        let (_, info) = call(&app, "GET", &uri, None).await;
        assert_eq!(info["signals"][0]["id"], "tb.a", "{info}");
    } else {
        assert!(reply["error"].is_string());
    }

    let request = json!({
        "project": project(), "metrics": null, "failed_node_id": "synth",
        "logs": [{
            "seq": 1, "timestamp": "2026-01-01T00:00:00Z", "node_id": "synth",
            "severity": "stderr", "text": "counter.v:3: ERROR: syntax error",
        }],
    });
    let (status, reply) = post_json(&app, "/api/diagnostics/analyze", request).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let diagnostic = &reply["diagnostics"][0];
    assert_eq!(diagnostic["rule_id"], "rtl.syntax_or_port_error");
    assert_eq!(
        diagnostic["quick_fixes"][0]["action"],
        json!({ "kind": "open_file", "path": "counter.v", "line": 3 })
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn rtl_is_scanned_imported_and_checked() {
    let root = new_workspace("server-rtl");
    let app = app_in(root.clone(), []);
    let post = |path: &'static str, body: Value| {
        let app = app.clone();
        async move { post_json(&app, path, body).await }
    };
    let counter = "module counter(input clk, output reg [3:0] q); endmodule";
    std::fs::create_dir_all(root.join("ip")).unwrap();
    std::fs::write(root.join("ip/counter.v"), counter).unwrap();
    std::fs::write(root.join("ip/files.f"), "+define+A=1\ncounter.v").unwrap();
    std::fs::write(root.join("tb_counter.v"), "module tb_counter; endmodule").unwrap();

    let import = json!({ "source_paths": ["ip/counter.v"], "target_dir": "rtl" });
    let (status, imported) = post("/api/files/import", import).await;
    assert_eq!(status, StatusCode::OK);
    let expected = json!({ "imported_paths": ["rtl/counter.v"], "skipped": [] });
    assert_eq!(imported, expected);
    let outside = json!({ "source_paths": ["/etc/hostname"], "target_dir": "rtl" });
    let (status, _) = post("/api/files/import", outside).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, scanned) = post("/api/rtl/scan", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(scanned["suggested_top_module"], "counter");
    assert_eq!(scanned["suggested_clock_port"], "clk");
    assert_eq!(scanned["estimated_io_pins"], 5);
    assert_eq!(scanned["testbench_files"], json!(["tb_counter.v"]));

    let (_, list) = post("/api/rtl/import-filelist", json!({ "path": "ip/files.f" })).await;
    assert_eq!(list["source_files"], json!(["ip/counter.v"]));
    assert_eq!(list["defines"], json!(["A=1"]));
    let (status, _) = post("/api/rtl/import-filelist", json!({ "path": "../x.f" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let mut project = project();
    let check = |project: &Value| post("/api/project/preflight", json!({ "project": project }));
    let (status, checked) = check(&project).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(checked["ready"], false);
    assert_eq!(checked["issues"][0]["code"], "missing_source");
    assert_eq!(checked["issues"][0]["severity"], "error");
    project["source_files"] = json!(["rtl/counter.v"]);
    let (_, checked) = check(&project).await;
    assert_eq!(checked, json!({ "issues": [], "ready": true }), "{checked}");

    let fingerprints = async |project: &Value| {
        let body = json!({ "project": project });
        let (status, answer) = post("/api/project/fingerprint", body).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        answer
    };
    let fingerprint = async || {
        let answer = fingerprints(&project).await;
        let of = |name: &str| answer[name].as_str().unwrap_or_default().to_string();
        let sources = of("sources_fingerprint");
        let proofs = ["synth", "pnr"].map(|stage| of(&format!("lec_post_{stage}_fingerprint")));
        assert_eq!(answer.as_object().unwrap().len(), 4, "{answer}");
        let [synth, pnr] = proofs;
        let all = [sources, synth, pnr, of("dynamic_power_fingerprint")];
        // They all depend on the RTL, and are never mistaken for each other.
        assert!(all.iter().all(|fingerprint| fingerprint.len() == 64));
        assert_eq!(BTreeSet::from_iter(&all).len(), 4, "{answer}");
        all
    };
    let before = fingerprint().await;
    assert_eq!((before[0].len(), fingerprint().await), (64, before.clone()));
    let source = std::fs::read_to_string(root.join("rtl/counter.v")).unwrap();
    std::fs::write(root.join("rtl/counter.v"), format!("{source}\n// edited")).unwrap();
    let edited = fingerprint().await;
    assert!((0..4).all(|i| edited[i] != before[i]), "{edited:?}");
    std::fs::write(root.join("rtl/counter.v"), source).unwrap();
    assert_eq!(fingerprint().await, before);
    // Co-simulations have a fingerprint of their own, and do not make a layout outdated.
    let mut mixed = project.clone();
    mixed["cosim_setup"] = json!({ "analog_netlist": "tb.spice", "digital_sources": [] });
    let answer = fingerprints(&mixed).await;
    assert_eq!(answer["sources_fingerprint"], before[0]);
    assert_eq!(answer["cosim_fingerprint"].as_str().unwrap().len(), 64);

    for (path, expected) in [("none.v", 404), ("../", 400), ("/etc", 400)] {
        let (status, _) = post("/api/files/reveal", json!({ "path": path })).await;
        assert_eq!(status.as_u16(), expected, "{path}");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn results_are_reported_and_cleaned() {
    let root = new_workspace("server-clean");
    let app = app_in(
        root.clone(),
        [Arc::new(WaitingBackend(OrfsBackend::new())) as _],
    );
    let (status, report) = call(&app, "GET", "/api/project/p1/report", None).await;
    assert_eq!(status, StatusCode::OK);
    let empty = json!({
        "project_id": "p1", "backend_id": "", "stage": null, "power": null,
        "critical_paths": [], "hierarchy_area": [],
        "sta_corners": [], "ir_drop": [],
    });
    assert_eq!(report, empty);

    let work = root.join(".openhighway-work/p1");
    let mut kept = empty.clone();
    kept["stage"] = json!("synth");
    std::fs::create_dir_all(work.join("runs/run-1")).unwrap();
    std::fs::write(work.join("runs/run-1/report.json"), kept.to_string()).unwrap();
    for (query, expected) in [
        ("run_id=run-1", &kept),
        ("runId=run-1", &kept),
        ("run_id=run-2", &empty),
        ("run_id=", &empty),
    ] {
        let uri = format!("/api/project/p1/report?{query}");
        let (status, report) = call(&app, "GET", &uri, None).await;
        assert_eq!((status, &report), (StatusCode::OK, expected), "{query}");
    }
    let uri = "/api/project/p1/report?run_id=../run-1";
    assert_eq!(
        call(&app, "GET", uri, None).await.0,
        StatusCode::BAD_REQUEST
    );
    std::fs::write(work.join("config.mk"), "12345").unwrap();
    std::fs::write(work.join("runs.json"), "[]").unwrap();
    let (status, run) = post_json(&app, "/api/flow/run", json!({ "project": project() })).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{run}");
    let clean = "/api/project/p1/clean";
    let (status, _) = call(&app, "POST", clean, None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(work.join("config.mk").exists());

    post_json(&app, "/api/flow/cancel", run).await;
    let mut cleaned = call(&app, "POST", clean, None).await;
    for _ in 0..500 {
        if cleaned.0 != StatusCode::CONFLICT {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        cleaned = call(&app, "POST", clean, None).await;
    }
    assert_eq!(cleaned.0, StatusCode::OK);
    assert_eq!(cleaned.1["cleaned"], true);
    assert!(cleaned.1["removed_bytes"].as_u64() >= Some(5));
    assert!(work.join("runs.json").exists() && !work.join("config.mk").exists());

    let uri = format!("{clean}?keep_history=false");
    let (status, _) = call(&app, "POST", &uri, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!work.exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn a_project_is_created_and_inspected() {
    let root = new_workspace("server-create");
    let app = app_in(
        root.clone(),
        [Arc::new(WaitingBackend(OrfsBackend::new())) as _],
    );
    std::fs::create_dir_all(root.join("ip")).unwrap();
    let counter = "module counter(input clk, output [3:0] q); endmodule";
    std::fs::write(root.join("ip/counter.v"), counter).unwrap();
    let bench = "module tb; reg clk; counter dut(.clk(clk)); endmodule";
    std::fs::write(root.join("ip/tb.v"), bench).unwrap();

    let mut request = json!({
        "name": "My Counter", "destination_dir": "projects/one", "domain": "digital",
        "backend_id": "orfs", "pdk": "sky130hd", "import_paths": ["ip"],
    });
    let create = "/api/project/create";
    let (status, opened) = post_json(&app, create, request.clone()).await;
    assert_eq!(status, StatusCode::OK, "{opened}");
    let project = &opened["project"];
    let source = "projects/one/sources/rtl/counter.v";
    assert_eq!(project["source_files"], json!([source]));
    assert!(root.join(source).exists());
    let open = json!({ "path": opened["path"] });
    let (_, reopened) = post_json(&app, "/api/project/open", open).await;
    assert_eq!(opened["file_hash"].as_str().unwrap().len(), 64);
    assert_eq!(opened["file_hash"], reopened["file_hash"]);
    let (status, _) = post_json(&app, create, request.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    for (field, value, expected) in [
        ("backend_id", "none", 404),
        ("destination_dir", "../elsewhere", 400),
    ] {
        let mut wrong = request.clone();
        wrong["name"] = json!("other");
        wrong[field] = json!(value);
        let (status, reply) = post_json(&app, create, wrong).await;
        assert_eq!(status.as_u16(), expected, "{reply}");
    }
    request["name"] = json!("other");
    request["import_paths"] = json!(["none"]);
    let (status, _) = post_json(&app, create, request).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let inspect = json!({ "project": project });
    let (status, inspected) = post_json(&app, "/api/sim/inspect", inspect).await;
    assert_eq!(status, StatusCode::OK, "{inspected}");
    let bench = &inspected["testbenches"][0];
    assert_eq!(bench["target_dut"], "counter");
    assert_eq!(bench["recommended_sources"], json!([source]));
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn logs_netlists_and_databases_are_served() {
    let root = new_workspace("server-netlist");
    let app = app_in(
        root.clone(),
        [Arc::new(WaitingBackend(OrfsBackend::new())) as _],
    );
    let (status, logs) = call(&app, "GET", "/api/runs/p1/run-1/logs", None).await;
    assert_eq!((status, logs), (StatusCode::OK, json!([])));
    let line = json!({
        "seq": 1, "timestamp": "2026-01-01T00:00:00Z", "node_id": "synth",
        "severity": "stdout", "text": "hello",
    });
    std::fs::create_dir_all(root.join("logs")).unwrap();
    std::fs::write(root.join("logs/run-1.jsonl"), format!("{line}\n")).unwrap();
    let (_, logs) = call(&app, "GET", "/api/runs/p1/run-1/logs", None).await;
    assert_eq!(logs, json!([line]));
    let (status, _) = call(&app, "GET", "/api/runs/p1/..%2Frun-1/logs", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, netlist) = call(&app, "GET", "/api/project/p1/netlist", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(netlist["total_instances"], 0);
    assert_eq!(netlist["cell_types"], json!([]));

    std::fs::write(root.join("1_synth.odb"), "").unwrap();
    for (path, expected) in [("1_synth.odb", 400), ("none.odb", 404), ("../a.odb", 400)] {
        let request = json!({ "project": project(), "odb_path": path });
        let (status, reply) = post_json(&app, "/api/viz/extract-odb", request).await;
        assert_eq!(status.as_u16(), expected, "{path}: {reply}");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn edges_lint_lvs_and_cancellation_are_served() {
    let root = new_workspace("server-verify");
    let app = app_in(
        root.clone(),
        [Arc::new(WaitingBackend(OrfsBackend::new())) as _],
    );
    for path in ["/api/sim/cancel/p1", "/api/signoff/lvs/cancel/p1"] {
        let (status, reply) = call(&app, "POST", path, None).await;
        assert_eq!(
            (status, reply),
            (StatusCode::OK, json!({ "cancelled": false }))
        );
    }

    let vcd = "$timescale 1ns $end\n$scope module tb $end\n$var wire 1 ! clk $end\n\
               $upscope $end\n$enddefinitions $end\n#0\n0!\n#5\n1!\n#90\n0!\n#100\n";
    std::fs::write(root.join("a.vcd"), vcd).unwrap();
    let (_, info) = call(&app, "GET", "/api/waveform/info?id=a.vcd", None).await;
    let signal = &info["signals"][0]["id"];
    let edge = |signal: &Value, from: f64, direction: &str| {
        json!({
            "document_id": "a.vcd", "signal_id": signal, "from_x": from, "direction": direction,
        })
    };
    let uri = "/api/waves/edge";
    for (from, direction, expected) in [
        (
            5.0,
            "next",
            json!({ "found": true, "x": 90.0, "value": "0" }),
        ),
        (
            90.0,
            "prev",
            json!({ "found": true, "x": 5.0, "value": "1" }),
        ),
        (
            90.0,
            "next",
            json!({ "found": false, "x": null, "value": null }),
        ),
    ] {
        let (status, found) = post_json(&app, uri, edge(signal, from, direction)).await;
        assert_eq!((status, found), (StatusCode::OK, expected));
    }
    let (status, _) = post_json(&app, uri, edge(&json!("none"), 0.0, "next")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    for (path, expected) in [("../a.sv", 400), ("none.sv", 404)] {
        let request = json!({ "project": project(), "files": [path] });
        let (status, reply) = post_json(&app, "/api/rtl/lint", request).await;
        assert_eq!(status.as_u16(), expected, "{path}: {reply}");
    }

    let lvs = "/api/signoff/lvs";
    let mut request = json!({ "project": project() });
    request["project"]["pdk"] = json!("asap7");
    let (status, result) = post_json(&app, lvs, request.clone()).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(
        (&result["supported"], &result["passed"]),
        (&json!(false), &json!(false))
    );
    request["project"]["pdk"] = json!("sky130hd");
    for (path, expected) in [("../a.gds", 400), ("none.gds", 404)] {
        request["gds_path"] = json!(path);
        let (status, reply) = post_json(&app, lvs, request.clone()).await;
        assert_eq!(status.as_u16(), expected, "{path}: {reply}");
    }
    // The latest comparison, which is there after a restart.
    let none = call(&app, "GET", "/api/signoff/lvs/p1", None).await;
    assert_eq!(none, (StatusCode::OK, Value::Null));
    let mut saved = json!({
        "supported": true, "passed": false, "pdk_mapped": "sky130A", "error_count": 1,
        "matched_nets": 5, "matched_devices": 7, "report_path": "outputs/p1/lvs.rpt",
        "mismatches": [{ "kind": "net", "summary": "a: 2 != 3" }], "duration_ms": 1,
        "detail": "1 difference",
    });
    let work = root.join(".openhighway-work/p1");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("lvs_result.json"), saved.to_string()).unwrap();
    // The report was deleted.
    saved["report_path"] = Value::Null;
    let latest = call(&app, "GET", "/api/signoff/lvs/p1", None).await;
    assert_eq!(latest, (StatusCode::OK, saved));
    let other = call(&app, "GET", "/api/signoff/lvs/p2", None).await;
    assert_eq!(other, (StatusCode::OK, Value::Null));
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn floorplans_constraints_scans_and_viewers_are_served() {
    let root = new_workspace("server-floorplan");
    let app = app_in(
        root.clone(),
        [Arc::new(WaitingBackend(OrfsBackend::new())) as _],
    );
    let lef = "MACRO ram\n  CLASS BLOCK ;\n  SIZE 100 BY 50 ;\n  PIN clk\n    DIRECTION INPUT ;\n    \
               PORT\n      LAYER met3 ;\n      RECT 0 10 1 11 ;\n    END\n  END clk\nEND ram\n";
    let rtl = "module counter(input clk, input spi_clk, output [3:0] q);\nendmodule\n";
    for (file, text) in [("ram.lef", lef), ("ram.gds", ""), ("counter.v", rtl)] {
        std::fs::write(root.join(file), text).unwrap();
    }

    let uri = "/api/floorplan/inspect-lef";
    let (status, info) = post_json(&app, uri, json!({ "lef_path": "ram.lef" })).await;
    assert_eq!(status, StatusCode::OK, "{info}");
    assert_eq!(info["macro_name"], "ram");
    assert_eq!(
        (&info["width_um"], &info["height_um"]),
        (&json!(100.0), &json!(50.0))
    );
    assert_eq!(info["pins"][0]["bounds_um"], json!([0.0, 10.0, 1.0, 11.0]));
    for (path, expected) in [("../ram.lef", 400), ("none.lef", 404), ("counter.v", 400)] {
        let (status, reply) = post_json(&app, uri, json!({ "lef_path": path })).await;
        assert_eq!(status.as_u16(), expected, "{path}: {reply}");
    }

    let mut project = project();
    project["macros"] = json!([{ "name": "ram", "lef_path": "ram.lef", "gds_path": "ram.gds" }]);
    project["floorplan"] = json!({
        "die_area_um": [0, 0, 300, 200],
        "macro_placements": [
            { "instance_name": "u_ram", "macro_name": "ram", "x_um": 20, "y_um": 20 },
            { "instance_name": "u_rom", "macro_name": "ram", "x_um": 250, "y_um": 20 },
        ],
    });
    let uri = "/api/floorplan/validate";
    let (status, checked) = post_json(&app, uri, json!({ "project": project })).await;
    assert_eq!(status, StatusCode::OK, "{checked}");
    assert_eq!(checked["valid"], json!(false));
    let issue = &checked["issues"][0];
    assert_eq!(issue["code"], "macro_out_of_bounds", "{checked}");
    assert_eq!(issue["instance_name"], "u_rom");
    assert_eq!(checked["macro_area_um2"], 10000.0);

    let uri = "/api/rtl/generate-sdc";
    let (status, sdc) = post_json(&app, uri, json!({ "project": project })).await;
    assert_eq!(status, StatusCode::OK, "{sdc}");
    let path = format!(
        "constraints/{}_counter.sdc",
        project["id"].as_str().unwrap()
    );
    assert_eq!(sdc["path"], json!(path));
    assert_eq!(sdc["clock_ports"], json!(["clk", "spi_clk"]));
    let written = std::fs::read_to_string(root.join(path)).unwrap();
    assert_eq!(sdc["content"], written);
    let request = json!({ "project": project, "output_path": "../counter.sdc" });
    let (status, _) = post_json(&app, uri, request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // With or without a compiler on this computer.
    let uri = "/api/rtl/deep-scan";
    let (status, scan) = post_json(&app, uri, json!({ "project": project })).await;
    assert_eq!(status, StatusCode::OK, "{scan}");
    assert_eq!(scan["report"]["estimated_io_pins"], 6);
    assert_eq!(scan["report"]["detected_clocks"], json!(["clk", "spi_clk"]));
    let is_estimate = scan["engine"] == "rust_fallback";
    assert_eq!(is_estimate, scan["warnings"] != json!([]), "{scan}");
    project["source_files"] = json!(["none.v"]);
    let (status, _) = post_json(&app, uri, json!({ "project": project })).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, viewers) = call(&app, "GET", "/api/viewers/status", None).await;
    assert_eq!(status, StatusCode::OK);
    let names = viewers.as_array().unwrap().iter().map(|v| &v["viewer"]);
    let expected = [
        "open_road_gui",
        "k_layout",
        "surfer",
        "xschem",
        "magic",
        "vs_code",
    ];
    assert!(names.eq(expected.iter()), "{viewers}");
    std::fs::remove_dir_all(root).unwrap();
}

/// Same shapes as in `protocol.ts`.
#[tokio::test]
async fn analog_results_are_served() {
    let root = new_workspace("server-analog");
    let app = app_in(root.clone(), flow_backends());
    let work = root.join(".openhighway-work/p1");
    for (corner, gain) in [("ss_125c", 40), ("tt_25c", 60)] {
        let dir = work.join(format!("sim_{corner}"));
        std::fs::create_dir_all(&dir).unwrap();
        let table = "supply_v = 1.8\ntemperature_c = 25\nm.xm1.mn:\n    model = nfet\n    \
                     type = 1\n    vds = 0.5\n    vdsat = 0.1\n    id = 1e-05\n";
        std::fs::write(dir.join("devices_op.txt"), table).unwrap();
        let wave = format!("time,v(out)\n0,0\n1e-9,{gain}\n2e-9,1\n");
        std::fs::write(dir.join("tran.csv"), wave).unwrap();
    }

    let (status, report) =
        post_json(&app, "/api/analog/op-report", json!({ "project_id": "p1" })).await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(report["corner"], "tt_25c");
    assert_eq!(report["available_corners"], json!(["ss_125c", "tt_25c"]));
    assert_eq!(report["devices"][0]["instance"], "m.xm1.mn");
    for body in [
        json!({ "project_id": "p2" }),
        json!({ "project_id": "p1", "corner": "ff_m40c" }),
    ] {
        let (status, reply) = post_json(&app, "/api/analog/op-report", body).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{reply}");
    }

    let path = |corner: &str| format!(".openhighway-work/p1/sim_{corner}/tran.csv");
    let uri = format!("/api/waveform/info?id={}", path("tt_25c"));
    let (_, info) = call(&app, "GET", &uri, None).await;
    let source = |path: String| json!({ "path": path, "label": "corner", "signal_id": info["signals"][0]["id"] });
    let overlay = |sources: Value| {
        let body = json!({ "project_id": "p1", "sources": sources, "max_buckets": 1 });
        let app = app.clone();
        async move { post_json(&app, "/api/waveforms/overlay", body).await }
    };
    let both = json!([source(path("tt_25c")), source(path("ss_125c"))]);
    let (status, reply) = overlay(both).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["y_bounds"], json!([0.0, 60.0]));
    assert_eq!(reply["traces"].as_array().unwrap().len(), 2);
    for (sources, expected) in [
        (json!([]), 400),
        (json!([source("../secret.csv".into())]), 400),
        (json!([source(path("ff_m40c"))]), 404),
    ] {
        let (status, reply) = overlay(sources).await;
        assert_eq!(status.as_u16(), expected, "{reply}");
    }

    let mut project = project();
    project["backend_id"] = json!("spice");
    project["pdk"] = json!("sky130A");
    let preview = json!({ "project": project, "schematic_path": "a.sym" });
    let (status, reply) = post_json(&app, "/api/analog/schematic-preview", preview).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn monte_carlo_runs_are_started_cancelled_and_listed() {
    let root = new_workspace("server-monte-carlo");
    let app = app_in(root.clone(), flow_backends());
    let mut project = project();
    project["backend_id"] = json!("spice");
    // Fails after the start, whether ngspice is installed or not.
    project["source_files"] = json!(["missing.spice"]);
    project["config"] = json!({ "load_pdk_models": false });
    let request = |backend: &str, trials: u32| {
        let mut project = project.clone();
        project["backend_id"] = json!(backend);
        json!({
            "project": project, "trials": trials, "seed": 42, "corner": "tt_25c",
            "mode": "mismatch",
        })
    };
    let start = "/api/analog/monte-carlo/start";
    for (backend, trials, expected) in [("spice", 1, 400), ("orfs", 5, 400), ("none", 5, 404)] {
        let (status, reply) = post_json(&app, start, request(backend, trials)).await;
        assert_eq!(status.as_u16(), expected, "{reply}");
    }
    let (status, run) = post_json(&app, start, request("spice", 5)).await;
    assert_eq!(status, StatusCode::OK, "{run}");
    assert_eq!(
        (&run["total_trials"], &run["completed"]),
        (&json!(5), &json!(false))
    );

    let uri = |id: &Value| format!("/api/analog/monte-carlo/{}/cancel", id.as_str().unwrap());
    let (status, last) = call(&app, "POST", &uri(&run["mc_id"]), None).await;
    assert_eq!(status, StatusCode::OK, "{last}");
    assert_eq!(
        (&last["mc_id"], &last["completed"]),
        (&run["mc_id"], &json!(true))
    );
    let (status, _) = call(&app, "POST", &uri(&json!("mc-none")), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let list = "/api/analog/monte-carlo?project_id=p1";
    let (status, runs) = call(&app, "GET", list, None).await;
    assert_eq!(status, StatusCode::OK, "{runs}");
    assert_eq!(runs, json!([last]));
    let (_, none) = call(&app, "GET", "/api/analog/monte-carlo?project_id=p2", None).await;
    assert_eq!(none, json!([]));
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
/// Installs something that says it is ngspice, and returns where.
fn fake_ngspice(root: &std::path::Path) -> String {
    use std::os::unix::fs::PermissionsExt;
    let program = root.join("tools/bin/ngspice");
    std::fs::create_dir_all(program.parent().unwrap()).unwrap();
    std::fs::write(&program, "#!/bin/sh\necho '** ngspice-99 : test'\n").unwrap();
    std::fs::set_permissions(&program, PermissionsExt::from_mode(0o755)).unwrap();
    root.join("tools").to_str().unwrap().into()
}

#[tokio::test]
async fn runs_are_not_ready_without_the_tools_of_the_target() {
    let root = new_workspace("server-preflight-tools");
    let app = app_in(root.clone(), flow_backends());
    std::fs::write(
        root.join("counter.v"),
        "module counter(input clk); endmodule",
    )
    .unwrap();
    let mut project = project();
    project["source_files"] = json!(["counter.v"]);
    project["top_module"] = json!("counter");
    project["config"] = json!({ "flow_home": "/nonexistent" });
    let body = json!({ "project": project });
    let (status, checked) = post_json(&app, "/api/project/preflight", body).await;
    assert_eq!(status, StatusCode::OK, "{checked}");
    assert_eq!(checked["ready"], false);
    let issues = checked["issues"].as_array().unwrap();
    let mut flow = issues.iter().filter(|issue| {
        let title = issue["title"].as_str().unwrap();
        ["OpenROAD", "Yosys", "KLayout"]
            .iter()
            .any(|tool| title.contains(tool))
    });
    let issue = flow.next().unwrap();
    assert_eq!(issue["code"], "missing_tool", "{checked}");
    assert_eq!(
        issue["quick_fix"]["action"]["kind"], "switch_target",
        "{checked}"
    );
    // Everything else comes with the flow.
    assert!(flow.next().is_none(), "{checked}");
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn settings_of_analog_projects_are_checked_before_a_run() {
    let root = new_workspace("server-analog-preflight");
    let app = app_in(root.clone(), flow_backends());
    std::fs::write(root.join("amplifier.spice"), "* empty\n").unwrap();
    let mut project = project();
    project["domain"] = json!("analog");
    project["backend_id"] = json!("spice");
    project["source_files"] = json!(["amplifier.spice"]);
    project["config"] = json!({ "ngspice_home": fake_ngspice(&root) });
    for (stop, ready) in [(1e9, true), (0.5, false)] {
        let sweep = json!({
            "kind": "ac", "sweep_type": "dec", "points": 10, "start_hz": 1.0, "stop_hz": stop,
        });
        project["analog_setup"] = json!({ "analyses": [sweep] });
        let body = json!({ "project": project });
        let (status, checked) = post_json(&app, "/api/project/preflight", body).await;
        assert_eq!(status, StatusCode::OK, "{checked}");
        assert_eq!(checked["ready"], ready, "{checked}");
        if !ready {
            let issue = &checked["issues"][0];
            assert_eq!(issue["code"], "invalid_config");
            let detail = issue["detail"].as_str().unwrap();
            assert!(detail.starts_with("invalid AC sweep"), "{detail}");
        }
    }

    // Measurements without an analysis are not ignored.
    let peak = json!({ "name": "peak", "analysis": "tran", "expression": "max v(out)" });
    let no_name = json!({ "name": "", "analysis": "tran", "expression": "max v(out)" });
    for (measurement, problem) in [(peak, "'peak' belongs to"), (no_name, "has no name")] {
        project["analog_setup"] = json!({ "analyses": [], "measurements": [measurement] });
        let body = json!({ "project": project });
        let (_, checked) = post_json(&app, "/api/project/preflight", body.clone()).await;
        assert_eq!(checked["ready"], false, "{checked}");
        let (status, refused) = post_json(&app, "/api/flow/run", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        assert!(refused.to_string().contains(problem), "{refused}");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn testbenches_run_without_a_top_module() {
    let root = new_workspace("server-testbench-only");
    let app = app_in(root.clone(), flow_backends());
    let netlist = "* RC step\nV1 in 0 PULSE(0 1.8 1n 1n 1n 5u 10u)\nR1 in out 1k\nC1 out 0 1n\n\
                   .tran 10n 10u\n.meas tran vmax max v(out)\n.end\n";
    std::fs::write(root.join("bench.spice"), netlist).unwrap();
    std::fs::write(
        root.join("counter.v"),
        "module counter(input clk); endmodule\n",
    )
    .unwrap();
    let tools = fake_ngspice(&root);
    let result = "echo '** ngspice-99 : test'; echo 'vmax                =  1.78788e+00'";
    let script = format!("#!/bin/sh\n{result}\n");
    std::fs::write(root.join("tools/bin/ngspice"), script).unwrap();

    let mut project = project();
    project["backend_id"] = json!("spice");
    project["pdk"] = json!("sky130A");
    project["top_module"] = json!("");
    project["config"] = json!({ "ngspice_home": tools, "load_pdk_models": false });
    let rtl_too = json!(["counter.v", "bench.spice"]);
    for (id, domain, sources) in [
        ("analog", "analog", json!(["bench.spice"])),
        ("mixed", "mixed_signal", rtl_too.clone()),
        ("other", "digital", json!(["bench.spice"])),
        ("rtl", "digital", rtl_too),
    ] {
        project["id"] = json!(id);
        project["domain"] = json!(domain);
        project["source_files"] = sources;
        let body = json!({ "project": project });
        let (status, checked) = post_json(&app, "/api/project/preflight", body.clone()).await;
        assert_eq!(status, StatusCode::OK, "{checked}");
        assert_eq!(checked, json!({ "issues": [], "ready": true }), "{id}");
        let (status, run) = post_json(&app, "/api/flow/run", body).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{run}");
        let uri = format!("/api/runs/{id}");
        let mut runs = json!([]);
        for _ in 0..2000 {
            (_, runs) = call(&app, "GET", &uri, None).await;
            if runs[0].is_object() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(runs[0]["succeeded"], true, "{runs}");
        let corners = &runs[0]["metrics"]["analog_corners"];
        assert_eq!(corners[0]["custom_specs"]["vmax"], 1.78788, "{runs}");
    }

    // A circuit without a testbench still has to be clear.
    let cells = ".subckt a x\nR1 x 0 1\n.ends\n.subckt b x\nR1 x 0 1\n.ends\n";
    std::fs::write(root.join("bench.spice"), cells).unwrap();
    project["source_files"] = json!(["bench.spice"]);
    let body = json!({ "project": project });
    let (_, checked) = post_json(&app, "/api/project/preflight", body.clone()).await;
    assert_eq!(checked["issues"][0]["code"], "invalid_config", "{checked}");
    let (status, _) = post_json(&app, "/api/flow/run", body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn runs_only_start_in_the_middle_if_they_can() {
    let root = new_workspace("server-resume");
    let app = app_in(root.clone(), flow_backends());
    let request = |backend: &str, options: Value| {
        let mut project = project();
        project["backend_id"] = json!(backend);
        project["pdk"] = json!(if backend == "orfs" {
            "sky130hd"
        } else {
            "sky130A"
        });
        project["config"] = json!({});
        let mut request = json!({ "project": project });
        let fields = request.as_object_mut().unwrap();
        fields.extend(options.as_object().unwrap().clone());
        request
    };
    let path = "/api/flow/run";
    let missing = "there is no result of 'place'";
    let not_there = json!({ "from_node_id": "cts", "eco_sdc_path": "eco.sdc" });
    for (backend, options, text) in [
        ("orfs", json!({ "from_node_id": "cts" }), missing),
        ("librelane", json!({ "from_node_id": "cts" }), missing),
        ("orfs", json!({ "from_node_id": "synth" }), "first stage"),
        ("librelane", json!({ "from_node_id": "gds" }), "'gds'"),
        ("orfs", json!({ "eco_tcl": "puts hi" }), "from_node_id"),
        ("orfs", not_there, "'eco.sdc' of the ECO do not exist"),
    ] {
        let (status, reply) = post_json(&app, path, request(backend, options)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
        assert!(reply["error"].as_str().unwrap().contains(text), "{reply}");
    }

    // With the results of the stage before, it starts. There are no tools here to go on.
    let results = root.join(".openhighway-work/p1/results/sky130hd/counter/base");
    std::fs::create_dir_all(&results).unwrap();
    for name in ["3_place.odb", "3_place.sdc"] {
        std::fs::write(results.join(name), "placed").unwrap();
    }
    let mut request = request("orfs", json!({ "from_node_id": "cts" }));
    request["project"]["config"]["flow_home"] = json!("/does/not/exist");
    let (status, started) = post_json(&app, path, request).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    let run = loop {
        let (_, runs) = call(&app, "GET", "/api/runs/p1", None).await;
        if runs[0]["run_id"] == started["run_id"] {
            break runs[0].clone();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert_eq!(run["label"], "Demo (from cts)", "{run}");
    let kept = &run["metrics"]["extra"]["flow_resume"];
    assert_eq!(kept["from_node_id"], "cts", "{run}");
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn digital_blocks_need_a_finished_layout_to_be_packaged() {
    let root = new_workspace("server-digital-macro");
    let app = app_in(root.clone(), flow_backends());
    let path = "/api/digital/package-macro";
    for (more, expected, text) in [
        (json!({}), StatusCode::BAD_REQUEST, "no finished layout"),
        (json!({ "run_id": "r1" }), StatusCode::NOT_FOUND, "r1"),
        (
            json!({ "macro_name": "a b" }),
            StatusCode::BAD_REQUEST,
            "a b",
        ),
    ] {
        let mut request = json!({ "project": project() });
        let fields = request.as_object_mut().unwrap();
        fields.extend(more.as_object().unwrap().clone());
        let (status, reply) = post_json(&app, path, request).await;
        assert_eq!(status, expected, "{reply}");
        assert!(reply.to_string().contains(text), "{reply}");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn analog_layouts_are_verified_extracted_and_packaged() {
    let root = new_workspace("server-analog-layouts");
    let app = app_in(root.clone(), flow_backends());
    for path in ["/api/analog/verify/cancel", "/api/analog/pex/cancel"] {
        let (status, reply) = post_json(&app, path, json!({ "project_id": "p1" })).await;
        assert_eq!(
            (status, reply),
            (StatusCode::OK, json!({ "cancelled": false }))
        );
    }

    let mut request = json!({ "project": project(), "layout_path": "stage.gds" });
    request["project"]["domain"] = json!("analog");
    request["project"]["backend_id"] = json!("spice");
    request["project"]["pdk"] = json!("asap7");
    let (verify, pex) = ("/api/analog/verify", "/api/analog/pex");
    let package = "/api/analog/package-macro";
    for path in [verify, pex] {
        let (status, result) = post_json(&app, path, request.clone()).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["supported"], false);
    }
    let (status, reply) = post_json(&app, package, request.clone()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    request["project"]["pdk"] = json!("sky130A");
    for path in [verify, pex, package] {
        for (layout, expected) in [("../a.gds", 400), ("a.txt", 400), ("none.gds", 404)] {
            request["layout_path"] = json!(layout);
            let (status, reply) = post_json(&app, path, request.clone()).await;
            assert_eq!(status.as_u16(), expected, "{path} {layout}: {reply}");
        }
    }
    // The latest results of checks, which are there after a restart.
    let verified = json!({
        "supported": true, "pdk_mapped": "sky130A", "cell_name": "stage", "layout_path": "stage.gds",
        "drc": null, "lvs": null, "passed": true, "duration_ms": 1, "detail": "No violations.",
        "sources_fingerprint": "f1",
    });
    let simulated = json!({
        "succeeded": true, "engine": "ngspice_d_cosim", "duration_ms": 1, "waveform_path": null,
        "bridge_spice_path": null, "digital_signals": [], "analog_signals": [], "measurements": {},
        "error": null, "warnings": ["The port 'q' drives nothing"],
    });
    // Whose netlist is gone.
    let extracted = json!({
        "supported": true, "pdk_mapped": "sky130A", "cell_name": "stage", "mode": "c_only",
        "pex_netlist_path": "", "parasitic_caps": 2, "parasitic_resistors": 0,
        "port_order_matched": true, "schematic_ports": ["in"], "extracted_ports": ["in"],
        "warnings": [], "duration_ms": 1, "sources_fingerprint": "f1",
    });
    let work = root.join(".openhighway-work/p1");
    std::fs::create_dir_all(&work).unwrap();
    for (path, file, saved) in [
        (verify, "analog_verify.json", verified),
        (pex, "analog_pex.json", extracted),
        ("/api/ams/cosim", "cosim_result.json", simulated),
    ] {
        let uri = format!("{path}/p1");
        let none = call(&app, "GET", &uri, None).await;
        assert_eq!(none, (StatusCode::OK, Value::Null), "{uri}");
        std::fs::write(work.join(file), saved.to_string()).unwrap();
        assert_eq!(call(&app, "GET", &uri, None).await, (StatusCode::OK, saved));
        let other = call(&app, "GET", &format!("{path}/p2"), None).await;
        assert_eq!(other, (StatusCode::OK, Value::Null));
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// With a stand-in for Magic that does not end by itself.
#[cfg(unix)]
#[tokio::test]
async fn a_project_has_one_analog_job_that_can_be_cancelled() {
    use std::os::unix::fs::PermissionsExt;
    let root = new_workspace("server-analog-jobs");
    let app = app_in(root.clone(), flow_backends());
    let rc = root.join("tools/share/pdk/sky130A/libs.tech/magic");
    std::fs::create_dir_all(&rc).unwrap();
    std::fs::write(rc.join("sky130A.magicrc"), "").unwrap();
    std::fs::write(root.join("stage.gds"), "layout").unwrap();
    let magic = root.join("tools/bin/magic");
    std::fs::create_dir_all(root.join("tools/bin")).unwrap();
    let script = format!("#!/bin/sh\n: > '{}/started'\nsleep 60\n", root.display());
    std::fs::write(&magic, script).unwrap();
    std::fs::set_permissions(magic, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut request = json!({ "project": project(), "layout_path": "stage.gds", "run_lvs": false });
    request["project"]["pdk"] = json!("sky130A");
    request["project"]["target"] =
        json!({ "kind": "local", "tool_root": root.join("tools").to_str() });
    let id = request["project"]["id"].clone();
    let (verify, pex) = ("/api/analog/verify", "/api/analog/pex");
    for (path, other) in [(verify, pex), (pex, verify)] {
        let pending = tokio::spawn({
            let (app, request) = (app.clone(), request.clone());
            async move { post_json(&app, path, request).await }
        });
        while !root.join("started").exists() {
            assert!(!pending.is_finished());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        for path in [verify, pex] {
            let (status, reply) = post_json(&app, path, request.clone()).await;
            assert_eq!(status, StatusCode::CONFLICT, "{reply}");
        }
        let body = json!({ "project_id": id });
        for (path, cancelled) in [(other, false), (path, true)] {
            let uri = format!("{path}/cancel");
            let (_, reply) = post_json(&app, &uri, body.clone()).await;
            assert_eq!(reply, json!({ "cancelled": cancelled }), "{uri}");
        }
        let (status, _) = pending.await.unwrap();
        assert!(!status.is_success());
        std::fs::remove_file(root.join("started")).unwrap();
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// With stand-ins for Yosys and Icarus Verilog that do not end by themselves.
#[cfg(unix)]
#[tokio::test]
async fn digital_signoff_is_served() {
    use std::os::unix::fs::PermissionsExt;
    let root = new_workspace("server-digital-signoff");
    let app = app_in(root.clone(), flow_backends());
    let write = |path: &str, text: &str| {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    let block = format!("#!/bin/sh\n: > '{}/started'\nsleep 60\n", root.display());
    for tool in ["yosys", "iverilog", "vvp"] {
        let path = format!("tools/bin/{tool}");
        write(&path, &block);
        let executable = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(root.join(path), executable).unwrap();
    }
    write("counter.v", "module counter; endmodule\n");
    let mut project = project();
    project["target"] = json!({ "kind": "local", "tool_root": root.join("tools").to_str() });
    let request = |more: Value| {
        let mut request = json!({ "project": project });
        let more = more.as_object().unwrap().clone();
        request.as_object_mut().unwrap().extend(more);
        request
    };
    let started = async || {
        while !root.join("started").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        std::fs::remove_file(root.join("started")).unwrap();
    };
    let clean = async || post_json(&app, "/api/project/p1/clean", json!({})).await.0;

    // --- LEC
    let lec = "/api/digital/lec";
    let compare = request(json!({ "target_stage": "post_synth" }));
    let (status, reply) = post_json(&app, lec, compare.clone()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    let results = ".openhighway-work/p1/results/sky130hd/counter/base";
    write(
        &format!("{results}/1_2_yosys.v"),
        "module counter; endmodule\n",
    );
    let pending = tokio::spawn({
        let (app, compare) = (app.clone(), compare.clone());
        async move { post_json(&app, lec, compare).await }
    });
    started().await;
    let (status, reply) = post_json(&app, lec, compare).await;
    assert_eq!(status, StatusCode::CONFLICT, "{reply}");
    assert_eq!(clean().await, StatusCode::CONFLICT);
    let cancel = format!("{lec}/cancel");
    for (project_id, cancelled) in [("p2", false), ("p1", true), ("p1", false)] {
        let (_, reply) = post_json(&app, &cancel, json!({ "project_id": project_id })).await;
        assert_eq!(reply, json!({ "cancelled": cancelled }));
    }
    assert!(!pending.await.unwrap().0.is_success());

    // --- Regressions
    let start = "/api/rtl/regression/start";
    let (status, reply) = post_json(&app, start, request(json!({}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    write(
        "tb.v",
        "module tb; counter c(); initial $finish; endmodule\n",
    );
    let test = json!({ "testbench_file": "tb.v", "simulator": "iverilog" });
    let run = request(json!({ "tests": [test, test], "max_parallel": 1 }));
    let (status, record) = post_json(&app, start, run.clone()).await;
    assert_eq!(status, StatusCode::OK, "{record}");
    assert_eq!(record["total_tests"], 2);
    started().await;
    let (status, reply) = post_json(&app, start, run).await;
    assert_eq!(status, StatusCode::CONFLICT, "{reply}");
    assert_eq!(clean().await, StatusCode::CONFLICT);
    let uri = |id: &str| format!("/api/rtl/regression/{id}/cancel");
    let (status, _) = post_json(&app, &uri("reg-0"), Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let id = record["reg_id"].as_str().unwrap();
    let (_, record) = post_json(&app, &uri(id), Value::Null).await;
    assert_eq!(record["completed"], true, "{record}");
    assert_eq!(record["cancelled"], true);
    assert_eq!(record["results"][1]["status"], "cancelled");
    let list = Request::get("/api/rtl/regression?project_id=p1").body(Body::empty());
    let response = app.clone().oneshot(list.unwrap()).await.unwrap();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await;
    let records: Value = serde_json::from_slice(&bytes.unwrap()).unwrap();
    assert_eq!(records, json!([record]));

    // --- Tapeout
    let export = "/api/digital/tapeout-export";
    let (status, reply) = post_json(&app, export, request(json!({}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    write(&format!("{results}/6_final.gds"), "layout");
    let to = |path: &str| request(json!({ "output_path": path }));
    let (status, reply) = post_json(&app, export, to("../counter.zip")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    let (status, package) = post_json(&app, export, to("counter.zip")).await;
    assert_eq!(status, StatusCode::OK, "{package}");
    assert_eq!(package["zip_path"], "counter.zip");
    assert_eq!(package["files"][0]["archive_path"], "gds/counter.gds");
    assert_eq!(clean().await, StatusCode::OK);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn layouts_are_reviewed_before_a_tapeout() {
    let root = new_workspace("server-review");
    let app = app_in(root.clone(), [Arc::new(OrfsBackend::new()) as _]);
    let write = |path: &str, content: &str| {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    };

    // --- Overlays
    let overlays =
        async |id: &str| call(&app, "GET", &format!("/api/viz/overlays/{id}"), None).await;
    let empty = json!({ "project_id": "p1", "markers": [], "heatmaps": [], "warnings": [] });
    assert_eq!(overlays("p1").await, (StatusCode::OK, empty));
    let base = "sky130hd/counter/base";
    let layout = format!(".openhighway-work/p1/results/{base}/6_final.def");
    write(
        &layout,
        "VERSION 5.8 ;\nDESIGN counter ;\nUNITS DISTANCE MICRONS 1000 ;\n\
         DIEAREA ( 0 0 ) ( 10000 10000 ) ;\nCOMPONENTS 1 ;\n- u1 inv + PLACED ( 6000 6000 ) N ;\n\
         END COMPONENTS\nPINS 1 ;\n\
         - d + NET d + DIRECTION INPUT + USE SIGNAL + LAYER met2 ( 0 0 ) ( 500 500 )\n\
         + PLACED ( 2000 2000 ) N ;\nEND PINS\nNETS 1 ;\n- d ( u1 A ) ( PIN d ) ;\n\
         END NETS\nEND DESIGN\n",
    );
    write(
        &format!("{layout}.cells"),
        "MACRO inv\n  SIZE 2 BY 1 ;\nEND inv\n",
    );
    let reports = format!(".openhighway-work/p1/reports/{base}");
    write(
        &format!("{reports}/4_cts_final.rpt"),
        "worst slack max 0.25\n",
    );
    write(
        &format!("{reports}/5_route_drc.rpt"),
        "violation type: Short\n\tsrcs: net:a net:b\n\tbbox = (1.0, 2.0) - (1.5, 2.5) on Layer met1\n",
    );
    let (status, reply) = overlays("p1").await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["markers"][0]["kind"], "drc_violation", "{reply}");
    assert_eq!(
        reply["markers"][0]["bounds_um"],
        json!([1.0, 2.0, 1.5, 2.5])
    );
    let kinds = reply["heatmaps"].as_array().unwrap().iter();
    let kinds: Vec<&str> = kinds.map(|map| map["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["density", "congestion"]);

    // --- Inspector
    let inspect = "/api/viz/inspect-point";
    let point = |id: &str| json!({ "document_id": id, "x_um": 2.2, "y_um": 2.2 });
    let (status, reply) = post_json(&app, inspect, point(&layout)).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["hits"][0]["kind"], "pin", "{reply}");
    let (status, _) = post_json(&app, inspect, point("missing.def")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // --- Audits
    write(
        "counter.v",
        "module counter(input clk, input clk_b, input d, output reg q);\nreg r;\n\
         always @(posedge clk) r <= d;\nalways @(posedge clk_b) q <= r;\nendmodule\n",
    );
    let mut project = project();
    project["config"] = json!({ "clock_port": "clk", "clock_period_ns": 10.0 });
    let request = json!({ "project": project });
    let latest = ["/api/rtl/cdc-audit/latest", "/api/digital/sdc-audit/latest"];
    for path in latest {
        let (status, reply) = post_json(&app, path, request.clone()).await;
        assert_eq!((status, reply), (StatusCode::OK, Value::Null));
    }
    let (status, reply) = post_json(&app, "/api/rtl/cdc-audit", request.clone()).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["clocks"], json!(["clk", "clk_b"]));
    assert_eq!(reply["matrix"][0]["violation_count"], 1);
    let (status, reply) = post_json(&app, "/api/digital/sdc-audit", request.clone()).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(
        reply["defined_clocks"][0]["ports"],
        json!(["clk"]),
        "{reply}"
    );
    // The last results are there after a restart, and the utilization does not make them outdated.
    let app = app_in(root.clone(), [Arc::new(OrfsBackend::new()) as _]);
    let mut moved = request.clone();
    moved["project"]["config"]["core_utilization"] = json!(17);
    let (_, now) = post_json(&app, "/api/project/fingerprint", moved.clone()).await;
    for path in latest {
        let (status, reply) = post_json(&app, path, moved.clone()).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert_eq!(
            reply["sources_fingerprint"], now["sources_fingerprint"],
            "{path}"
        );
    }

    // --- Report
    let trr = "/api/digital/trr-report";
    let to = |path: &str| json!({ "project": project, "output_path": path });
    let (status, _) = post_json(&app, trr, to("../review.html")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, reply) = post_json(&app, trr, to("review.html")).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["html_path"], "review.html");
    assert_eq!(reply["ready_for_tapeout"], false);
    let html = std::fs::read_to_string(root.join("review.html")).unwrap();
    assert!(html.contains("data:image/png;base64,") && html.contains("cdc_unsync_single_bit"));
    std::fs::remove_dir_all(root).unwrap();
}

/// With stand-ins for Verilator, which does not end by itself, and for the commands of Slurm.
#[cfg(unix)]
#[tokio::test]
async fn chips_with_analog_parts_and_clusters_are_served() {
    use std::os::unix::fs::PermissionsExt;
    let root = new_workspace("server-v080");
    let app = app_in(root.clone(), flow_backends());
    let write = |path: &str, text: &str| {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    let block = format!(": > '{}/started'\nsleep 60", root.display());
    for (tool, script) in [
        ("verilator", block.as_str()),
        ("ngspice", "echo ngspice-47"),
        ("g++", ""),
        ("sinfo", "echo 'eda*|up|2|1/1/0/2|4/4/0/8|infinite'"),
        (
            "squeue",
            "echo '7|demo|student|eda|RUNNING|0:10|1:00|1|4|node1'",
        ),
        ("scontrol", "echo 'ClusterName = lab'"),
        (
            "scancel",
            "echo 'scancel: error: Access/permission denied' >&2; exit 1",
        ),
    ] {
        let path = format!("tools/bin/{tool}");
        write(&path, &format!("#!/bin/sh\n{script}\n"));
        let executable = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(root.join(path), executable).unwrap();
    }
    let rtl = "module counter(input clk, output q); assign q = clk; endmodule\n";
    write("counter.v", rtl);
    write("filter.spice", "R1 q out 1k\nC1 out 0 1p\n");
    let mut project = project();
    let target = json!({ "kind": "local", "tool_root": root.join("tools").to_str() });
    project["target"] = target.clone();
    let request = |more: Value| {
        let mut request = json!({ "project": project });
        let more = more.as_object().unwrap().clone();
        request.as_object_mut().unwrap().extend(more);
        request
    };

    // --- Co-simulation
    let path = "/api/ams/cosim";
    let simulate = |port: &str| {
        request(json!({
            "digital_top": "counter", "analog_netlist": "filter.spice",
            "bridges": [{ "name": port, "analog_node": "q", "direction": "digital_to_analog" }],
            "tran_step_ns": 1, "tran_stop_ns": 10,
        }))
    };
    let (status, reply) = post_json(&app, path, simulate("none")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    let pending = tokio::spawn({
        let (app, request) = (app.clone(), simulate("q"));
        async move { post_json(&app, path, request).await }
    });
    while !root.join("started").exists() {
        assert!(!pending.is_finished(), "{:?}", pending.await);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (status, reply) = post_json(&app, path, simulate("q")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{reply}");
    let (status, _) = post_json(&app, "/api/project/p1/clean", json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    for (project_id, cancelled) in [("p2", false), ("p1", true), ("p1", false)] {
        let id = json!({ "project_id": project_id });
        let (_, reply) = post_json(&app, "/api/ams/cosim/cancel", id).await;
        assert_eq!(reply, json!({ "cancelled": cancelled }));
    }
    let (status, reply) = pending.await.unwrap();
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");

    // --- Padring
    let path = "/api/floorplan/generate-padring";
    let (status, reply) = post_json(&app, path, request(json!({}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    let pads = json!([
        { "instance_name": "u_clk", "edge": "west", "order": 0, "role": "digital_in",
          "signal_name": "clk" },
        { "instance_name": "u_clk", "edge": "west", "order": 1, "role": "digital_out",
          "signal_name": "q" },
    ]);
    let padring = json!({
        "die_width_um": 1000, "die_height_um": 1000, "pad_ring_margin_um": 250, "pads": pads,
    });
    let (status, reply) = post_json(&app, path, request(json!({ "padring": padring }))).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(
        (&reply["valid"], &reply["pad_count"]),
        (&json!(false), &json!(2))
    );
    let issues = reply["issues"].as_array().unwrap().iter();
    let codes: Vec<_> = issues.map(|issue| &issue["code"]).collect();
    assert!(
        codes.contains(&&json!("duplicate_pad_instance")),
        "{codes:?}"
    );
    assert!(codes.contains(&&json!("missing_power_pad")), "{codes:?}");

    // --- Slurm
    let path = "/api/hpc/slurm/status";
    let (status, reply) = post_json(&app, path, json!({ "target": target })).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(
        (&reply["available"], &reply["cluster_name"]),
        (&json!(true), &json!("lab"))
    );
    assert_eq!(reply["partitions"][0]["cpus_idle"], 4);
    assert_eq!(reply["jobs"][0]["job_id"], "7");
    let docker = json!({ "kind": "docker", "image": "openroad/orfs", "mounts": [] });
    let (status, reply) = post_json(&app, path, json!({ "target": docker })).await;
    assert_eq!(
        (status, &reply["available"]),
        (StatusCode::OK, &json!(false))
    );
    let path = "/api/hpc/slurm/cancel";
    let cancel = |id: &str| json!({ "target": target, "job_id": id });
    let (status, reply) = post_json(&app, path, cancel("7")).await;
    assert_eq!(
        (status, &reply["cancelled"]),
        (StatusCode::OK, &json!(false))
    );
    assert!(
        reply["detail"].as_str().unwrap().contains("denied"),
        "{reply}"
    );
    let (status, reply) = post_json(&app, path, cancel("7;id")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn auto_tuners_are_streamed_and_listed() {
    let root = new_workspace("server-auto-tuners");
    let backend = Arc::new(WaitingBackend(OrfsBackend::new()));
    let app = app_in(root.clone(), [backend as _]);
    let addr = serve(app.clone()).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/events"))
        .await
        .unwrap();
    let start = "/api/autotune/start";
    let mut request = json!({ "project": project(), "objective": "balanced_ppa" });
    let (status, started) = post_json(&app, start, request.clone()).await;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(started["max_trials"], 8);
    let (status, _) = post_json(&app, start, request.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = post_json(&app, "/api/project/p1/clean", json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT);

    let cancel = |id: &str| format!("/api/autotune/{id}/cancel");
    let id = started["tune_id"].as_str().unwrap();
    let run = loop {
        let message = tokio::time::timeout(Duration::from_secs(10), ws.next());
        let message = message.await.expect("timed out").unwrap().unwrap();
        let event: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
        assert_eq!(event["event"], "auto_tune_updated");
        let run = event["run"].clone();
        if run["completed"] == true {
            break run;
        }
        if run["trials"][0]["status"] == "running" {
            let (status, reply) = post_json(&app, &cancel(id), Value::Null).await;
            assert_eq!(
                (status, &reply["cancelled"]),
                (StatusCode::OK, &json!(true))
            );
        }
    };
    assert_eq!(run["trials"][0]["rationale"], "Baseline configuration");
    let list = async |query: &str| {
        let uri = format!("/api/autotune{query}");
        let request = Request::get(uri).body(Body::empty()).unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await;
        let reply: Value = serde_json::from_slice(&bytes.unwrap()).unwrap_or_default();
        (status, reply)
    };
    assert_eq!(list("?project_id=p1").await, (StatusCode::OK, json!([run])));
    assert_eq!(list("?project_id=p2").await, (StatusCode::OK, json!([])));
    assert_eq!(list("").await.0, StatusCode::BAD_REQUEST);

    let (status, _) = post_json(&app, &cancel("tune-0"), Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    request["knobs"] =
        json!([{ "key": "clock_period_ns", "label": "", "min": 2, "max": 1, "step": 1 }]);
    let (status, reply) = post_json(&app, start, request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    std::fs::remove_dir_all(root).unwrap();
}

/// Two runs of a small design. Its results are still in place.
#[tokio::test]
async fn schematics_and_run_diffs_are_served() {
    let root = std::env::temp_dir().join(format!("openhighway-server-v120-{}", std::process::id()));
    let work = root.join(".openhighway-work/p1");
    let (reports, results) = ["reports", "results"]
        .map(|dir| work.join(dir).join("sky130hd/top/base"))
        .into();
    for dir in [&reports, &results] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let timing = include_str!("../../../crates/openhighway-reports/src/fixtures/orfs_timing.rpt");
    std::fs::write(reports.join("6_openhighway_timing.rpt"), timing).unwrap();
    let netlist = "module top (a, y);\n  input a;\n  output y;\n  wire n;\n  inv_1 u1 (.A(a), .Y(n));\n  \
        buf_1 u2 (.A(n), .X(y));\nendmodule\n";
    std::fs::write(results.join("1_synth.v"), netlist).unwrap();
    let run = |id: &str, hour: u32, wns: f64| {
        let metrics = json!({ "digital": {
            "die_area_um2": 100.0, "core_area_um2": null, "utilization_pct": null, "instance_count": null,
            "total_wirelength_um": null, "wns_ns": wns, "tns_ns": null, "hold_wns_ns": null, "fmax_mhz": null,
            "total_power_mw": null, "drc_violations": null, "lvs_errors": null, "antenna_violations": null,
        }, "analog_corners": [], "extra": {} });
        json!({
            "run_id": id, "label": id, "project_id": "p1", "backend_id": "orfs", "pdk": "sky130hd",
            "started_at": format!("2026-01-01T0{hour}:00:00Z"), "finished_at": null, "duration_secs": null,
            "succeeded": true, "metrics": metrics,
        })
    };
    let runs = json!([run("run-1", 1, 0.1), run("run-2", 2, 0.2)]);
    std::fs::write(work.join("runs.json"), runs.to_string()).unwrap();
    let app = app_in(root.clone(), []);

    let paths = "/api/reports/path-schematics";
    let (status, reply) = post_json(&app, paths, json!({ "project_id": "p1" })).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["stage"], "finish");
    assert_eq!(reply["paths"][0]["path_id"], "setup-1");
    assert_eq!(reply["paths"][0]["nodes"][0]["symbol"], "dff");
    let req = json!({ "project_id": "p1", "run_id": "run-2", "max_paths": 1 });
    let (status, reply) = post_json(&app, paths, req).await;
    assert_eq!(
        (status, &reply["run_id"]),
        (StatusCode::OK, &json!("run-2"))
    );
    assert_eq!(reply["paths"].as_array().unwrap().len(), 1);
    let (status, reply) = post_json(&app, paths, json!({ "project_id": "new" })).await;
    assert_eq!(
        (status, &reply["paths"]),
        (StatusCode::OK, &json!([])),
        "{reply}"
    );

    let module = "/api/reports/module-schematic";
    let (status, reply) = post_json(&app, module, json!({ "project_id": "p1" })).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(
        (&reply["module_name"], &reply["total_cells"]),
        (&json!("top"), &json!(2))
    );
    assert_eq!(reply["edges"].as_array().unwrap().len(), 3);

    let diff = "/api/runs/diff";
    let compare =
        |id: &str| json!({ "project_id": "p1", "base_run_id": "run-1", "compare_run_id": id });
    let (status, reply) = post_json(&app, diff, compare("run-2")).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["digital_metrics"][0]["verdict"], "improved");
    assert_eq!(reply["digital_metrics"][0]["delta"], 0.1);

    // --- What does not exist or is not complete
    for (path, req, expected) in [
        (
            paths,
            json!({ "project_id": "p1", "run_id": "run-3" }),
            "run-3",
        ),
        (
            module,
            json!({ "project_id": "p1", "module_name": "alu" }),
            "alu",
        ),
        (diff, compare("run-3"), "The last runs are run-2"),
    ] {
        let (status, reply) = post_json(&app, path, req).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {reply}");
        assert!(
            reply["error"].as_str().unwrap().contains(expected),
            "{path}: {reply}"
        );
    }
    for path in [paths, module, diff] {
        let (status, _) = post_json(&app, path, json!({})).await;
        assert!(status.is_client_error(), "{path}: {status}");
    }

    // The history of a project with this name is at the same address.
    let history = json!([run("run-7", 7, 0.0)]);
    std::fs::create_dir_all(root.join(".openhighway-work/diff")).unwrap();
    std::fs::write(
        root.join(".openhighway-work/diff/runs.json"),
        history.to_string(),
    )
    .unwrap();
    let (status, runs) = call(&app, "GET", diff, None).await;
    assert_eq!(
        (status, &runs[0]["run_id"]),
        (StatusCode::OK, &json!("run-7")),
        "{runs}"
    );
    std::fs::remove_dir_all(root).unwrap();
}
