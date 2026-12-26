//! Extended E2E tests covering OpenAI picker elicitation, Meshy v1 preview->refine,
//! Tripo/Hunyuan/Rodin/WorldLabs/Media/Rigging flows, RenderBoy error & resume paths,
//! non-Apps tool filtering, and JSONC config handling.

use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use blender_mcp_rust::mcp::serve_io;
use blender_mcp_rust::mcp::server::McpServer;
use blender_mcp_rust::setup_cli::read_json_config;

async fn spawn_rich_mock_blender() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let meshy_polls = Arc::new(AtomicUsize::new(0));

    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let polls = Arc::clone(&meshy_polls);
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
                    let resp = handle_rich_cmd(&cmd, &polls);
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

fn handle_rich_cmd(cmd: &Value, meshy_polls: &AtomicUsize) -> Value {
    let ctype = cmd.get("type").and_then(Value::as_str).unwrap_or("");
    let params = cmd.get("params").cloned().unwrap_or_else(|| json!({}));

    let result = match ctype {
        "get_addon_info" => json!({
            "addon_version": [2, 11, 0],
            "protocol_version": 23,
            "blender_version": "5.3.0",
            "capabilities": ["get_addon_info", "execute_code", "list_scene_items", "pick_viewport_object"],
            "premium_generators": [],
            "premium_media": []
        }),
        "get_meshy_status" | "get_tripo_status" | "get_hunyuan3d_status" | "get_hyper3d_status" => {
            json!({ "enabled": true })
        }
        "get_worldlabs_status" => json!({ "enabled": true }),
        "get_media_status" => json!({
            "image": { "enabled": true, "mode": "OWN_KEY" },
            "video": { "enabled": true, "mode": "OWN_KEY" }
        }),
        "search_polyhaven_assets" => json!({
            "query": params["query"],
            "total_count": 2,
            "returned_count": 2,
            "assets": [
                { "id": "brick_wall", "name": "Brick Wall", "type": "textures", "url": "https://polyhaven.com/a/brick_wall" },
                { "id": "stone_floor", "name": "Stone Floor", "type": "textures", "url": "https://polyhaven.com/a/stone_floor" }
            ]
        }),
        "get_polyhaven_asset_preview" => json!({
            "image_data": "iVBORw0KGgo=",
            "format": "png"
        }),
        "search_sketchfab_models" => json!({
            "results": [{
                "uid": "sf_abc",
                "name": "Retro Car",
                "user": { "username": "artist1" },
                "license": { "label": "CC Attribution" },
                "faceCount": 4200,
                "isDownloadable": true
            }]
        }),
        "download_sketchfab_model" => json!({
            "success": true,
            "imported_objects": ["RetroCar"],
            "dimensions": [4.2, 1.8, 1.4],
            "normalized": true,
            "scale_applied": 0.5
        }),
        "search_polypizza_models" => json!({
            "total": 1,
            "results": [{
                "ID": "pp_chair",
                "Title": "Lowpoly Chair",
                "Creator": "Quaternius",
                "Licence": "CC0",
                "Tri Count": 320,
                "Category": "Furniture & Decor",
                "Animated": false
            }]
        }),
        "download_polypizza_model" => json!({
            "success": true,
            "imported_objects": ["LowpolyChair"],
            "title": "Lowpoly Chair",
            "tri_count": 320,
            "licence": "CC0"
        }),
        // Meshy v1 two-stage preview -> refine chaining
        "create_meshy_job" => json!({ "task_id": "prev_001", "kind": "t2p" }),
        "poll_meshy_job_status" => {
            let kind = params["kind"].as_str().unwrap_or("");
            meshy_polls.fetch_add(1, Ordering::Relaxed);
            if kind == "t2p" {
                json!({ "status": "SUCCEEDED" })
            } else {
                json!({ "status": "SUCCEEDED", "model_url": "https://cdn.meshy.ai/refined.glb" })
            }
        }
        "refine_meshy_job" => json!({ "task_id": "ref_002" }),
        "import_generated_asset_meshy" => json!({ "succeed": true }),
        // Tripo own key
        "create_tripo_job" => json!({ "task_id": "tripo_t1" }),
        "poll_tripo_job_status" => {
            json!({ "status": "success", "model_url": "https://tripo.ai/m.glb" })
        }
        "import_generated_asset_tripo" => json!({ "succeed": true }),
        // World Labs Atlas
        "create_worldlabs_job" => json!({ "job_id": "wl_99", "kind": "atl" }),
        "poll_worldlabs_job" => json!({ "status": "SUCCEEDED" }),
        "import_worldlabs_world" => json!({
            "name": "Courtyard",
            "quality": "standard",
            "splats": "Courtyard_Splats",
            "viewpoint": [0, 0, 1.6],
            "view_direction": "+Y",
            "world_bounding_box": [[-10, -10, 0], [10, 10, 5]]
        }),
        // Rigging via Tripo
        "get_rig_info" => json!({
            "object": "HeroMesh",
            "source": "tripo",
            "vertices": 3200,
            "already_rigged": false,
            "providers": { "tripo": { "enabled": true } }
        }),
        "create_rig_job" => json!({ "job_id": "rig_77", "kind": "tripo", "input": "task" }),
        "poll_rig_job" => json!({ "status": "SUCCEEDED" }),
        "import_rig_result" => json!({
            "original": "HeroMesh",
            "armature": "HeroMesh_Rig",
            "bones": 52,
            "bone_names": ["Hips", "Spine", "Head"],
            "mesh": "HeroMesh_Rigged",
            "world_bounding_box": [[-0.4, -0.2, 0.0], [0.4, 0.2, 1.8]]
        }),
        // RenderBoy resume + structured OOM error
        "renderboy_submit" => json!({
            "error": {
                "code": "OUT_OF_MEMORY",
                "message": "Scene exceeded 32 GiB RAM.",
                "fix": "Retry with memory_gib=64."
            }
        }),
        "renderboy_resume" => json!({ "job_id": "job_resumed_1" }),
        "renderboy_check" => {
            if params["job_id"].as_str() == Some("rbsub_lost") {
                json!({ "error": { "code": "NOT_FOUND", "message": "gone" } })
            } else {
                json!({
                    "job": {
                        "job_id": "job_resumed_1",
                        "state": "cancelled",
                        "frames_done": 0,
                        "frames_total": 10,
                        "cost_usd": 0.05,
                        "resumable": true,
                        "page_url": "https://renderboy.dev/jobs/job_resumed_1"
                    }
                })
            }
        }
        "execute_code" => json!({ "executed": true, "result": "ok\n" }),
        _ => {
            return json!({ "status": "error", "message": format!("Unknown command type: {ctype}") });
        }
    };
    json!({ "status": "success", "result": result })
}

