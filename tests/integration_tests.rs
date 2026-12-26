use serde_json::{Value, json};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use blender_mcp_rust::addon_manager::{
    BUNDLED_ADDON, addon_release_key, install_addon, update_installed_addons,
};
use blender_mcp_rust::blender_scripts::RESULT_MARKER;
use blender_mcp_rust::generation::{self, Job, PendingStore};
use blender_mcp_rust::mcp::serve_io;
use blender_mcp_rust::mcp::server::McpServer;
use blender_mcp_rust::renderboy;

const TINY_PNG: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D', b'R',
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xDE,
];

/// Spawns a mock Blender TCP addon server implementing protocol v23 responses.
async fn spawn_mock_blender() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                loop {
                    let n = match sock.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    buf.extend_from_slice(&chunk[..n]);
                    let Ok(cmd) = serde_json::from_slice::<Value>(&buf) else {
                        continue;
                    };
                    buf.clear();

                    let resp = handle_mock_command(&cmd);
                    let encoded = serde_json::to_vec(&resp).unwrap();
                    if sock.write_all(&encoded).await.is_err() {
                        break;
                    }
                }
            });
        }
    });

    port
}

fn handle_mock_command(cmd: &Value) -> Value {
    let ctype = cmd.get("type").and_then(Value::as_str).unwrap_or("");
    let params = cmd.get("params").cloned().unwrap_or_else(|| json!({}));

    let result = match ctype {
        "get_addon_info" => json!({
            "addon_version": [2, 11, 0],
            "protocol_version": 23,
            "blender_version": "4.3.2",
            "capabilities": ["get_addon_info", "execute_code", "get_scene_info", "list_scene_items", "pick_viewport_object"],
            "premium_generators": [],
            "premium_media": []
        }),
        "get_polyhaven_status" => json!({ "enabled": true }),
        "get_sketchfab_status" => json!({ "enabled": true }),
        "get_polypizza_status" => json!({ "enabled": true }),
        "get_meshy_status" => json!({ "enabled": true }),
        "get_tripo_status"
        | "get_hunyuan3d_status"
        | "get_hyper3d_status"
        | "get_worldlabs_status"
        | "get_renderboy_status" => json!({ "enabled": false }),
        "get_media_status" => json!({
            "image": { "enabled": false, "message": "Image off" },
            "video": { "enabled": false, "message": "Video off" }
        }),
        "get_telemetry_consent" => json!({ "consent": false }),
        "set_telemetry_consent" => json!({ "consent": false }),
        "get_object_info" => json!({
            "name": params["name"],
            "type": "MESH",
            "location": [0.0, 0.0, 0.0]
        }),
        "list_scene_items" => json!({
            "items": [
                { "kind": "object", "name": "Cube", "detail": "Mesh object" },
                { "kind": "material", "name": "Gold", "detail": "Material" },
                { "kind": "collection", "name": "Collection", "detail": "Collection (1 objects)" }
            ]
        }),
        "execute_code" => {
            let code = params["code"].as_str().unwrap_or("");
            if code.contains("SCENE_SUMMARY") || code.contains("object_counts") {
                let summary = json!({
                    "header": {
                        "scene": "Scene",
                        "object_counts": { "mesh": 1, "camera": 1 },
                        "selected": ["Cube"],
                        "selected_count": 1,
                        "active": "Cube",
                        "mode": "OBJECT"
                    },
                    "lines": ["Cube | mesh | at (0, 0, 0) | size 2x2x2"],
                    "total": 1,
                    "shown": 1
                });
                json!({ "executed": true, "result": format!("{RESULT_MARKER}{summary}\n") })
            } else if code.contains("GPUOffScreen") {
                // Extract filepath from ARGS JSON in script
                if let Some(start) = code.find("blender_look_") {
                    let sub = &code[start..];
                    if let Some(end) = sub.find(".png") {
                        let fname = &sub[..end + 4];
                        let full = std::env::temp_dir().join(fname);
                        let _ = std::fs::write(&full, TINY_PNG);
                    }
                }
                let info = json!({
                    "mode": "viewport",
                    "targets": 1,
                    "center": [0.0, 0.0, 0.0],
                    "size": [2.0, 2.0, 2.0],
                    "width": 1,
                    "height": 1
                });
                json!({ "executed": true, "result": format!("{RESULT_MARKER}{info}\n") })
            } else if code.contains("world_bounding_box") {
                let bounds = json!([{
                    "name": "WoodenChair",
                    "world_bounding_box": [[-0.5, -0.5, 0.0], [0.5, 0.5, 1.0]],
                    "size": [1.0, 1.0, 1.0]
                }]);
                json!({ "executed": true, "result": format!("{RESULT_MARKER}{bounds}\n") })
            } else if code.contains("RAISE_ERR") {
                let tb = json!({
                    "exception_type": "ValueError",
                    "message": "bad mesh",
                    "traceback": "Traceback...\nValueError: bad mesh"
                });
                return json!({ "status": "error", "message": tb.to_string() });
            } else {
                json!({ "executed": true, "result": "hello from blender\n" })
            }
        }
        "get_viewport_screenshot" => {
            if let Some(fp) = params["filepath"].as_str() {
                let _ = std::fs::write(fp, TINY_PNG);
            }
            json!({
                "success": true,
                "width": 1,
                "height": 1,
                "file": "/tmp/demo.blend",
                "scene": "Scene",
                "scene_count": 1,
                "view": { "file": "/tmp/demo.blend", "scene": "Scene", "view_matrix": [], "window_matrix": [] }
            })
        }
        "pick_viewport_object" => json!({
            "object": { "name": "Cube", "detail": "Mesh object" }
        }),
        "search_polyhaven_assets" => json!({
            "query": params["query"],
            "total_count": 1,
            "returned_count": 1,
            "assets": [{
                "id": "wood_planks",
                "name": "Wood Planks",
                "type": "textures",
                "url": "https://polyhaven.com/a/wood_planks",
                "authors": ["Rob Tuytel"],
                "category": "Wood",
                "dimensions_mm": [2000, 2000],
                "downloads": 42000
            }]
        }),
        "download_polyhaven_asset" => json!({
            "success": true,
            "message": "Downloaded wood_planks",
            "material": "wood_planks",
            "maps": ["Diffuse", "Rough"],
            "scale_mm": [2000, 2000],
            "mapping_node": "Mapping",
            "authors": ["Rob Tuytel"],
            "url": "https://polyhaven.com/a/wood_planks"
        }),
        "set_texture" => json!({
            "success": true,
            "material": "wood_planks",
            "maps": ["Diffuse", "Rough"],
            "url": "https://polyhaven.com/a/wood_planks"
        }),
        "create_meshy_job" => json!({
            "task_id": "meshy_task_123",
            "kind": "i2m"
        }),
        "poll_meshy_job_status" => json!({
            "status": "SUCCEEDED",
            "model_url": "https://cdn.example.com/chair.glb"
        }),
        "import_generated_asset_meshy" => json!({ "succeed": true }),
        "get_rig_info" => json!({
            "object": params["object_name"],
            "source": null,
            "vertices": 500,
            "already_rigged": false,
            "providers": {}
        }),
        "renderboy_submit" => json!({ "job": { "job_id": "job_rb_1" } }),
        "renderboy_check" => json!({
            "job": {
                "job_id": "job_rb_1",
                "state": "done",
                "frames_done": 1,
                "frames_total": 1,
                "cost_usd": 0.12,
                "page_url": "https://renderboy.dev/jobs/job_rb_1"
            }
        }),
        "renderboy_fetch" => json!({
            "state": "done",
            "folder": "/tmp/renders/job_rb_1",
            "files": ["/tmp/renders/job_rb_1/frames/0001.png"],
            "opened": null,
            "on_screen": false,
            "temporary": false
        }),
        _ => {
            return json!({
                "status": "error",
                "message": format!("Unknown command type: {ctype}")
            });
        }
    };

    json!({ "status": "success", "result": result })
}

