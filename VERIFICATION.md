# Verification Log

Independent verification runs for Blender MCP RUST. Each entry records what
was actually run, on what, and what came back.

## 2026 12 26, Linux verification run

### Environment

| Item | Value |
| --- | --- |
| Test host OS | Ubuntu 26.04 LTS, x86_64 |
| Test host size | 1 vCPU, 1.6 GB RAM |
| Blender | 5.0.1, installed from the Ubuntu apt archive |
| Rust toolchain for the binary build | rustc 1.99.1, cargo 1.99.1 |
| Binary under test | blender-mcp-rust 0.1.0, 7.0 MB, release profile with LTO |
| Code under test | commit 5cf19ee on main |

The release binary was compiled on a separate Linux build machine and copied
to the test host, rather than compiled on the test host itself. The test host
is small enough that a full LTO release compile there would have been slow
and memory constrained. Everything after that point ran on the test host
against its own Blender install.

### Test suite

Command: `cargo test --release`

Result: 29 passed, 0 failed.

| Suite | Passed |
| --- | --- |
| Unit tests in src | 11 |
| Security Safe Mode tests | 11 |
| Integration tests | 4 |
| Extended integration tests | 3 |
| Doc tests | 0 |

### MCP handshake check

A live stdio session against the release binary answered `initialize` and
`tools/list`. The tools list returned exactly 14 tools:

get_addon_status, get_scene_info, execute_blender_code, look, search_assets,
import_asset, generate_3d, rig_model, generate_gaussian_world, generate_image,
generate_video, render_cloud, disable_telemetry, record_trajectory_feedback.

### Live Blender smoke test

Command on the test host: `python3 scripts/live_blender_smoke.py`

Result: exit code 0, passed against Blender 5.0.1.

```text
LIVE BLENDER SMOKE TEST PASSED against Blender 5.0.1!
  - get_addon_status: protocol=23, safe_mode=True
  - execute_blender_code: created RustLiveSphere in real Blender
  - get_scene_info: verified RustLiveSphere at (1.0, 2.0, 3.0)
  - Safe Mode: blocked `import os` before reaching Blender
```

What that proves, step by step:

1. The bundled addon loads inside a real Blender and speaks protocol 23.
2. Safe Mode reports itself on in the live session.
3. Code sent through the MCP server created a real object named
   RustLiveSphere inside Blender.
4. A scene query through the same server found that object at the exact
   location the creation code used, (1.0, 2.0, 3.0).
5. A hostile script using `import os` was rejected by Safe Mode before any
   byte of it reached Blender.

### Still unverified by this run

The benchmark numbers in the README were measured on Apple M5 Ultra with
Blender 5.3 on macOS. This Linux run does not reproduce or confirm those
numbers. It confirms correctness on Linux with Blender 5.0.1 only.

## 2026 12 26, Castle render through the MCP

A full castle scene was built through the MCP server and rendered in
Blender on 2026 12 26, reported by the project owner with the render
itself as evidence. The image is published in this repo at
`assets/gallery/castle_render.png` and shown in the README gallery
section.

The scene shows nine stone towers with slate conical roofs and red
flags, lit windows, a drawbridge over a moat with reflections, pine
trees, rolling hills, and low sun shadows. It exercises the creative
end of the pipeline that the smoke test does not: sustained scene
building through MCP tool calls, materials and lighting, and a final
Blender render.

Provenance note: this entry began as an owner report plus the render
image. It has since been upgraded to independently verified, see the
next section.

### Independent inspection of castle.blend

The scene file itself, `examples/castle.blend` in this repo, was
opened cold on a separate Linux host running Blender 5.0.1, with
automatic script execution disabled, and inspected directly. A file
saved from Blender 5.3 opened in 5.0.1 without errors.

What the inspection found, against the build report:

| Claim | In the file |
| --- | --- |
| 674 objects built | 674 mesh objects, plus 4 lights and 1 camera, 679 total |
| Cycles render | Render engine is Cycles |
| 1600 by 900 | Resolution 1600 by 900 at 100 percent |
| 64 samples | Cycles samples 64 |
| Denoised | Denoising on |
| AgX | View transform AgX |
| CastleCamera framing the scene | Scene camera is named CastleCamera |
| Portcullis, shield, well, drawbridge | Objects matching each name are present |

Materials in the file number 16, and the named object samples match
the reported build: curtain walls and watchtowers, the gatehouse,
the central keep, the moat and bridge, and the surrounding landscape.

Verdict: the castle build report is verified against the actual
scene file, not just the rendered image.
