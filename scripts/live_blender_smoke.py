#!/usr/bin/env python3
"""
Live Blender E2E smoke test for Blender-MCP-RUST.

Starts a real Blender instance running `addon/blender_mcp_rust.py` on an
ephemeral port, launches the compiled Rust release binary `blender-mcp-rust`,
and exercises real MCP JSON-RPC 2.0 tool calls (`initialize`, `get_addon_status`,
`get_scene_info`, `execute_blender_code` creating geometry, and verifying the
new object exists inside real Blender!).
"""

import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RUST_BIN = ROOT / "target" / "release" / "blender-mcp-rust"
ADDON_PY = ROOT / "addon" / "blender_mcp_rust.py"


def find_blender() -> str | None:
    if shutil.which("blender"):
        return shutil.which("blender")
    mac = Path("/Applications/Blender.app/Contents/MacOS/Blender")
    if mac.is_file():
        return str(mac)
    return None


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def main() -> int:
    blender = find_blender()
    if not blender:
        print("Blender not installed; skipping live smoke test.")
        return 0
    if not RUST_BIN.is_file():
        print(f"Release binary missing at {RUST_BIN}; run `cargo build --release` first.")
        return 1

    port = free_port()
    # Small bootstrap script executed inside real Blender (background mode) that
    # loads addon/blender_mcp_rust.py and pumps its command queue for the smoke test.
    bootstrap = f"""
import importlib.util, time, bpy

spec = importlib.util.spec_from_file_location("blender_mcp_rust_live", {str(ADDON_PY)!r})
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
mod.register()

srv = mod.BlenderMCPRustServer(host="127.0.0.1", port={port})
srv.start()
print("LIVE_BLENDER_READY", flush=True)

deadline = time.monotonic() + 25.0
while time.monotonic() < deadline and srv.running:
    srv._drain_queue()
    time.sleep(0.01)
srv.stop()
"""
    with tempfile.NamedTemporaryFile("w", suffix=".py", delete=False) as tf:
        tf.write(bootstrap)
        script_path = tf.name

    blender_proc = subprocess.Popen(
        [blender, "--background", "--factory-startup", "--python", script_path],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )

    try:
        # Wait for Blender socket server to listen
        ready = False
        deadline = time.monotonic() + 20.0
        while time.monotonic() < deadline:
            try:
                with socket.create_connection(("127.0.0.1", port), timeout=0.5):
                    ready = True
                    break
            except OSError:
                time.sleep(0.15)
        if not ready:
            print("Timed out waiting for live Blender socket server.")
            return 1

        # Launch compiled Rust MCP server pointed at live Blender
        requests = [
            {
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"protocolVersion": "2025-03-26", "clientInfo": {"name": "live-smoke"}, "capabilities": {}},
            },
            {
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {"name": "get_addon_status", "arguments": {}},
            },
            {
                "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                "params": {
                    "name": "execute_blender_code",
                    "arguments": {
                        "code": "import bpy\nbpy.ops.mesh.primitive_ico_sphere_add(location=(1, 2, 3))\nbpy.context.active_object.name = 'RustLiveSphere'\nprint('CREATED', bpy.context.active_object.name)"
                    },
                },
            },
            {
                "jsonrpc": "2.0", "id": 4, "method": "tools/call",
                "params": {"name": "get_scene_info", "arguments": {"query": "RustLiveSphere"}},
            },
            {
                "jsonrpc": "2.0", "id": 5, "method": "tools/call",
                "params": {"name": "execute_blender_code", "arguments": {"code": "import os\nos.system('echo nope')"}},
            },
        ]

        env = {**os.environ, "BLENDER_MCP_SAFE_MODE": "1"}
        mcp = subprocess.Popen(
            [str(RUST_BIN), "--host", "127.0.0.1", "--port", str(port)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=env,
        )
        responses = {}
        for req in requests:
            mcp.stdin.write(json.dumps(req) + "\n")
            mcp.stdin.flush()
            line = mcp.stdout.readline()
            assert line, "MCP server closed stdout prematurely"
            resp = json.loads(line)
            responses[resp["id"]] = resp
        mcp.stdin.close()
        mcp.wait(timeout=10)

        status_json = json.loads(responses[2]["result"]["content"][0]["text"])
        assert status_json["up_to_date"] is True, status_json
        assert status_json["protocol_version"] == 23, status_json
        assert status_json["safe_mode"] is True, status_json
        blender_ver = status_json["blender_version"]

        exec_text = responses[3]["result"]["content"][0]["text"]
        assert "CREATED RustLiveSphere" in exec_text, exec_text

        scene_text = responses[4]["result"]["content"][0]["text"]
        assert "RustLiveSphere | mesh | at (1.0, 2.0, 3.0)" in scene_text, scene_text

        blocked_text = responses[5]["result"]["content"][0]["text"]
        assert "Rejected by safe mode" in blocked_text, blocked_text

        print(f"LIVE BLENDER SMOKE TEST PASSED against Blender {blender_ver}!")
        print(f"  - get_addon_status: protocol={status_json['protocol_version']}, safe_mode=True")
        print(f"  - execute_blender_code: created RustLiveSphere in real Blender")
        print(f"  - get_scene_info: verified RustLiveSphere at (1.0, 2.0, 3.0)")
        print(f"  - Safe Mode: blocked `import os` before reaching Blender")
        return 0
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


if __name__ == "__main__":
    raise SystemExit(main())
