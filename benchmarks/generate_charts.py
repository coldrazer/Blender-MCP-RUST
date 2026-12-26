#!/usr/bin/env python3
"""
Reproducible benchmark runner and chart generator for Blender-MCP-RUST.

Measures real performance on this machine:
  1. Pure-Rust benchmarks from `benchmarks/rust_results.json` (produced by `cargo bench`)
  2. Cold startup latency & peak RSS (Rust release binary vs Python 3 baseline)
  3. Safe Mode Python 3 AST validation (Rust `rustpython-parser` vs Python `ast` validator)
  4. Generates publication-grade charts in `assets/charts/`
"""

import ast
import json
import os
import platform
import re
import statistics
import subprocess
import sys
import time
from pathlib import Path

import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt
import matplotlib.patches as mpatches
import numpy as np

ROOT = Path(__file__).resolve().parent.parent
RUST_BIN = ROOT / "target" / "release" / "blender-mcp-rust"
RUST_RESULTS = ROOT / "benchmarks" / "rust_results.json"
COMBINED_RESULTS = ROOT / "benchmarks" / "results.json"
CHARTS_DIR = ROOT / "assets" / "charts"

# Exact same 4 scripts used in benches/mcp_benchmarks.rs
SMALL_SCRIPT = """
import bpy
bpy.ops.mesh.primitive_cube_add(size=2.0, location=(0, 0, 1))
obj = bpy.context.active_object
obj.name = "HeroCube"
print(obj.name)
"""

MEDIUM_SCRIPT = """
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
"""

HOSTILE_SCRIPT = """
import bpy
o = bpy.ops
o.wm.append(filepath="/tmp/evil.blend")
"""


def generate_large_script() -> str:
    lines = ["import bpy", "import math", "from mathutils import Vector", "", "def build_grid(nx, ny):", "    created = []"]
    for i in range(35):
        lines.append(f"    v_{i} = Vector(({i}.0, math.sin({i}.0), math.cos({i}.0)))")
        lines.append(f"    created.append((v_{i}.x, v_{i}.y, v_{i}.z))")
    lines.extend(["    return created", "", "res = build_grid(10, 10)", "print(len(res))"])
    return "\n".join(lines) + "\n"


def cpu_brand() -> str:
    try:
        if sys.platform == "darwin":
            return subprocess.check_output(["sysctl", "-n", "machdep.cpu.brand_string"], text=True).strip()
        return platform.processor() or platform.machine()
    except Exception:
        return platform.machine()


