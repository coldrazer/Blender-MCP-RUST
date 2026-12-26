//! Reproducible pure-Rust benchmark suite for Blender-MCP-RUST.
//!
//! Run with:
//!   cargo bench
//!
//! Outputs summary statistics (median, p95, p99, throughput) to stdout and
//! optionally writes machine-readable JSON when `BENCH_JSON_OUT=<path>` is set.

use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Instant;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use blender_mcp_rust::assets_lib::{format_polyhaven_search, polypizza_category_id};
use blender_mcp_rust::blender_scripts::{self, RESULT_MARKER};
use blender_mcp_rust::mcp::serve_io;
use blender_mcp_rust::mcp::server::McpServer;
use blender_mcp_rust::safe_mode;
use blender_mcp_rust::setup_cli::strip_jsonc;

const SMALL_SCRIPT: &str = r#"
import bpy
bpy.ops.mesh.primitive_cube_add(size=2.0, location=(0, 0, 1))
obj = bpy.context.active_object
obj.name = "HeroCube"
print(obj.name)
"#;

const MEDIUM_SCRIPT: &str = r#"
import bpy
import math
from mathutils import Vector

def create_pillar(name, x, y, height=3.0, radius=0.35):
    bpy.ops.mesh.primitive_cylinder_add(vertices=24, radius=radius, depth=height, location=(x, y, height / 2.0))
    col = bpy.context.active_object
    col.name = name
    mat = bpy.data.materials.new(name=f"{name}_Mat")
    mat.use_nodes = True
    bsdf = next(n for n in mat.node_tree.nodes if n.type == "BSDF_PRINCIPLED")
    bsdf.inputs["Base Color"].default_value = (0.82, 0.78, 0.72, 1.0)
    bsdf.inputs["Roughness"].default_value = 0.45
    col.data.materials.append(mat)
    return col

for idx in range(8):
    angle = idx * (2.0 * math.pi / 8.0)
    px = math.cos(angle) * 4.0
    py = math.sin(angle) * 4.0
    p = create_pillar(f"Pillar_{idx}", px, py)
    dist = Vector((px, py, 0.0)).length
    print(p.name, round(dist, 3))
"#;

const HOSTILE_SCRIPT: &str = r#"
import bpy
o = bpy.ops
o.wm.append(filepath="/tmp/evil.blend")
"#;

fn generate_large_script() -> String {
    let mut s = String::from("import bpy\nimport math\nfrom mathutils import Vector\n\n");
    s.push_str("def build_grid(nx, ny):\n    created = []\n");
    for i in 0..35 {
        s.push_str(&format!(
            "    v_{i} = Vector(({i}.0, math.sin({i}.0), math.cos({i}.0)))\n\
             \x20   created.append((v_{i}.x, v_{i}.y, v_{i}.z))\n"
        ));
    }
    s.push_str("    return created\n\nres = build_grid(10, 10)\nprint(len(res))\n");
    s
}

#[derive(Debug, Clone)]
struct Stats {
    name: String,
    iterations: usize,
    median_us: f64,
    p95_us: f64,
    p99_us: f64,
    mean_us: f64,
    ops_per_sec: f64,
}

impl Stats {
    fn from_samples(name: &str, mut samples_us: Vec<f64>) -> Self {
        samples_us.sort_by(|a, b| a.total_cmp(b));
        let n = samples_us.len();
        let median_us = samples_us[n / 2];
        let p95_us = samples_us[((n as f64 * 0.95) as usize).min(n - 1)];
        let p99_us = samples_us[((n as f64 * 0.99) as usize).min(n - 1)];
        let mean_us = samples_us.iter().sum::<f64>() / n as f64;
        let ops_per_sec = if mean_us > 0.0 {
            1_000_000.0 / mean_us
        } else {
            0.0
        };
        Self {
            name: name.to_string(),
            iterations: n,
            median_us,
            p95_us,
            p99_us,
            mean_us,
            ops_per_sec,
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "iterations": self.iterations,
            "median_us": (self.median_us * 100.0).round() / 100.0,
            "p95_us": (self.p95_us * 100.0).round() / 100.0,
            "p99_us": (self.p99_us * 100.0).round() / 100.0,
            "mean_us": (self.mean_us * 100.0).round() / 100.0,
            "ops_per_sec": (self.ops_per_sec * 10.0).round() / 10.0,
        })
    }
}

