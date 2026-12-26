#!/usr/bin/env python3
"""
Live Blender E2E benchmark suite for Blender-MCP-RUST.

Spawns a real local Blender instance running the installed Blender bridge addon
and drives it end-to-end through the installed `blender-mcp-rust` native binary
over MCP JSON-RPC 2.0 stdio <-> TCP :port <-> live Blender `bpy` main thread.

Outputs:
  - benchmarks/live_blender_results.json
  - assets/charts/live_blender_benchmark.png
"""

import json
import os
import platform
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt
import numpy as np

ROOT = Path(__file__).resolve().parent.parent
OUT_JSON = ROOT / "benchmarks" / "live_blender_results.json"
OUT_CHART = ROOT / "assets" / "charts" / "live_blender_benchmark.png"
ADDON_PY = ROOT / "addon" / "blender_mcp_rust.py"

BG = "#0B0F19"
PANEL = "#131B2E"
GRID = "#1E293B"
TEXT = "#F8FAFC"
MUTED = "#94A3B8"
RUST_ORANGE = "#EA7600"
RUST_COPPER = "#DE5833"
CYAN = "#38BDF8"
TEAL = "#2DD4BF"
AMBER = "#F59E0B"


def find_blender() -> str:
    found = shutil.which("blender")
    if found:
        return found
    mac = Path("/Applications/Blender.app/Contents/MacOS/Blender")
    if mac.is_file():
        return str(mac)
    raise SystemExit("Blender executable not found on this machine.")


def find_rust_bin() -> str:
    found = shutil.which("blender-mcp-rust")
    if found:
        return found
    local = ROOT / "target" / "release" / "blender-mcp-rust"
    if local.is_file():
        return str(local)
    raise SystemExit("blender-mcp-rust binary not found. Run `cargo install --path .` first.")


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def cpu_brand() -> str:
    try:
        if sys.platform == "darwin":
            return subprocess.check_output(["sysctl", "-n", "machdep.cpu.brand_string"], text=True).strip()
        return platform.processor() or platform.machine()
    except Exception:
        return platform.machine()


def start_live_blender(blender_exe: str, port: int) -> tuple[subprocess.Popen, str]:
    bootstrap = f"""
import importlib.util, queue, threading, time, bpy

spec = importlib.util.spec_from_file_location("blender_mcp_rust_bench", {str(ADDON_PY)!r})
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
mod.register()

srv = mod.BlenderMCPRustServer(host="127.0.0.1", port={port})
# Event-driven main-thread wakeup so benchmark measures true bpy + TCP latency
wake = threading.Event()
orig_put = srv._cmd_queue.put
def waking_put(item):
    orig_put(item)
    wake.set()
srv._cmd_queue.put = waking_put

srv.start()
print("BENCH_BLENDER_READY " + bpy.app.version_string, flush=True)

deadline = time.monotonic() + 180.0
while time.monotonic() < deadline and srv.running:
    wake.wait(timeout=0.05)
    wake.clear()
    srv._drain_queue()
srv.stop()
"""
    tf = tempfile.NamedTemporaryFile("w", suffix=".py", delete=False)
    tf.write(bootstrap)
    tf.close()
    proc = subprocess.Popen(
        [blender_exe, "--background", "--factory-startup", "--python", tf.name],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    deadline = time.monotonic() + 25.0
    while time.monotonic() < deadline:
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.5):
                return proc, tf.name
        except OSError:
            time.sleep(0.1)
    proc.terminate()
    raise SystemExit("Timed out waiting for live Blender to listen.")