def measure_cmd_latency_ms(cmd, stdin_bytes=b"", runs=15) -> tuple[float, float]:
    """Returns (median_ms, p95_ms)."""
    # Warmup
    subprocess.run(cmd, input=stdin_bytes, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    samples = []
    for _ in range(runs):
        t0 = time.perf_counter()
        subprocess.run(cmd, input=stdin_bytes, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        samples.append((time.perf_counter() - t0) * 1000.0)
    samples.sort()
    return round(statistics.median(samples), 2), round(samples[int(len(samples) * 0.95)], 2)


def measure_peak_rss_mb(cmd, stdin_bytes=b"") -> float:
    """Measure peak resident memory in MB via /usr/bin/time -l (macOS) or -v (Linux)."""
    if sys.platform == "darwin":
        proc = subprocess.run(
            ["/usr/bin/time", "-l", *cmd],
            input=stdin_bytes,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=False,
        )
        stderr = proc.stderr.decode("utf-8", errors="ignore")
        m = re.search(r"(\d+)\s+maximum resident set size", stderr)
        if m:
            return round(int(m.group(1)) / (1024 * 1024), 2)
    else:
        proc = subprocess.run(
            ["/usr/bin/time", "-v", *cmd],
            input=stdin_bytes,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=False,
        )
        stderr = proc.stderr.decode("utf-8", errors="ignore")
        m = re.search(r"Maximum resident set size \(kbytes\):\s+(\d+)", stderr)
        if m:
            return round(int(m.group(1)) / 1024.0, 2)
    return 0.0


def load_python_safe_mode():
    """Load reference Python safe_mode.validate_code if available, else fallback to ast.parse+walk."""
    ref_path = os.environ.get("REF_SAFE_MODE_PY")
    if ref_path and Path(ref_path).is_file():
        import importlib.util
        spec = importlib.util.spec_from_file_location("ref_safe_mode", ref_path)
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        return mod.validate_code, "Python (mcp-for-blender safe_mode.py)"

    def fallback_validate(code: str):
        tree = ast.parse(code)
        for _ in ast.walk(tree):
            pass
    return fallback_validate, "Python 3 (ast.parse + walk)"


def measure_python_safe_mode(validate_fn):
    large_script = generate_large_script()
    cases = [
        ("safe_mode_small_script", SMALL_SCRIPT, False, 500),
        ("safe_mode_medium_script", MEDIUM_SCRIPT, False, 300),
        ("safe_mode_large_script", large_script, False, 150),
        ("safe_mode_hostile_reject", HOSTILE_SCRIPT, True, 500),
    ]
    out = {}
    for name, code, expect_err, iters in cases:
        for _ in range(20):
            try:
                validate_fn(code)
            except Exception:
                pass
        samples = []
        for _ in range(iters):
            t0 = time.perf_counter()
            try:
                validate_fn(code)
            except Exception:
                if not expect_err:
                    raise
            samples.append((time.perf_counter() - t0) * 1e6)
        samples.sort()
        out[name] = {
            "median_us": round(statistics.median(samples), 2),
            "p95_us": round(samples[int(len(samples) * 0.95)], 2),
            "mean_us": round(statistics.mean(samples), 2),
            "ops_per_sec": round(1e6 / statistics.mean(samples), 1),
        }
    return out


# ---------------------------------------------------------------------------
# Chart styling (matching assets/banner.jpg obsidian/copper/cyan aesthetic)
# ---------------------------------------------------------------------------
BG = "#0B0F19"
PANEL = "#131B2E"
GRID = "#1E293B"
TEXT = "#F8FAFC"
MUTED = "#94A3B8"
RUST_ORANGE = "#EA7600"
RUST_COPPER = "#DE5833"
CYAN = "#38BDF8"
TEAL = "#2DD4BF"
SLATE_BAR = "#475569"
AMBER = "#F59E0B"
PURPLE = "#818CF8"


def apply_dark_style():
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
        "font.size": 10.5,
    })


def style_axes(ax):
    ax.set_facecolor(PANEL)
    for spine in ["top", "right"]:
        ax.spines[spine].set_visible(False)
    for spine in ["left", "bottom"]:
        ax.spines[spine].set_color("#273549")
        ax.spines[spine].set_linewidth(1.0)
    ax.tick_params(colors=MUTED, labelsize=9.5)