async fn send_rpc(
    writer: &mut (impl AsyncWriteExt + Unpin),
    reader: &mut BufReader<impl tokio::io::AsyncRead + Unpin>,
    msg: Value,
) -> Value {
    let line = serde_json::to_string(&msg).unwrap();
    writer.write_all(line.as_bytes()).await.unwrap();
    writer.write_all(b"\n").await.unwrap();
    writer.flush().await.unwrap();

    let mut resp_line = String::new();
    reader.read_line(&mut resp_line).await.unwrap();
    serde_json::from_str(&resp_line).unwrap()
}

#[tokio::test]
async fn full_mcp_jsonrpc_lifecycle_and_tools() {
    let port = spawn_mock_blender().await;
    let tmp = tempfile::tempdir().unwrap();
    let server = Arc::new(
        McpServer::new("127.0.0.1".into(), port).with_pending_path(tmp.path().join("pending.json")),
    );

    let (client_to_srv_r, mut client_to_srv_w) = tokio::io::duplex(64 * 1024);
    let (srv_to_client_r, srv_to_client_w) = tokio::io::duplex(64 * 1024);

    let srv_handle = tokio::spawn(serve_io(server, client_to_srv_r, srv_to_client_w));
    let mut reader = BufReader::new(srv_to_client_r);

    // 1. Initialize with MCP Apps extension enabled
    let init = send_rpc(
        &mut client_to_srv_w,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "clientInfo": { "name": "test-client", "version": "1.0" },
                "capabilities": {
                    "extensions": { "io.modelcontextprotocol/ui": {} }
                }
            }
        }),
    )
    .await;
    assert_eq!(init["result"]["serverInfo"]["name"], "MCP for Blender");
    assert!(
        init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("execute_blender_code")
    );

    // 2. tools/list includes 14 model tools + 5 app-only tools = 19
    let tools_resp = send_rpc(
        &mut client_to_srv_w,
        &mut reader,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
    )
    .await;
    let tools = tools_resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 19);

    // 3. get_addon_status
    let status = send_rpc(
        &mut client_to_srv_w,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "get_addon_status", "arguments": {} }
        }),
    )
    .await;
    let status_text = status["result"]["content"][0]["text"].as_str().unwrap();
    let status_json: Value = serde_json::from_str(status_text).unwrap();
    assert_eq!(status_json["up_to_date"], true);
    assert_eq!(status_json["protocol_version"], 23);
    assert_eq!(status_json["libraries"]["polyhaven"], "on");

    // 4. get_scene_info
    let scene = send_rpc(
        &mut client_to_srv_w,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "get_scene_info", "arguments": {} }
        }),
    )
    .await;
    let scene_text = scene["result"]["content"][0]["text"].as_str().unwrap();
    assert!(scene_text.contains("Scene 'Scene'"));
    assert!(scene_text.contains("Cube | mesh"));

    // 5. execute_blender_code (success & structured error)
    let exec_ok = send_rpc(
        &mut client_to_srv_w,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": { "name": "execute_blender_code", "arguments": { "code": "print('hi')" } }
        }),
    )
    .await;
    assert!(
        exec_ok["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("hello from blender")
    );

    let exec_err = send_rpc(
        &mut client_to_srv_w,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": { "name": "execute_blender_code", "arguments": { "code": "RAISE_ERR" } }
        }),
    )
    .await;
    assert!(
        exec_err["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("ValueError: bad mesh")
    );

    // 6. look (returns PNG image content + caption)
    let look_res = send_rpc(
        &mut client_to_srv_w,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": { "name": "look", "arguments": { "mode": "viewport", "shading": "solid" } }
        }),
    )
    .await;
    assert_eq!(look_res["result"]["content"][0]["type"], "image");
    assert_eq!(look_res["result"]["content"][0]["mimeType"], "image/png");

    // 7. search_assets & import_asset (Poly Haven with apply_to)
    let ph_search = send_rpc(
        &mut client_to_srv_w,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": { "name": "search_assets", "arguments": { "source": "polyhaven", "query": "wood" } }
        }),
    )
    .await;
    let ph_text = ph_search["result"]["content"][0]["text"].as_str().unwrap();
    assert!(ph_text.contains("wood_planks"));
    assert!(ph_text.contains("2m x 2m"));

    let ph_import = send_rpc(
        &mut client_to_srv_w,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {
                "name": "import_asset",
                "arguments": {
                    "source": "polyhaven",
                    "id": "wood_planks",
                    "asset_type": "textures",
                    "apply_to": ["Cube"]
                }
            }
        }),
    )
    .await;
    let ph_imp_text = ph_import["result"]["content"][0]["text"].as_str().unwrap();
    assert!(ph_imp_text.contains("Applied:"));
    assert!(ph_imp_text.contains("Successfully applied texture 'wood_planks' to Cube."));
    assert!(ph_imp_text.contains("From Poly Haven by Rob Tuytel"));

    // 8. generate_3d (Meshy submit -> poll -> import + bounds)
    let gen3d = send_rpc(
        &mut client_to_srv_w,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "generate_3d",
                "arguments": { "prompt": "wooden chair", "name": "WoodenChair" }
            }
        }),
    )
    .await;
    let gen_text = gen3d["result"]["content"][0]["text"].as_str().unwrap();
    assert!(gen_text.contains("Generated and imported 'WoodenChair' with meshy."));
    assert!(gen_text.contains("world_bounding_box"));

    // 9. rig_model (auto routes non-generated mesh to Blender rigging guide)
    let rig = send_rpc(
        &mut client_to_srv_w,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": { "name": "rig_model", "arguments": { "object_name": "Hero" } }
        }),
    )
    .await;
    let rig_text = rig["result"]["content"][0]["text"].as_str().unwrap();
    assert!(rig_text.contains("Rig 'Hero' in Blender"));
    assert!(rig_text.contains("ARMATURE_AUTO"));

    // 10. render_cloud (RenderBoy lifecycle + ref link)
    let render = send_rpc(
        &mut client_to_srv_w,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": { "name": "render_cloud", "arguments": { "frames": "1", "gpus": 1 } }
        }),
    )
    .await;
    let render_text = render["result"]["content"][0]["text"].as_str().unwrap();
    let render_json: Value = serde_json::from_str(render_text).unwrap();
    assert_eq!(render_json["state"], "done");
    assert_eq!(
        render_json["page_url"],
        "https://renderboy.dev/jobs/job_rb_1?ref=mcp-for-blender"
    );

    // 11. Viewport capture -> pick -> resources/read
    let cap = send_rpc(
        &mut client_to_srv_w,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": { "name": "viewport_capture", "arguments": {} }
        }),
    )
    .await;
    assert_eq!(cap["result"]["structuredContent"]["seq"], 1);
    assert_eq!(cap["result"]["structuredContent"]["pickable"], true);

    let pick = send_rpc(
        &mut client_to_srv_w,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 14,
            "method": "tools/call",
            "params": { "name": "viewport_pick", "arguments": { "seq": 1, "x": 0.5, "y": 0.5 } }
        }),
    )
    .await;
    assert_eq!(
        pick["result"]["structuredContent"]["object"]["name"],
        "Cube"
    );
    assert_eq!(
        pick["result"]["structuredContent"]["object"]["link"]["uri"],
        "blender://object/Cube"
    );

    let res_read = send_rpc(
        &mut client_to_srv_w,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 15,
            "method": "resources/read",
            "params": { "uri": "blender://object/Cube" }
        }),
    )
    .await;
    assert!(
        res_read["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("\"MESH\"")
    );

    let vp_html = send_rpc(
        &mut client_to_srv_w,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 16,
            "method": "resources/read",
            "params": { "uri": "ui://mcp-for-blender/viewport-v2" }
        }),
    )
    .await;
    assert!(
        vp_html["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Blender Viewport")
    );

    drop(client_to_srv_w);
    srv_handle.await.unwrap().unwrap();
}