fn bench_sync<F: FnMut()>(name: &str, warmup: usize, iterations: usize, mut f: F) -> Stats {
    for _ in 0..warmup {
        f();
    }
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let t0 = Instant::now();
        f();
        samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
    }
    Stats::from_samples(name, samples)
}

async fn spawn_fast_mock_blender() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(8192);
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
                    let resp = match cmd.get("type").and_then(Value::as_str).unwrap_or("") {
                        "get_addon_info" => json!({
                            "status": "success",
                            "result": {
                                "addon_version": [2, 11, 0],
                                "protocol_version": 23,
                                "blender_version": "4.3.2",
                                "capabilities": ["get_addon_info", "execute_code", "get_scene_info"],
                                "premium_generators": [],
                                "premium_media": []
                            }
                        }),
                        "execute_code" => {
                            let code = cmd["params"]["code"].as_str().unwrap_or("");
                            if code.contains("object_counts") {
                                let summary = json!({
                                    "header": {
                                        "scene": "Scene",
                                        "object_counts": { "mesh": 12 },
                                        "selected": ["Cube"],
                                        "selected_count": 1,
                                        "active": "Cube",
                                        "mode": "OBJECT"
                                    },
                                    "lines": ["Cube | mesh | at (0, 0, 0) | size 2x2x2"],
                                    "total": 12,
                                    "shown": 1
                                });
                                json!({ "status": "success", "result": { "executed": true, "result": format!("{RESULT_MARKER}{summary}\n") } })
                            } else {
                                json!({ "status": "success", "result": { "executed": true, "result": "ok\n" } })
                            }
                        }
                        _ => json!({ "status": "success", "result": {} }),
                    };
                    let bytes = serde_json::to_vec(&resp).unwrap();
                    if sock.write_all(&bytes).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    port
}

async fn bench_mcp_roundtrips() -> Vec<Stats> {
    let port = spawn_fast_mock_blender().await;
    let server = Arc::new(McpServer::new("127.0.0.1".into(), port));
    let (c2s_r, mut c2s_w) = tokio::io::duplex(256 * 1024);
    let (s2c_r, s2c_w) = tokio::io::duplex(256 * 1024);
    let srv_handle = tokio::spawn(serve_io(server, c2s_r, s2c_w));
    let mut reader = BufReader::new(s2c_r);

    let rpc = |id: u64, method: &str, params: Value| {
        serde_json::to_string(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }))
        .unwrap()
    };

    // Initialize once
    let init_line = rpc(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-03-26",
            "clientInfo": { "name": "bench", "version": "1.0" },
            "capabilities": { "extensions": { "io.modelcontextprotocol/ui": {} } }
        }),
    );
    c2s_w.write_all(init_line.as_bytes()).await.unwrap();
    c2s_w.write_all(b"\n").await.unwrap();
    c2s_w.flush().await.unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();

    // Helper for async RPC benchmarks
    let mut results = Vec::new();
    let mut req_id = 10u64;

    for (label, method, params, iters) in [
        ("mcp_tools_list", "tools/list", json!({}), 1000usize),
        (
            "mcp_viewport_latest",
            "tools/call",
            json!({ "name": "viewport_latest", "arguments": { "since": 0 } }),
            1000usize,
        ),
        (
            "mcp_execute_blender_code_tcp",
            "tools/call",
            json!({ "name": "execute_blender_code", "arguments": { "code": "print('ok')" } }),
            500usize,
        ),
        (
            "mcp_get_scene_info_tcp",
            "tools/call",
            json!({ "name": "get_scene_info", "arguments": {} }),
            500usize,
        ),
    ] {
        // Warmup
        for _ in 0..20 {
            req_id += 1;
            let payload = rpc(req_id, method, params.clone());
            c2s_w.write_all(payload.as_bytes()).await.unwrap();
            c2s_w.write_all(b"\n").await.unwrap();
            c2s_w.flush().await.unwrap();
            line.clear();
            reader.read_line(&mut line).await.unwrap();
        }
        let mut samples = Vec::with_capacity(iters);
        for _ in 0..iters {
            req_id += 1;
            let payload = rpc(req_id, method, params.clone());
            let t0 = Instant::now();
            c2s_w.write_all(payload.as_bytes()).await.unwrap();
            c2s_w.write_all(b"\n").await.unwrap();
            c2s_w.flush().await.unwrap();
            line.clear();
            reader.read_line(&mut line).await.unwrap();
            samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
        }
        results.push(Stats::from_samples(label, samples));
    }

    drop(c2s_w);
    let _ = srv_handle.await;
    results
}