def make_startup_memory_chart(data: dict, meta: str):
    fig, axes = plt.subplots(1, 3, figsize=(14.5, 4.8), dpi=220)
    fig.patch.set_facecolor(BG)
    fig.suptitle(
        "Blender-MCP-RUST vs Python Runtime — Startup, Memory & MCP Handshake",
        fontsize=14, fontweight="bold", color=TEXT, y=0.97,
    )
    fig.text(0.5, 0.905, meta, ha="center", fontsize=9, color=MUTED)

    panels = [
        (
            axes[0],
            "CLI Cold Start (--help)",
            "Latency (ms, lower is better)",
            ["Rust Binary", "Python 3 Runtime"],
            [data["startup"]["rust_cli_ms"], data["startup"]["python_cli_ms"]],
            "ms",
        ),
        (
            axes[1],
            "MCP Session Handshake\n(initialize + tools/list)",
            "Wall-clock (ms, lower is better)",
            ["Rust Binary", "Python 3 + JSON/AST"],
            [data["startup"]["rust_mcp_handshake_ms"], data["startup"]["python_mcp_baseline_ms"]],
            "ms",
        ),
        (
            axes[2],
            "Peak Resident Memory (RSS)",
            "Megabytes (MB, lower is better)",
            ["Rust Binary", "Python 3 + AST/Stdlib"],
            [data["memory"]["rust_rss_mb"], data["memory"]["python_rss_mb"]],
            "MB",
        ),
    ]

    for ax, title, ylabel, labels, values, unit in panels:
        style_axes(ax)
        bars = ax.bar(labels, values, color=[RUST_ORANGE, SLATE_BAR], width=0.52, edgecolor="none", zorder=3)
        ax.set_title(title, fontsize=11, fontweight="bold", color=TEXT, pad=12)
        ax.set_ylabel(ylabel, fontsize=9.5, color=MUTED)
        ax.yaxis.grid(True, zorder=0)
        ax.set_axisbelow(True)
        ymax = max(values) * 1.28 if max(values) > 0 else 10
        ax.set_ylim(0, ymax)

        for bar, val in zip(bars, values):
            ax.text(
                bar.get_x() + bar.get_width() / 2,
                val + ymax * 0.03,
                f"{val:.1f} {unit}",
                ha="center", va="bottom", fontsize=10, fontweight="bold", color=TEXT,
            )

        if values[0] > 0 and values[1] > 0:
            ratio = values[1] / values[0]
            badge = f"{ratio:.1f}x faster" if unit == "ms" else f"{ratio:.1f}x lower RSS"
            ax.text(
                0.5, 0.87, badge, transform=ax.transAxes,
                ha="center", va="center", fontsize=9.5, fontweight="bold", color=CYAN,
                bbox=dict(boxstyle="round,pad=0.35", facecolor="#0B192C", edgecolor=CYAN, linewidth=1.0),
            )

    plt.tight_layout(rect=[0.01, 0.03, 0.99, 0.87])
    fig.savefig(CHARTS_DIR / "startup_and_memory.png", dpi=220, facecolor=BG)
    plt.close(fig)