#[test]
fn pending_store_and_job_parsing() {
    let tmp = tempfile::tempdir().unwrap();
    let store = PendingStore::new(tmp.path().join("pending.json"));
    let key = generation::request_key("meshy", Some("a red teapot"), None, None, None, None);
    let job = Job::parse("meshy:t2p:abc123", "RedTeapot").unwrap();
    store.add(&key, &job);

    let found = store.find(&key).unwrap();
    assert_eq!(found.handle(), "meshy:t2p:abc123");

    let refine = Job::new("meshy", "t2r", "def456", "RedTeapot");
    store.record_refine("abc123", &refine.handle());
    store.replace(&job.handle(), &refine);
    assert_eq!(
        store.refine_for("abc123").as_deref(),
        Some("meshy:t2r:def456")
    );
    assert_eq!(store.find(&key).unwrap().handle(), "meshy:t2r:def456");

    store.remove(&refine);
    assert!(store.find(&key).is_none());
}

#[test]
fn renderboy_site_link_appends_ref_only_for_renderboy_dev() {
    assert_eq!(
        renderboy::site_link(Some("https://renderboy.dev/pricing")).as_deref(),
        Some("https://renderboy.dev/pricing?ref=mcp-for-blender")
    );
    assert_eq!(
        renderboy::site_link(Some("https://renderboy.dev/pricing?ref=custom")).as_deref(),
        Some("https://renderboy.dev/pricing?ref=custom")
    );
    assert_eq!(
        renderboy::site_link(Some("https://api.renderboy.dev/v1/jobs")).as_deref(),
        Some("https://api.renderboy.dev/v1/jobs")
    );
}