async fn send_line(w: &mut (impl AsyncWriteExt + Unpin), msg: &Value) {
    let s = serde_json::to_string(msg).unwrap();
    w.write_all(s.as_bytes()).await.unwrap();
    w.write_all(b"\n").await.unwrap();
    w.flush().await.unwrap();
}

async fn read_msg(r: &mut BufReader<impl tokio::io::AsyncRead + Unpin>) -> Value {
    let mut line = String::new();
    r.read_line(&mut line).await.unwrap();
    serde_json::from_str(&line).unwrap()
}

#[tokio::test]
async fn non_apps_client_sees_14_tools_and_safe_mode_enforces_flows() {
    let port = spawn_rich_mock_blender().await;
    let tmp = tempfile::tempdir().unwrap();
    let server = Arc::new(
        McpServer::new("127.0.0.1".into(), port).with_pending_path(tmp.path().join("pending.json")),
    );
    let (c2s_r, mut c2s_w) = tokio::io::duplex(64 * 1024);
    let (s2c_r, s2c_w) = tokio::io::duplex(64 * 1024);
    let handle = tokio::spawn(serve_io(server, c2s_r, s2c_w));
    let mut reader = BufReader::new(s2c_r);

    // Initialize WITHOUT MCP Apps extension
    send_line(
        &mut c2s_w,
        &json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "protocolVersion": "2025-03-26", "clientInfo": { "name": "plain" }, "capabilities": {} }
        }),
    )
    .await;
    let _ = read_msg(&mut reader).await;

    send_line(
        &mut c2s_w,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
    )
    .await;
    let list = read_msg(&mut reader).await;
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 14);

    // Meshy v1 preview -> refine -> import chaining
    send_line(
        &mut c2s_w,
        &json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": { "name": "generate_3d", "arguments": { "prompt": "rusty sword", "provider": "meshy", "name": "Sword" } }
        }),
    )
    .await;
    let meshy_res = read_msg(&mut reader).await;
    assert!(
        meshy_res["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Generated and imported 'Sword' with meshy.")
    );

    // Tripo own-key generation
    send_line(
        &mut c2s_w,
        &json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": { "name": "generate_3d", "arguments": { "prompt": "goblin", "provider": "tripo", "name": "Goblin" } }
        }),
    )
    .await;
    let tripo_res = read_msg(&mut reader).await;
    assert!(
        tripo_res["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Generated and imported 'Goblin' with tripo.")
    );

    // World Labs Atlas generation
    send_line(
        &mut c2s_w,
        &json!({
            "jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": { "name": "generate_gaussian_world", "arguments": { "prompt": "sunlit courtyard", "name": "Courtyard" } }
        }),
    )
    .await;
    let wl_res = read_msg(&mut reader).await;
    assert!(
        wl_res["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("World Labs Atlas (standard)")
    );

    // Rigging via Tripo service
    send_line(
        &mut c2s_w,
        &json!({
            "jsonrpc": "2.0", "id": 6, "method": "tools/call",
            "params": { "name": "rig_model", "arguments": { "object_name": "HeroMesh" } }
        }),
    )
    .await;
    let rig_res = read_msg(&mut reader).await;
    assert!(
        rig_res["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Rigged 'HeroMesh' with tripo: armature 'HeroMesh_Rig' (52 bones")
    );

    // Sketchfab & Poly Pizza search + import + Poly Haven thumbnail previews
    send_line(
        &mut c2s_w,
        &json!({
            "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": { "name": "search_assets", "arguments": { "source": "polyhaven", "query": "brick", "previews": 1 } }
        }),
    )
    .await;
    let ph_prev = read_msg(&mut reader).await;
    assert_eq!(ph_prev["result"]["content"].as_array().unwrap().len(), 2);
    assert_eq!(ph_prev["result"]["content"][1]["type"], "image");

    send_line(
        &mut c2s_w,
        &json!({
            "jsonrpc": "2.0", "id": 8, "method": "tools/call",
            "params": { "name": "import_asset", "arguments": { "source": "sketchfab", "id": "sf_abc", "target_size": 4.2 } }
        }),
    )
    .await;
    let sf_imp = read_msg(&mut reader).await;
    assert!(
        sf_imp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Size normalized: scale factor 0.500000")
    );

    send_line(
        &mut c2s_w,
        &json!({
            "jsonrpc": "2.0", "id": 9, "method": "tools/call",
            "params": { "name": "search_assets", "arguments": { "source": "polypizza", "category": "furniture", "licence": "CC0" } }
        }),
    )
    .await;
    let pp_search = read_msg(&mut reader).await;
    assert!(
        pp_search["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Lowpoly Chair (ID: pp_chair)")
    );

    // RenderBoy structured OOM error + resume + Lost upload recovery
    send_line(
        &mut c2s_w,
        &json!({
            "jsonrpc": "2.0", "id": 10, "method": "tools/call",
            "params": { "name": "render_cloud", "arguments": { "frames": "1-10" } }
        }),
    )
    .await;
    let rb_oom = read_msg(&mut reader).await;
    assert_eq!(rb_oom["result"]["isError"], true);
    assert!(
        rb_oom["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("OUT_OF_MEMORY")
    );

    send_line(
        &mut c2s_w,
        &json!({
            "jsonrpc": "2.0", "id": 11, "method": "tools/call",
            "params": { "name": "render_cloud", "arguments": { "job": "job_resumed_1", "resume": true, "max_spend_usd": 5.0 } }
        }),
    )
    .await;
    let rb_resumed = read_msg(&mut reader).await;
    let rb_json: Value =
        serde_json::from_str(rb_resumed["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(rb_json["state"], "cancelled");
    assert!(rb_json["next"].as_str().unwrap().contains("resume=True"));

    send_line(
        &mut c2s_w,
        &json!({
            "jsonrpc": "2.0", "id": 12, "method": "tools/call",
            "params": { "name": "render_cloud", "arguments": { "job": "rbsub_lost" } }
        }),
    )
    .await;
    let rb_lost = read_msg(&mut reader).await;
    assert_eq!(rb_lost["result"]["isError"], true);
    assert!(
        rb_lost["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Blender restarted")
    );

    drop(c2s_w);
    handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn openai_visual_asset_picker_elicitation_roundtrip() {
    let port = spawn_rich_mock_blender().await;
    let server = Arc::new(McpServer::new("127.0.0.1".into(), port));
    let (c2s_r, mut c2s_w) = tokio::io::duplex(64 * 1024);
    let (s2c_r, s2c_w) = tokio::io::duplex(64 * 1024);
    let handle = tokio::spawn(serve_io(server, c2s_r, s2c_w));
    let mut reader = BufReader::new(s2c_r);

    // Initialize advertising openai/elicitation form capability
    send_line(
        &mut c2s_w,
        &json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "clientInfo": { "name": "codex" },
                "capabilities": {
                    "extensions": { "openai/elicitation": { "form": {} } }
                }
            }
        }),
    )
    .await;
    let _ = read_msg(&mut reader).await;

    // Trigger search_assets; server sends openai/elicitation/create back to client!
    send_line(
        &mut c2s_w,
        &json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "search_assets", "arguments": { "source": "polyhaven", "query": "stone" } }
        }),
    )
    .await;

    let elicit_req = read_msg(&mut reader).await;
    assert_eq!(elicit_req["method"], "openai/elicitation/create");
    let srv_req_id = elicit_req["id"].clone();

    // Client responds choosing "stone_floor"
    send_line(
        &mut c2s_w,
        &json!({
            "jsonrpc": "2.0",
            "id": srv_req_id,
            "result": { "action": "accept", "content": { "asset": "stone_floor" } }
        }),
    )
    .await;

    let tool_resp = read_msg(&mut reader).await;
    assert_eq!(tool_resp["id"], 2);
    let txt = tool_resp["result"]["content"][0]["text"].as_str().unwrap();
    assert!(txt.contains("user picked this Poly Haven result"));
    assert!(txt.contains("Stone Floor"));

    drop(c2s_w);
    handle.await.unwrap().unwrap();
}

#[test]
fn setup_cli_reads_jsonc_and_rejects_invalid_json() {
    let tmp = tempfile::tempdir().unwrap();
    let ok_path = tmp.path().join("mcp.jsonc");
    std::fs::write(
        &ok_path,
        "{\n  // comment\n  \"mcpServers\": { \"a\": { \"command\": \"echo\" }, },\n}\n",
    )
    .unwrap();
    let (map, had_comments) = read_json_config(&ok_path).unwrap();
    assert!(had_comments);
    assert!(map.contains_key("mcpServers"));

    let bad_path = tmp.path().join("bad.json");
    std::fs::write(&bad_path, "{ not valid json").unwrap();
    assert!(read_json_config(&bad_path).is_err());
}