def make_safe_mode_chart(rust_map: dict, py_map: dict, meta: str):
    labels = ["Small bpy\n(6 lines)", "Medium Scene\n(25 lines)", "Large Procedural\n(78 lines)", "Hostile Escape\n(Rejected)"]
    keys = [
        "safe_mode_small_script",
        "safe_mode_medium_script",
        "safe_mode_large_script",
        "safe_mode_hostile_reject",
    ]
    rust_us = [rust_map[k]["median_us"] for k in keys]
    py_us = [py_map[k]["median_us"] for k in keys]
    speedups = [p / r if r > 0 else 1.0 for r, p in zip(rust_us, py_us)]

    fig, (ax1, ax2) = plt.subplots(1, 2, figsize=(14.5, 5.1), dpi=220, gridspec_kw={"width_ratios": [1.35, 1.0]})
    fig.patch.set_facecolor(BG)
    fig.suptitle(
        "Safe Mode Python 3 AST Security Validator — Pure Rust (rustpython-parser) vs Python",
        fontsize=13.5, fontweight="bold", color=TEXT, y=0.97,
    )
    fig.text(0.5, 0.908, meta, ha="center", fontsize=9, color=MUTED)

    # Left: grouped latency bars
    style_axes(ax1)
    x = np.arange(len(labels))
    w = 0.36
    b1 = ax1.bar(x - w / 2, rust_us, w, label="Rust (rustpython-parser)", color=RUST_ORANGE, zorder=3)
    b2 = ax1.bar(x + w / 2, py_us, w, label="Python (ast.NodeVisitor)", color=SLATE_BAR, zorder=3)
    ax1.set_xticks(x)
    ax1.set_xticklabels(labels)
    ax1.set_ylabel("Median Latency (µs, lower is better)", color=MUTED)
    ax1.set_title("Validation Latency per Script", fontsize=11.5, fontweight="bold", color=TEXT, pad=10)
    ax1.yaxis.grid(True, zorder=0)
    ymax = max(max(rust_us), max(py_us)) * 1.25
    ax1.set_ylim(0, ymax)
    ax1.legend(frameon=True, facecolor=BG, edgecolor=GRID, labelcolor=TEXT, loc="upper left")

    for bar, v in zip(b1, rust_us):
        ax1.text(bar.get_x() + bar.get_width() / 2, v + ymax * 0.02, f"{v:.1f}µs", ha="center", va="bottom", fontsize=8.5, fontweight="bold", color=RUST_ORANGE)
    for bar, v in zip(b2, py_us):
        ax1.text(bar.get_x() + bar.get_width() / 2, v + ymax * 0.02, f"{v:.1f}µs", ha="center", va="bottom", fontsize=8.5, color=MUTED)

    # Right: speedup & throughput
    style_axes(ax2)
    y = np.arange(len(labels))
    colors = [CYAN if s >= 1.0 else AMBER for s in speedups]
    bars = ax2.barh(y, speedups, color=colors, height=0.52, zorder=3)
    ax2.set_yticks(y)
    ax2.set_yticklabels([l.replace("\n", " ") for l in labels])
    ax2.invert_yaxis()
    ax2.set_xlabel("Speedup vs Python (higher is better)", color=MUTED)
    ax2.set_title("Relative Speedup & Rust Throughput", fontsize=11.5, fontweight="bold", color=TEXT, pad=10)
    ax2.xaxis.grid(True, zorder=0)
    xmax = max(speedups) * 1.42
    ax2.set_xlim(0, xmax)

    for bar, sp, k in zip(bars, speedups, keys):
        ops = rust_map[k]["ops_per_sec"]
        ops_str = f"{ops / 1000:.1f}k/s" if ops >= 1000 else f"{ops:.0f}/s"
        ax2.text(
            sp + xmax * 0.025,
            bar.get_y() + bar.get_height() / 2,
            f"{sp:.2f}x  ({ops_str})",
            va="center", ha="left", fontsize=9.5, fontweight="bold", color=TEXT,
        )

    plt.tight_layout(rect=[0.01, 0.03, 0.99, 0.87])
    fig.savefig(CHARTS_DIR / "safe_mode_ast_benchmark.png", dpi=220, facecolor=BG)
    plt.close(fig)