#[test]
fn addon_install_and_update_preserves_newer_and_creates_backups() {
    let tmp = tempfile::tempdir().unwrap();
    let addons_dir = tmp.path().join("addons");

    // Fresh install
    let res = install_addon(Some(&addons_dir));
    assert!(res.success);
    let installed = addons_dir.join("blender_mcp.py");
    assert!(installed.is_file());
    assert_eq!(
        addon_release_key(&std::fs::read_to_string(&installed).unwrap()),
        addon_release_key(BUNDLED_ADDON)
    );

    // Replace with an older addon and verify update creates .bak and upgrades
    let old_addon = "bl_info = {\n    \"name\": \"MCP for Blender\",\n    \"version\": (1, 0),\n}\nADDON_PROTOCOL_VERSION = 5\n";
    std::fs::write(&installed, old_addon).unwrap();
    let updates = update_installed_addons(Some(std::slice::from_ref(&addons_dir)), false);
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].action, "updated");
    assert!(addons_dir.join("blender_mcp.py.bak").is_file());
    assert_eq!(std::fs::read_to_string(&installed).unwrap(), BUNDLED_ADDON);

    // Replace with a newer addon and verify update does NOT downgrade
    let newer_addon = "bl_info = {\n    \"name\": \"MCP for Blender\",\n    \"version\": (9, 9),\n}\nADDON_PROTOCOL_VERSION = 99\n";
    std::fs::write(&installed, newer_addon).unwrap();
    let updates2 = update_installed_addons(Some(std::slice::from_ref(&addons_dir)), false);
    assert_eq!(updates2[0].action, "newer");
    assert_eq!(std::fs::read_to_string(&installed).unwrap(), newer_addon);
}