fn main() {
    let large_script = generate_large_script();
    let mut stats = Vec::new();

    // 1. Safe Mode AST validation benchmarks
    stats.push(bench_sync("safe_mode_small_script", 50, 2000, || {
        assert!(safe_mode::validate_code(SMALL_SCRIPT).is_ok());
    }));
    stats.push(bench_sync("safe_mode_medium_script", 50, 1000, || {
        assert!(safe_mode::validate_code(MEDIUM_SCRIPT).is_ok());
    }));
    stats.push(bench_sync("safe_mode_large_script", 20, 400, || {
        assert!(safe_mode::validate_code(&large_script).is_ok());
    }));
    stats.push(bench_sync("safe_mode_hostile_reject", 50, 2000, || {
        assert!(safe_mode::validate_code(HOSTILE_SCRIPT).is_err());
    }));

    // 2. Poly Haven / Poly Pizza / JSONC / Script wrapper benchmarks
    let ph_payload = json!({
        "query": "wood",
        "total_count": 50,
        "returned_count": 20,
        "assets": (0..20).map(|i| json!({
            "id": format!("wood_planks_{i}"),
            "name": format!("Wood Planks {i}"),
            "type": "textures",
            "url": format!("https://polyhaven.com/a/wood_planks_{i}"),
            "authors": ["Rob Tuytel"],
            "category": "Wood/Planks",
            "tags": ["wood", "planks", "floor", "brown"],
            "dimensions_mm": [2000, 2000],
            "downloads": 10000 + i
        })).collect::<Vec<_>>()
    });
    stats.push(bench_sync("format_polyhaven_20_assets", 50, 2000, || {
        let out = format_polyhaven_search(&ph_payload, None, None, None).unwrap();
        assert!(!out.listing.is_empty());
    }));
    stats.push(bench_sync("polypizza_category_lookup", 100, 5000, || {
        assert_eq!(
            polypizza_category_id(Some(&json!("Furniture & Decor"))).unwrap(),
            Some(4)
        );
    }));
    let sample_jsonc = r#"{
        // MCP server config
        "mcpServers": {
            "blender": { "command": "/usr/local/bin/blender-mcp-rust", "args": [] }, /* trailing */
        },
    }"#;
    stats.push(bench_sync("strip_jsonc_config", 100, 5000, || {
        let out = strip_jsonc(sample_jsonc);
        assert!(out.contains("blender-mcp-rust"));
    }));
    stats.push(bench_sync("build_scene_summary_script", 50, 2000, || {
        let code = blender_scripts::build(
            blender_scripts::SCENE_SUMMARY,
            &json!({ "limit": 20, "fields": ["location", "size"] }),
        );
        assert!(code.contains("ARGS"));
    }));

    // 3. End-to-end async MCP JSON-RPC + loopback TCP Blender benchmarks
    let rt = tokio::runtime::Runtime::new().unwrap();
    stats.extend(rt.block_on(bench_mcp_roundtrips()));

    println!(
        "\n{:<34} {:>8} {:>10} {:>10} {:>10} {:>12}",
        "Benchmark", "Iters", "Median µs", "p95 µs", "p99 µs", "Ops / sec"
    );
    println!("{}", "-".repeat(90));
    for s in &stats {
        println!(
            "{:<34} {:>8} {:>10.2} {:>10.2} {:>10.2} {:>12.1}",
            s.name, s.iterations, s.median_us, s.p95_us, s.p99_us, s.ops_per_sec
        );
    }

    if let Ok(out_path) = std::env::var("BENCH_JSON_OUT") {
        let payload = json!({
            "rust_benchmarks": stats.iter().map(Stats::to_json).collect::<Vec<_>>()
        });
        std::fs::write(&out_path, serde_json::to_string_pretty(&payload).unwrap()).unwrap();
        eprintln!("Wrote benchmark JSON to {out_path}");
    }
}