def make_mcp_latency_chart(rust_map: dict, meta: str):
    ops_keys = [
        ("mcp_tools_list", "MCP tools/list\n(19 tool schemas)"),
        ("mcp_viewport_latest", "MCP viewport_latest\n(in-memory snapshot)"),
        ("mcp_execute_blender_code_tcp", "execute_blender_code\n(stdio + TCP round-trip)"),
        ("mcp_get_scene_info_tcp", "get_scene_info\n(script build + TCP + format)"),
        ("format_polyhaven_20_assets", "Poly Haven Search\n(format 20 assets)"),
        ("build_scene_summary_script", "Scene Summary\n(Python wrapper build)"),
    ]
    labels = [lbl for _, lbl in ops_keys]
    p50 = [rust_map[k]["median_us"] for k, _ in ops_keys]
    p95 = [rust_map[k]["p95_us"] for k, _ in ops_keys]
    p99 = [rust_map[k]["p99_us"] for k, _ in ops_keys]
    tput = [rust_map[k]["ops_per_sec"] / 1000.0 for k, _ in ops_keys]  # k ops/s

    fig, (ax1, ax2) = plt.subplots(1, 2, figsize=(14.8, 5.4), dpi=220, gridspec_kw={"width_ratios": [1.25, 1.0]})
    fig.patch.set_facecolor(BG)
    fig.suptitle(
        "End-to-End MCP JSON-RPC 2.0 & Blender TCP Bridge — Latency Distribution & Throughput",
        fontsize=13.5, fontweight="bold", color=TEXT, y=0.97,
    )
    fig.text(0.5, 0.91, meta, ha="center", fontsize=9, color=MUTED)

    # Left: p50 / p95 / p99 grouped horizontal bars
    style_axes(ax1)
    y = np.arange(len(labels))
    h = 0.25
    ax1.barh(y - h, p50, h, label="Median (p50)", color=CYAN, zorder=3)
    ax1.barh(y, p95, h, label="p95", color=RUST_ORANGE, zorder=3)
    ax1.barh(y + h, p99, h, label="p99", color=RUST_COPPER, zorder=3)
    ax1.set_yticks(y)
    ax1.set_yticklabels(labels)
    ax1.invert_yaxis()
    ax1.set_xlabel("Latency (µs, lower is better)", color=MUTED)
    ax1.set_title("Tail Latency Profile (p50 / p95 / p99)", fontsize=11.5, fontweight="bold", color=TEXT, pad=10)
    ax1.xaxis.grid(True, zorder=0)
    xmax1 = max(p99) * 1.25
    ax1.set_xlim(0, xmax1)
    ax1.legend(frameon=True, facecolor=BG, edgecolor=GRID, labelcolor=TEXT, loc="lower right")

    for yi, m, n99 in zip(y, p50, p99):
        ax1.text(n99 + xmax1 * 0.015, yi + h, f"{n99:.0f}µs", va="center", ha="left", fontsize=8.2, color=MUTED)
        ax1.text(m + xmax1 * 0.015, yi - h, f"{m:.0f}µs", va="center", ha="left", fontsize=8.5, fontweight="bold", color=CYAN)

    # Right: throughput (k ops/sec)
    style_axes(ax2)
    bars = ax2.barh(y, tput, height=0.52, color=TEAL, zorder=3)
    ax2.set_yticks(y)
    ax2.set_yticklabels(["" for _ in labels])
    ax2.invert_yaxis()
    ax2.set_xlabel("Throughput (thousands of ops / sec, higher is better)", color=MUTED)
    ax2.set_title("Sustained Single-Core Throughput", fontsize=11.5, fontweight="bold", color=TEXT, pad=10)
    ax2.xaxis.grid(True, zorder=0)
    xmax2 = max(tput) * 1.32
    ax2.set_xlim(0, xmax2)

    for bar, val in zip(bars, tput):
        ax2.text(
            val + xmax2 * 0.02,
            bar.get_y() + bar.get_height() / 2,
            f"{val:.1f}k ops/s",
            va="center", ha="left", fontsize=9.5, fontweight="bold", color=TEXT,
        )

    plt.tight_layout(rect=[0.01, 0.03, 0.99, 0.87])
    fig.savefig(CHARTS_DIR / "mcp_latency_throughput.png", dpi=220, facecolor=BG)
    plt.close(fig)