class McpClient:
    def __init__(self, rust_bin: str, port: int, safe_mode: bool):
        env = {**os.environ, "BLENDER_MCP_SAFE_MODE": "1" if safe_mode else "0"}
        self.proc = subprocess.Popen(
            [rust_bin, "--host", "127.0.0.1", "--port", str(port)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=env,
        )
        self._id = 0
        self.call("initialize", {
            "protocolVersion": "2025-03-26",
            "clientInfo": {"name": "live-bench", "version": "1.0"},
            "capabilities": {},
        })

    def call(self, method: str, params: dict) -> dict:
        self._id += 1
        req = {"jsonrpc": "2.0", "id": self._id, "method": method, "params": params}
        self.proc.stdin.write(json.dumps(req) + "\n")
        self.proc.stdin.flush()
        line = self.proc.stdout.readline()
        if not line:
            stderr = self.proc.stderr.read()
            raise RuntimeError(f"MCP server closed unexpectedly: {stderr}")
        return json.loads(line)

    def close(self):
        try:
            self.proc.stdin.close()
            self.proc.wait(timeout=5)
        except Exception:
            self.proc.kill()


def bench_case(client: McpClient, name: str, label: str, method: str, params_fn, warmup: int, iters: int, verify_fn=None) -> dict:
    for i in range(warmup):
        resp = client.call(method, params_fn(i))
        if verify_fn:
            verify_fn(resp)

    samples_ms = []
    for i in range(iters):
        p = params_fn(warmup + i)
        t0 = time.perf_counter()
        resp = client.call(method, p)
        elapsed_ms = (time.perf_counter() - t0) * 1000.0
        if verify_fn:
            verify_fn(resp)
        samples_ms.append(elapsed_ms)

    samples_ms.sort()
    n = len(samples_ms)
    median = statistics.median(samples_ms)
    mean = statistics.mean(samples_ms)
    p95 = samples_ms[min(n - 1, int(n * 0.95))]
    p99 = samples_ms[min(n - 1, int(n * 0.99))]
    ops_s = 1000.0 / mean if mean > 0 else 0.0
    return {
        "name": name,
        "label": label,
        "iterations": n,
        "median_ms": round(median, 3),
        "mean_ms": round(mean, 3),
        "p95_ms": round(p95, 3),
        "p99_ms": round(p99, 3),
        "ops_per_sec": round(ops_s, 1),
    }


def make_live_chart(data: dict):
    plt.rcParams.update({
        "figure.facecolor": BG,
        "axes.facecolor": PANEL,
        "axes.edgecolor": GRID,
        "axes.labelcolor": TEXT,
        "text.color": TEXT,
        "xtick.color": MUTED,
        "ytick.color": MUTED,
        "grid.color": GRID,
        "grid.linestyle": "--",
        "grid.alpha": 0.6,
        "font.sans-serif": ["Inter", "DejaVu Sans", "Helvetica", "Arial"],
        "font.size": 10.0,
    })

    benches = data["benchmarks"]
    labels = [b["label"] for b in benches]
    p50 = [b["median_ms"] for b in benches]
    p95 = [b["p95_ms"] for b in benches]
    p99 = [b["p99_ms"] for b in benches]
    tput = [b["ops_per_sec"] for b in benches]

    fig, (ax1, ax2) = plt.subplots(1, 2, figsize=(15.2, 6.4), dpi=220, gridspec_kw={"width_ratios": [1.3, 1.0]})
    fig.patch.set_facecolor(BG)

    env = data["environment"]
    fig.suptitle(
        f"Live Blender {env['blender_version']} End-to-End MCP Benchmarks (Installed Native Binary)",
        fontsize=14, fontweight="bold", color=TEXT, y=0.972,
    )
    fig.text(
        0.5, 0.922,
        f"Measured live on {env['cpu']} · {env['os']} · {env['rust_binary_version']} ↔ Blender {env['blender_version']} (Protocol v23)",
        ha="center", fontsize=9.2, color=MUTED,
    )

    for ax in (ax1, ax2):
        ax.set_facecolor(PANEL)
        for sp in ("top", "right"):
            ax.spines[sp].set_visible(False)
        for sp in ("left", "bottom"):
            ax.spines[sp].set_color("#273549")
        ax.tick_params(colors=MUTED, labelsize=9.2)

    y = np.arange(len(labels))
    h = 0.25
    ax1.barh(y - h, p50, h, label="Median (p50)", color=CYAN, zorder=3)
    ax1.barh(y, p95, h, label="p95", color=RUST_ORANGE, zorder=3)
    ax1.barh(y + h, p99, h, label="p99", color=RUST_COPPER, zorder=3)
    ax1.set_yticks(y)
    ax1.set_yticklabels(labels)
    ax1.invert_yaxis()
    ax1.set_xlabel("End-to-End Latency (ms, lower is better)", color=MUTED)
    ax1.set_title("Real Blender bpy + TCP + MCP Latency", fontsize=11.5, fontweight="bold", color=TEXT, pad=10)
    ax1.xaxis.grid(True, zorder=0)
    xmax1 = max(p99) * 1.28
    ax1.set_xlim(0, xmax1)
    ax1.legend(frameon=True, facecolor=BG, edgecolor=GRID, labelcolor=TEXT, loc="lower right")

    for yi, m, n99 in zip(y, p50, p99):
        ax1.text(m + xmax1 * 0.015, yi - h, f"{m:.2f}ms", va="center", ha="left", fontsize=8.3, fontweight="bold", color=CYAN)
        ax1.text(n99 + xmax1 * 0.015, yi + h, f"{n99:.2f}ms", va="center", ha="left", fontsize=8.0, color=MUTED)

    colors = [AMBER if "Safe Mode Block" in b["label"] else TEAL for b in benches]
    bars = ax2.barh(y, tput, height=0.55, color=colors, zorder=3)
    ax2.set_yticks(y)
    ax2.set_yticklabels(["" for _ in labels])
    ax2.invert_yaxis()
    ax2.set_xlabel("Live Operations / sec (higher is better)", color=MUTED)
    ax2.set_title("Sustained Live Blender Throughput", fontsize=11.5, fontweight="bold", color=TEXT, pad=10)
    ax2.xaxis.grid(True, zorder=0)
    ax2.set_xscale("log")
    ax2.set_xlim(10, max(tput) * 4.5)

    for bar, val in zip(bars, tput):
        lbl = f"{val / 1000:.1f}k ops/s" if val >= 1000 else f"{val:.0f} ops/s"
        ax2.text(
            val * 1.15,
            bar.get_y() + bar.get_height() / 2,
            lbl,
            va="center", ha="left", fontsize=9.0, fontweight="bold", color=TEXT,
        )

    plt.tight_layout(rect=[0.01, 0.02, 0.99, 0.89])
    OUT_CHART.parent.mkdir(parents=True, exist_ok=True)
    fig.savefig(OUT_CHART, dpi=220, facecolor=BG)
    plt.close(fig)


def main():
    blender_exe = find_blender()
    rust_bin = find_rust_bin()
    rust_ver = subprocess.check_output([rust_bin, "--version"], text=True).strip()
    port = free_port()

    print(f"Starting live Blender ({blender_exe}) on 127.0.0.1:{port}...")
    blender_proc, script_path = start_live_blender(blender_exe, port)
    results = []

    try:
        # Phase A: Safe Mode OFF (raw live Blender throughput)
        client_raw = McpClient(rust_bin, port, safe_mode=False)
        status_resp = client_raw.call("tools/call", {"name": "get_addon_status", "arguments": {}})
        status_json = json.loads(status_resp["result"]["content"][0]["text"])
        blender_ver = status_json["blender_version"]
        print(f"Connected to live Blender {blender_ver} via {rust_bin} ({rust_ver})")

        results.append(bench_case(
            client_raw,
            "live_exec_noop_raw",
            "execute_blender_code\n(noop print, Safe Mode OFF)",
            "tools/call",
            lambda _: {"name": "execute_blender_code", "arguments": {"code": "print('ping')"}},
            warmup=10, iters=120,
            verify_fn=lambda r: assert_contains(r["result"]["content"][0]["text"], "ping"),
        ))

        results.append(bench_case(
            client_raw,
            "live_resource_object_read",
            "resources/read\n(blender://object/Cube)",
            "resources/read",
            lambda _: {"uri": "blender://object/Cube"},
            warmup=10, iters=120,
            verify_fn=lambda r: assert_contains(r["result"]["contents"][0]["text"], '"MESH"'),
        ))

        results.append(bench_case(
            client_raw,
            "live_get_scene_info_default",
            "get_scene_info\n(depsgraph + world AABB)",
            "tools/call",
            lambda _: {"name": "get_scene_info", "arguments": {}},
            warmup=5, iters=80,
            verify_fn=lambda r: assert_contains(r["result"]["content"][0]["text"], "Scene 'Scene'"),
        ))

        results.append(bench_case(
            client_raw,
            "live_get_scene_info_topology",
            "get_scene_info\n(full bmesh topology + mats)",
            "tools/call",
            lambda _: {"name": "get_scene_info", "arguments": {"fields": ["location", "size", "topology", "materials", "settings"]}},
            warmup=5, iters=60,
            verify_fn=lambda r: assert_contains(r["result"]["content"][0]["text"], "quads"),
        ))

        results.append(bench_case(
            client_raw,
            "live_bmesh_procedural_256",
            "bmesh Procedural Mesh\n(grid 16x16 + normals + link)",
            "tools/call",
            lambda i: {
                "name": "execute_blender_code",
                "arguments": {
                    "code": (
                        "import bpy, bmesh\n"
                        "bm = bmesh.new()\n"
                        "bmesh.ops.create_grid(bm, x_segments=16, y_segments=16, size=1.0)\n"
                        "mesh = bpy.data.meshes.get('BenchGrid') or bpy.data.meshes.new('BenchGrid')\n"
                        "bm.to_mesh(mesh)\n"
                        "bm.free()\n"
                        "print(len(mesh.polygons))\n"
                    )
                },
            },
            warmup=5, iters=80,
            verify_fn=lambda r: assert_contains(r["result"]["content"][0]["text"], "256"),
        ))

        results.append(bench_case(
            client_raw,
            "live_pbr_shader_graph",
            "PBR Principled BSDF\n(node lookup + shader edit)",
            "tools/call",
            lambda i: {
                "name": "execute_blender_code",
                "arguments": {
                    "code": (
                        "import bpy\n"
                        "mat = bpy.data.materials.get('BenchPBR') or bpy.data.materials.new('BenchPBR')\n"
                        "mat.use_nodes = True\n"
                        "bsdf = next(n for n in mat.node_tree.nodes if n.type == 'BSDF_PRINCIPLED')\n"
                        f"bsdf.inputs['Roughness'].default_value = {(i % 10) / 10.0}\n"
                        "bsdf.inputs['Base Color'].default_value = (0.85, 0.42, 0.12, 1.0)\n"
                        "print(mat.name)\n"
                    )
                },
            },
            warmup=5, iters=80,
            verify_fn=lambda r: assert_contains(r["result"]["content"][0]["text"], "BenchPBR"),
        ))

        results.append(bench_case(
            client_raw,
            "live_primitive_create_delete",
            "Mesh Primitive Create+Delete\n(bpy.ops icosphere lifecycle)",
            "tools/call",
            lambda i: {
                "name": "execute_blender_code",
                "arguments": {
                    "code": (
                        "import bpy\n"
                        "bpy.ops.mesh.primitive_ico_sphere_add(subdivisions=2, location=(1, 2, 3))\n"
                        "obj = bpy.context.active_object\n"
                        "name = obj.name\n"
                        "bpy.data.objects.remove(obj, do_unlink=True)\n"
                        "print(name)\n"
                    )
                },
            },
            warmup=5, iters=60,
            verify_fn=lambda r: assert_contains(r["result"]["content"][0]["text"], "Icosphere"),
        ))

        results.append(bench_case(
            client_raw,
            "live_get_addon_status",
            "get_addon_status\n(handshake + 10 status probes)",
            "tools/call",
            lambda _: {"name": "get_addon_status", "arguments": {}},
            warmup=3, iters=40,
            verify_fn=lambda r: assert_contains(r["result"]["content"][0]["text"], '"up_to_date": true'),
        ))
        client_raw.close()

        # Phase B: Safe Mode ON (measure real AST guard overhead + hostile short-circuit)
        client_safe = McpClient(rust_bin, port, safe_mode=True)
        results.append(bench_case(
            client_safe,
            "live_exec_noop_safe_mode",
            "execute_blender_code\n(noop print, Safe Mode ON)",
            "tools/call",
            lambda _: {"name": "execute_blender_code", "arguments": {"code": "print('ping')"}},
            warmup=10, iters=120,
            verify_fn=lambda r: assert_contains(r["result"]["content"][0]["text"], "ping"),
        ))

        results.append(bench_case(
            client_safe,
            "live_safe_mode_hostile_block",
            "Safe Mode Block (Rust AST)\n(hostile import os rejected)",
            "tools/call",
            lambda _: {"name": "execute_blender_code", "arguments": {"code": "import os\nos.system('id')"}},
            warmup=10, iters=200,
            verify_fn=lambda r: assert_contains(r["result"]["content"][0]["text"], "Rejected by safe mode"),
        ))
        client_safe.close()

        # Reorder cleanly so Safe Mode comparisons sit together
        order = [
            "live_safe_mode_hostile_block",
            "live_exec_noop_raw",
            "live_exec_noop_safe_mode",
            "live_resource_object_read",
            "live_pbr_shader_graph",
            "live_bmesh_procedural_256",
            "live_get_scene_info_default",
            "live_get_scene_info_topology",
            "live_primitive_create_delete",
            "live_get_addon_status",
        ]
        by_name = {r["name"]: r for r in results}
        ordered = [by_name[k] for k in order]

        payload = {
            "environment": {
                "cpu": cpu_brand(),
                "os": f"{platform.system()} {platform.mac_ver()[0] or platform.release()} ({platform.machine()})",
                "blender_version": blender_ver,
                "rust_binary": rust_bin,
                "rust_binary_version": rust_ver,
            },
            "benchmarks": ordered,
        }
        OUT_JSON.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
        make_live_chart(payload)

        print(f"\n{'Live Blender 5.3 Benchmark':<34} {'Iters':>6} {'p50 ms':>9} {'p95 ms':>9} {'p99 ms':>9} {'Ops/sec':>10}")
        print("-" * 84)
        for r in ordered:
            print(f"{r['name']:<34} {r['iterations']:>6} {r['median_ms']:>9.3f} {r['p95_ms']:>9.3f} {r['p99_ms']:>9.3f} {r['ops_per_sec']:>10.1f}")
        print(f"\nSaved JSON -> {OUT_JSON}")
        print(f"Saved Chart -> {OUT_CHART}")
    finally:
        blender_proc.terminate()
        try:
            blender_proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            blender_proc.kill()
        try:
            os.remove(script_path)
        except OSError:
            pass


def assert_contains(text: str, needle: str):
    if needle not in text:
        raise AssertionError(f"Expected {needle!r} in response: {text[:300]}")


if __name__ == "__main__":
    main()