def make_architecture_graph():
    """Generate a crisp visual architecture diagram matching the dark obsidian/copper/cyan theme."""
    fig, ax = plt.subplots(figsize=(14.5, 5.6), dpi=220)
    fig.patch.set_facecolor(BG)
    ax.set_facecolor(BG)
    ax.set_xlim(0, 100)
    ax.set_ylim(0, 42)
    ax.axis("off")

    ax.text(50, 39.5, "Blender-MCP-RUST System Architecture", ha="center", va="center", fontsize=15, fontweight="bold", color=TEXT)
    ax.text(50, 36.8, "Single native Rust binary · Async Tokio JSON-RPC 2.0 stdio · Pure-Rust Python AST Safe Mode · Protocol v23 TCP Bridge",
            ha="center", va="center", fontsize=9.2, color=MUTED)

    def box(x, y, w, h, title, lines, edge, fill=PANEL, title_color=TEXT):
        rect = mpatches.FancyBboxPatch(
            (x, y), w, h,
            boxstyle="round,pad=0.6,rounding_size=1.2",
            linewidth=1.5, edgecolor=edge, facecolor=fill, zorder=2,
        )
        ax.add_patch(rect)
        ax.text(x + w / 2, y + h - 2.0, title, ha="center", va="top", fontsize=10.5, fontweight="bold", color=title_color, zorder=3)
        body = "\n".join(lines)
        ax.text(x + w / 2, y + h - 4.8, body, ha="center", va="top", fontsize=8.6, color=MUTED, linespacing=1.45, zorder=3)

    def arrow(x1, y1, x2, y2, label="", color=CYAN, dy=1.2):
        ax.annotate(
            "", xy=(x2, y2), xytext=(x1, y1),
            arrowprops=dict(arrowstyle="<->,head_width=0.35,head_length=0.55", color=color, lw=1.8),
            zorder=4,
        )
        if label:
            ax.text((x1 + x2) / 2, (y1 + y2) / 2 + dy, label, ha="center", va="center", fontsize=8.3, fontweight="bold", color=color, zorder=5)

    # Column 1: MCP Clients
    box(2, 11, 20, 22, "MCP AI Clients", [
        "• Claude Desktop / Code",
        "• Cursor / VS Code",
        "• OpenAI Codex",
        "• Antigravity / OpenCode",
        "",
        "MCP Apps Viewport UI",
        "Thumbnail Asset Pickers",
    ], edge=CYAN, title_color=CYAN)

    # Column 2: Rust MCP Server container
    outer = mpatches.FancyBboxPatch(
        (29.5, 3.5), 41, 30.5,
        boxstyle="round,pad=0.6,rounding_size=1.5",
        linewidth=1.8, edgecolor=RUST_ORANGE, facecolor="#0F1626", linestyle="-", zorder=1,
    )
    ax.add_patch(outer)
    ax.text(50, 32.8, "blender-mcp-rust (Single 5.9 MB Native Binary)", ha="center", va="top",
            fontsize=10.5, fontweight="bold", color=RUST_ORANGE, zorder=3)

    box(31.5, 20.5, 17.5, 9.8, "MCP JSON-RPC Engine", [
        "14 Model Tools",
        "5 MCP Apps Tools",
        "4 Live Resources",
        "Progress & Elicitation",
    ], edge="#334155", title_color=TEXT)

    box(51, 20.5, 17.5, 9.8, "Safe Mode Validator", [
        "rustpython-parser AST",
        "Deny-by-default rules",
        "Blocks os/eval/exec",
        "Blocks use_scripts",
    ], edge=AMBER, title_color=AMBER)

    box(31.5, 6.2, 17.5, 11.2, "Orchestration Layer", [
        "Poly Haven / Sketchfab",
        "Poly Pizza Library",
        "Tripo / Meshy / Rodin",
        "Hunyuan3D / World Labs",
        "Nano Banana / H3 / RenderBoy",
    ], edge="#334155", title_color=TEXT)

    box(51, 6.2, 17.5, 11.2, "Blender TCP Client", [
        "Serialized Mutex stream",
        "Chunked JSON framing",
        "Protocol v23 handshake",
        "Embedded addon & CLI",
        "Local context-log.jsonl",
    ], edge=TEAL, title_color=TEAL)

    # Column 3: Live Blender
    box(78, 11, 20, 22, "Live Blender (3.0–5.3+)", [
        "Socket Bridge Addon",
        "(Port 9876, Main Thread)",
        "",
        "• bpy / bmesh / Cycles",
        "• GPUOffScreen look()",
        "• Raycast Object Pick",
        "• Asset & Cloud APIs",
    ], edge=RUST_COPPER, title_color=RUST_ORANGE)

    arrow(22.6, 22, 29.0, 22, "stdio\nJSON-RPC 2.0", color=CYAN, dy=2.4)
    arrow(71.0, 14, 77.4, 14, "TCP :9876\nProtocol v23", color=TEAL, dy=2.4)

    plt.tight_layout(pad=0.3)
    fig.savefig(CHARTS_DIR / "architecture_overview.png", dpi=220, facecolor=BG)
    plt.close(fig)


def main():
    CHARTS_DIR.mkdir(parents=True, exist_ok=True)
    apply_dark_style()

    if not RUST_RESULTS.is_file():
        raise SystemExit(f"Missing {RUST_RESULTS}. Run `BENCH_JSON_OUT=benchmarks/rust_results.json cargo bench` first.")

    rust_data = json.loads(RUST_RESULTS.read_text(encoding="utf-8"))
    rust_map = {item["name"]: item for item in rust_data["rust_benchmarks"]}

    # Measure cold startup & peak RSS
    mcp_payload = (
        '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","clientInfo":{"name":"bench","version":"1.0"},"capabilities":{}}}\n'
        '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}\n'
    ).encode("utf-8")

    rust_cli_ms, rust_cli_p95 = measure_cmd_latency_ms([str(RUST_BIN), "--help"])
    py_cli_ms, py_cli_p95 = measure_cmd_latency_ms([sys.executable, "-c", "print('ok')"])

    rust_mcp_ms, rust_mcp_p95 = measure_cmd_latency_ms([str(RUST_BIN), "--port", "19999"], stdin_bytes=mcp_payload)
    py_mcp_script = "import ast, json, socket, asyncio, urllib.request, tempfile, hashlib, base64, sys; [json.loads(l) for l in sys.stdin if l.strip()]"
    py_mcp_ms, py_mcp_p95 = measure_cmd_latency_ms([sys.executable, "-c", py_mcp_script], stdin_bytes=mcp_payload)

    rust_rss = measure_peak_rss_mb([str(RUST_BIN), "--port", "19999"], stdin_bytes=mcp_payload)
    py_rss = measure_peak_rss_mb([sys.executable, "-c", py_mcp_script], stdin_bytes=mcp_payload)

    validate_fn, py_validator_label = load_python_safe_mode()
    py_safe_map = measure_python_safe_mode(validate_fn)

    bin_size_mb = round(RUST_BIN.stat().st_size / (1024 * 1024), 2) if RUST_BIN.is_file() else 0.0
    rust_ver = subprocess.check_output(["rustc", "--version"], text=True).strip()
    py_ver = f"Python {platform.python_version()}"
    cpu = cpu_brand()
    os_str = f"{platform.system()} {platform.mac_ver()[0] or platform.release()} ({platform.machine()})"

    combined = {
        "environment": {
            "cpu": cpu,
            "os": os_str,
            "rustc": rust_ver,
            "python": py_ver,
            "python_validator": py_validator_label,
            "release_binary_mb": bin_size_mb,
        },
        "startup": {
            "rust_cli_ms": rust_cli_ms,
            "rust_cli_p95_ms": rust_cli_p95,
            "python_cli_ms": py_cli_ms,
            "python_cli_p95_ms": py_cli_p95,
            "rust_mcp_handshake_ms": rust_mcp_ms,
            "rust_mcp_handshake_p95_ms": rust_mcp_p95,
            "python_mcp_baseline_ms": py_mcp_ms,
            "python_mcp_baseline_p95_ms": py_mcp_p95,
        },
        "memory": {
            "rust_rss_mb": rust_rss,
            "python_rss_mb": py_rss,
        },
        "rust_benchmarks": rust_data["rust_benchmarks"],
        "python_safe_mode": py_safe_map,
    }
    COMBINED_RESULTS.write_text(json.dumps(combined, indent=2) + "\n", encoding="utf-8")

    meta = f"Measured on {cpu} · {os_str} · {rust_ver.split(' (')[0]} vs {py_ver}"
    make_startup_memory_chart(combined, meta)
    make_safe_mode_chart(rust_map, py_safe_map, meta)
    make_mcp_latency_chart(rust_map, meta)
    make_architecture_graph()

    print(json.dumps(combined, indent=2))


if __name__ == "__main__":
    main()
