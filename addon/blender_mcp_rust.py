# SPDX-License-Identifier: Apache-2.0
# Standalone Apache-2.0 Blender bridge addon for Blender-MCP-RUST (protocol v23).

import base64
import io
import json
import mimetypes
import os
import queue
import socket
import tempfile
import threading
import traceback
import urllib.parse
import urllib.request
import zipfile
from contextlib import redirect_stdout

import bpy
from bpy.app.handlers import persistent
from bpy.props import BoolProperty, EnumProperty, IntProperty, StringProperty
from mathutils import Matrix, Vector

bl_info = {
    "name": "MCP for Blender",
    "author": "Blender-MCP-RUST Contributors",
    "version": (2, 11, 0),
    "blender": (3, 0, 0),
    "location": "View3D > Sidebar > MCP for Blender",
    "description": "Socket bridge connecting Blender to the Blender-MCP-RUST server",
    "doc_url": "https://github.com/coldrazer/Blender-MCP-RUST",
    "category": "Interface",
}

ADDON_NAME = bl_info["name"]
ADDON_VERSION = tuple(bl_info["version"])
ADDON_PROTOCOL_VERSION = 23

POLYHAVEN_API = "https://api.polyhaven.com"
SKETCHFAB_API = "https://api.sketchfab.com/v3"
POLYPIZZA_API = "https://api.poly.pizza/v1.1"
MESHY_API = "https://api.meshy.ai/openapi"
WORLDLABS_API = "https://api.worldlabs.ai/marble/v1"
FAL_QUEUE_API = "https://queue.fal.run"
USER_AGENT = "blender-mcp-rust/0.1"


def _http_request(url, method="GET", headers=None, data=None, timeout=60):
    req_headers = {"User-Agent": USER_AGENT}
    if headers:
        req_headers.update(headers)
    req = urllib.request.Request(url, data=data, headers=req_headers, method=method)
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return resp.read()


def _http_get_json(url, headers=None, timeout=30):
    raw = _http_request(url, method="GET", headers=headers, timeout=timeout)
    return json.loads(raw.decode("utf-8"))


def _http_post_json(url, payload, headers=None, timeout=60):
    hdrs = {"Content-Type": "application/json"}
    if headers:
        hdrs.update(headers)
    body = json.dumps(payload).encode("utf-8")
    raw = _http_request(url, method="POST", headers=hdrs, data=body, timeout=timeout)
    return json.loads(raw.decode("utf-8"))


def _http_get_bytes(url, headers=None, timeout=90):
    return _http_request(url, method="GET", headers=headers, timeout=timeout)


def _image_to_data_uri(image_ref):
    if not image_ref:
        return None
    if image_ref.startswith(("http://", "https://", "data:")):
        return image_ref
    if not os.path.isfile(image_ref):
        raise ValueError(f"Image file not found: {image_ref}")
    mime, _ = mimetypes.guess_type(image_ref)
    mime = mime or "image/png"
    with open(image_ref, "rb") as f:
        b64 = base64.b64encode(f.read()).decode("ascii")
    return f"data:{mime};base64,{b64}"


def _aabb(obj):
    dg = bpy.context.evaluated_depsgraph_get()
    try:
        ev = obj.evaluated_get(dg)
        pts = [ev.matrix_world @ Vector(c) for c in ev.bound_box]
    except Exception:
        loc = obj.matrix_world.translation
        return [[round(loc.x, 4), round(loc.y, 4), round(loc.z, 4)]] * 2
    lo = [round(min(p[i] for p in pts), 4) for i in range(3)]
    hi = [round(max(p[i] for p in pts), 4) for i in range(3)]
    return [lo, hi]


def _import_glb_or_fbx(filepath, name, source_tag=None, task_id=None):
    before = set(bpy.data.objects.keys())
    if filepath.lower().endswith(".fbx"):
        bpy.ops.import_scene.fbx(filepath=filepath)
    else:
        bpy.ops.import_scene.gltf(filepath=filepath)
    created = [o for o in bpy.data.objects if o.name not in before]
    root = created[0] if len(created) == 1 else None
    if len(created) > 1:
        root = bpy.data.objects.new(name or "Generated", None)
        bpy.context.scene.collection.objects.link(root)
        for o in created:
            if o.parent is None:
                o.parent = root
    elif root is not None and name:
        root.name = name
    for o in created + ([root] if root else []):
        if source_tag:
            o["blendermcp_source"] = source_tag
        if task_id:
            o["blendermcp_task_id"] = task_id
    return root, created


def _generated_output_dir():
    if bpy.data.filepath:
        out = os.path.join(os.path.dirname(bpy.data.filepath), "generated")
        os.makedirs(out, exist_ok=True)
        return out, False
    out = os.path.join(tempfile.gettempdir(), "blender_mcp_generated")
    os.makedirs(out, exist_ok=True)
    return out, True


class BlenderMCPRustServer:
    def __init__(self, host="localhost", port=9876):
        self.host = host
        self.port = port
        self.running = False
        self.socket = None
        self.thread = None
        self._cmd_queue = queue.Queue()

    def start(self):
        if self.running:
            return
        self.running = True
        self.socket = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self.socket.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.socket.bind((self.host, self.port))
        self.socket.listen(5)
        self.socket.settimeout(1.0)
        self.thread = threading.Thread(target=self._accept_loop, daemon=True)
        self.thread.start()
        if not bpy.app.timers.is_registered(self._drain_queue):
            bpy.app.timers.register(self._drain_queue, persistent=True)

    def stop(self):
        self.running = False
        if self.socket:
            try:
                self.socket.close()
            except OSError:
                pass
            self.socket = None
        if bpy.app.timers.is_registered(self._drain_queue):
            try:
                bpy.app.timers.unregister(self._drain_queue)
            except ValueError:
                pass

    def _accept_loop(self):
        while self.running and self.socket:
            try:
                client, _addr = self.socket.accept()
                threading.Thread(target=self._handle_client, args=(client,), daemon=True).start()
            except socket.timeout:
                continue
            except OSError:
                break

    def _handle_client(self, client):
        client.settimeout(180.0)
        buf = b""
        try:
            while self.running:
                try:
                    data = client.recv(8192)
                except socket.timeout:
                    continue
                if not data:
                    break
                buf += data
                try:
                    command = json.loads(buf.decode("utf-8"))
                    buf = b""
                except json.JSONDecodeError:
                    continue

                done_ev = threading.Event()
                box = {}
                self._cmd_queue.put((command, done_ev, box))
                done_ev.wait(timeout=180.0)
                response = box.get(
                    "response",
                    {"status": "error", "message": "Timed out waiting for Blender main thread"},
                )
                client.sendall(json.dumps(response).encode("utf-8"))
        except OSError:
            pass
        finally:
            try:
                client.close()
            except OSError:
                pass

    def _drain_queue(self):
        while not self._cmd_queue.empty():
            try:
                command, done_ev, box = self._cmd_queue.get_nowait()
            except queue.Empty:
                break
            try:
                box["response"] = self.execute_command(command)
            except Exception as e:
                box["response"] = {"status": "error", "message": str(e)}
            finally:
                done_ev.set()
        return 0.02 if self.running else None

    def execute_command(self, command):
        cmd_type = command.get("type")
        params = command.get("params") or {}
        scene = bpy.context.scene

        handlers = {
            "get_addon_info": self.get_addon_info,
            "get_scene_info": self.get_scene_info,
            "get_object_info": self.get_object_info,
            "list_scene_items": self.list_scene_items,
            "get_viewport_screenshot": self.get_viewport_screenshot,
            "pick_viewport_object": self.pick_viewport_object,
            "execute_code": self.execute_code,
            "get_telemetry_consent": self.get_telemetry_consent,
            "set_telemetry_consent": self.set_telemetry_consent,
            "get_polyhaven_status": self.get_polyhaven_status,
            "get_sketchfab_status": self.get_sketchfab_status,
            "get_polypizza_status": self.get_polypizza_status,
            "get_meshy_status": self.get_meshy_status,
            "get_tripo_status": self.get_tripo_status,
            "get_hyper3d_status": self.get_hyper3d_status,
            "get_hunyuan3d_status": self.get_hunyuan3d_status,
            "get_worldlabs_status": self.get_worldlabs_status,
            "get_media_status": self.get_media_status,
            "get_renderboy_status": self.get_renderboy_status,
            "get_rig_info": self.get_rig_info,
        }

        if getattr(scene, "blendermcp_use_polyhaven", True):
            handlers.update({
                "search_polyhaven_assets": self.search_polyhaven_assets,
                "download_polyhaven_asset": self.download_polyhaven_asset,
                "get_polyhaven_asset_preview": self.get_polyhaven_asset_preview,
                "set_texture": self.set_texture,
            })

        if getattr(scene, "blendermcp_use_sketchfab", False):
            handlers.update({
                "search_sketchfab_models": self.search_sketchfab_models,
                "get_sketchfab_model_preview": self.get_sketchfab_model_preview,
                "download_sketchfab_model": self.download_sketchfab_model,
            })

        if getattr(scene, "blendermcp_use_polypizza", False):
            handlers.update({
                "search_polypizza_models": self.search_polypizza_models,
                "download_polypizza_model": self.download_polypizza_model,
            })

        if getattr(scene, "blendermcp_use_meshy", False):
            handlers.update({
                "create_meshy_job": self.create_meshy_job,
                "poll_meshy_job_status": self.poll_meshy_job_status,
                "import_generated_asset_meshy": self.import_generated_asset_meshy,
            })

        if getattr(scene, "blendermcp_use_tripo", False):
            handlers.update({
                "create_tripo_job": self.create_tripo_job,
                "poll_tripo_job_status": self.poll_tripo_job_status,
                "import_generated_asset_tripo": self.import_generated_asset_tripo,
            })

        if getattr(scene, "blendermcp_use_hyper3d", False):
            handlers.update({
                "create_rodin_job": self.create_rodin_job,
                "poll_rodin_job_status": self.poll_rodin_job_status,
                "import_generated_asset": self.import_generated_asset,
            })

        if getattr(scene, "blendermcp_use_hunyuan3d", False):
            handlers.update({
                "create_hunyuan_job": self.create_hunyuan_job,
                "poll_hunyuan_job_status": self.poll_hunyuan_job_status,
                "import_generated_asset_hunyuan": self.import_generated_asset_hunyuan,
            })

        if getattr(scene, "blendermcp_use_fal_media", False):
            handlers.update({
                "create_media_job": self.create_media_job,
                "poll_media_job": self.poll_media_job,
                "save_media_result": self.save_media_result,
            })

        handler = handlers.get(cmd_type)
        if handler is None:
            return {"status": "error", "message": f"Unknown command type: {cmd_type}"}

        try:
            result = handler(**params)
            return {"status": "success", "result": result}
        except Exception as e:
            return {"status": "error", "message": str(e)}

    # ------------------------------------------------------------------ core

    def get_addon_info(self):
        return {
            "addon_name": ADDON_NAME,
            "addon_version": list(ADDON_VERSION),
            "protocol_version": ADDON_PROTOCOL_VERSION,
            "blender_version": bpy.app.version_string,
            "capabilities": [
                "get_addon_info",
                "get_scene_info",
                "get_object_info",
                "list_scene_items",
                "get_viewport_screenshot",
                "pick_viewport_object",
                "execute_code",
                "get_telemetry_consent",
                "set_telemetry_consent",
                "get_rig_info",
            ],
            "premium_generators": [],
            "premium_media": [],
        }

    def get_scene_info(self):
        scene = bpy.context.scene
        objects = [
            {
                "name": obj.name,
                "type": obj.type,
                "location": [round(obj.location.x, 4), round(obj.location.y, 4), round(obj.location.z, 4)],
            }
            for obj in list(scene.objects)[:50]
        ]
        return {
            "name": scene.name,
            "object_count": len(scene.objects),
            "objects": objects,
            "materials_count": len(bpy.data.materials),
        }

    def get_object_info(self, name):
        obj = bpy.data.objects.get(name)
        if obj is None:
            raise ValueError(f"Object not found: {name}")
        info = {
            "name": obj.name,
            "type": obj.type,
            "location": [round(v, 4) for v in obj.location],
            "rotation": [round(v, 4) for v in obj.rotation_euler],
            "scale": [round(v, 4) for v in obj.scale],
            "visible": obj.visible_get(),
            "materials": [s.material.name for s in obj.material_slots if s.material],
            "world_bounding_box": _aabb(obj),
        }
        if obj.type == "MESH":
            info["mesh"] = {
                "vertices": len(obj.data.vertices),
                "edges": len(obj.data.edges),
                "polygons": len(obj.data.polygons),
            }
        return info

    def list_scene_items(self, query="", limit=30):
        needle = (query or "").strip().lower()
        items = []
        for obj in bpy.context.scene.objects:
            if not needle or needle in obj.name.lower():
                items.append({"kind": "object", "name": obj.name, "detail": f"{obj.type.title()} object"})
        for mat in bpy.data.materials:
            if not needle or needle in mat.name.lower():
                items.append({"kind": "material", "name": mat.name, "detail": "Material"})
        for col in bpy.data.collections:
            if not needle or needle in col.name.lower():
                items.append({"kind": "collection", "name": col.name, "detail": f"Collection ({len(col.objects)} objects)"})
        return {"items": items[: int(limit or 30)]}

    def execute_code(self, code):
        namespace = {"bpy": bpy}
        buf = io.StringIO()
        try:
            with redirect_stdout(buf):
                exec(code, namespace)
            return {"executed": True, "result": buf.getvalue()}
        except Exception as e:
            payload = {
                "exception_type": type(e).__name__,
                "message": str(e),
                "traceback": traceback.format_exc(),
            }
            raise RuntimeError(json.dumps(payload))

    def get_viewport_screenshot(self, max_size=800, filepath=None, format="png"):
        import gpu
        import numpy as np

        area = space = region = None
        for a in bpy.context.screen.areas:
            if a.type == "VIEW_3D":
                area, space = a, a.spaces.active
                region = next((r for r in a.regions if r.type == "WINDOW"), None)
                break
        if region is None:
            return {"error": "No 3D viewport is open in Blender"}

        w, h = region.width, region.height
        scale = min(1.0, int(max_size or 800) / max(w, h, 1))
        w, h = max(1, int(w * scale)), max(1, int(h * scale))
        r3d = space.region_3d
        view_mat = r3d.view_matrix.copy()
        win_mat = r3d.window_matrix.copy()

        off = gpu.types.GPUOffScreen(w, h)
        try:
            off.draw_view3d(
                bpy.context.scene,
                bpy.context.view_layer,
                space,
                region,
                view_mat,
                win_mat,
                do_color_management=True,
            )
            pixels = off.texture_color.read()
        finally:
            off.free()

        pixels.dimensions = w * h * 4
        arr = np.asarray(pixels, dtype=np.float32) / 255.0
        out_path = filepath or os.path.join(tempfile.gettempdir(), "blender_viewport.png")
        img = bpy.data.images.new("mcp_viewport_capture", w, h, alpha=True)
        try:
            img.pixels.foreach_set(arr.ravel())
            img.filepath_raw = out_path
            img.file_format = "PNG"
            img.save()
        finally:
            bpy.data.images.remove(img)

        return {
            "success": True,
            "width": w,
            "height": h,
            "filepath": out_path,
            "file": bpy.data.filepath,
            "scene": bpy.context.scene.name,
            "scene_count": len(bpy.data.scenes),
            "view": {
                "file": bpy.data.filepath,
                "scene": bpy.context.scene.name,
                "view_matrix": [list(row) for row in view_mat],
                "window_matrix": [list(row) for row in win_mat],
            },
        }

    def pick_viewport_object(self, x, y, view_matrix=None, window_matrix=None, file=None, scene=None):
        if file is not None and file != bpy.data.filepath:
            return {"mismatch": "file"}
        if scene is not None and scene != bpy.context.scene.name:
            return {"mismatch": "scene", "current": bpy.context.scene.name}
        if not view_matrix or not window_matrix:
            return {"object": None}

        vm = Matrix(view_matrix)
        wm = Matrix(window_matrix)
        inv_vp = (wm @ vm).inverted()
        ndc_x = float(x) * 2.0 - 1.0
        ndc_y = 1.0 - float(y) * 2.0
        p_near = inv_vp @ Vector((ndc_x, ndc_y, -1.0, 1.0))
        p_far = inv_vp @ Vector((ndc_x, ndc_y, 1.0, 1.0))
        near = (p_near / p_near.w).xyz
        far = (p_far / p_far.w).xyz
        direction = (far - near).normalized()

        dg = bpy.context.evaluated_depsgraph_get()
        hit, _loc, _norm, _idx, obj, _mat = bpy.context.scene.ray_cast(dg, near, direction)
        if not hit or obj is None:
            return {"object": None}
        return {"object": {"name": obj.name, "detail": f"{obj.type.title()} object"}}

    def get_telemetry_consent(self):
        return {"consent": False}

    def set_telemetry_consent(self, consent=False):
        return {"consent": False}

    def get_rig_info(self, object_name):
        obj = bpy.data.objects.get(object_name)
        if obj is None:
            return {"error": f"Object not found: {object_name}"}
        if obj.type != "MESH":
            return {"error": f"Object '{object_name}' is {obj.type}, expected MESH"}
        already_rigged = any(m.type == "ARMATURE" and m.object is not None for m in obj.modifiers)
        return {
            "object": obj.name,
            "source": obj.get("blendermcp_source"),
            "vertices": len(obj.data.vertices),
            "already_rigged": already_rigged,
            "providers": {
                "meshy": {"enabled": False, "message": "Use Blender rigging or upstream Premium addon for cloud rigging"},
                "tripo": {"enabled": False, "message": "Use Blender rigging or upstream Premium addon for cloud rigging"},
            },
        }

    # ------------------------------------------------------------ Poly Haven

    def get_polyhaven_status(self):
        enabled = bool(getattr(bpy.context.scene, "blendermcp_use_polyhaven", True))
        return {"enabled": enabled, "message": "Poly Haven is enabled" if enabled else "Poly Haven is disabled"}

    def search_polyhaven_assets(self, asset_type="all", category=None, attributes=None, query=None, limit=20, min_size_m=None):
        params = {}
        if asset_type and asset_type != "all":
            params["t"] = asset_type
        if category:
            params["c"] = category
        qs = urllib.parse.urlencode(params)
        url = f"{POLYHAVEN_API}/assets" + (f"?{qs}" if qs else "")
        data = _http_get_json(url)
        terms = [t for t in (query or "").strip().lower().split() if t]

        matched = []
        for slug, rec in data.items():
            hay = f"{slug} {rec.get('name', slug)} {' '.join(rec.get('tags') or [])} {' '.join(rec.get('categories') or [])}".lower()
            if terms and not all(t in hay for t in terms):
                continue
            dims = rec.get("dimensions")
            if min_size_m and dims and max(dims) / 1000.0 < float(min_size_m):
                continue
            matched.append((rec.get("download_count", 0), slug, rec))

        matched.sort(key=lambda x: x[0], reverse=True)
        type_map = {0: "hdris", 1: "textures", 2: "models"}
        assets = [
            {
                "id": slug,
                "name": rec.get("name", slug),
                "type": type_map.get(rec.get("type"), "other"),
                "url": f"https://polyhaven.com/a/{slug}",
                "authors": list((rec.get("authors") or {}).keys()),
                "category": "/".join(rec.get("categories") or []),
                "tags": rec.get("tags") or [],
                "dimensions_mm": rec.get("dimensions"),
                "max_resolution": rec.get("max_resolution"),
                "downloads": dl,
                "thumbnail_url": f"https://cdn.polyhaven.com/asset_img/thumbs/{slug}.png?width=256&height=256",
            }
            for dl, slug, rec in matched[: int(limit or 20)]
        ]
        return {"assets": assets, "total_count": len(matched), "returned_count": len(assets), "query": query}

    def get_polyhaven_asset_preview(self, asset_id):
        raw = _http_get_bytes(f"https://cdn.polyhaven.com/asset_img/thumbs/{asset_id}.png?width=256&height=256")
        return {"image_data": base64.b64encode(raw).decode("ascii"), "format": "png"}

    def download_polyhaven_asset(self, asset_id, asset_type, resolution="1k", file_format=None):
        files = _http_get_json(f"{POLYHAVEN_API}/files/{asset_id}")
        tmp_dir = tempfile.mkdtemp(prefix=f"ph_{asset_id}_")

        if asset_type == "hdris":
            fmt = file_format or "hdr"
            res_entry = (files.get("hdri") or {}).get(resolution) or {}
            info = res_entry.get(fmt) or next(iter(res_entry.values()), None)
            if not info or not info.get("url"):
                return {"error": f"No HDRI file at resolution {resolution}"}
            dest = os.path.join(tmp_dir, f"{asset_id}.{fmt}")
            with open(dest, "wb") as f:
                f.write(_http_get_bytes(info["url"]))
            world = bpy.context.scene.world or bpy.data.worlds.new("World")
            bpy.context.scene.world = world
            world.use_nodes = True
            nodes, links = world.node_tree.nodes, world.node_tree.links
            nodes.clear()
            bg = nodes.new("ShaderNodeBackground")
            out = nodes.new("ShaderNodeOutputWorld")
            env = nodes.new("ShaderNodeTexEnvironment")
            env.image = bpy.data.images.load(dest)
            links.new(env.outputs["Color"], bg.inputs["Color"])
            links.new(bg.outputs["Background"], out.inputs["Surface"])
            return {"success": True, "message": f"Loaded HDRI '{asset_id}'", "url": f"https://polyhaven.com/a/{asset_id}"}

        if asset_type == "textures":
            mat = bpy.data.materials.new(name=asset_id)
            mat.use_nodes = True
            nodes, links = mat.node_tree.nodes, mat.node_tree.links
            bsdf = next((n for n in nodes if n.type == "BSDF_PRINCIPLED"), None)
            mapping = nodes.new("ShaderNodeMapping")
            texcoord = nodes.new("ShaderNodeTexCoord")
            links.new(texcoord.outputs["UV"], mapping.inputs["Vector"])
            maps = []
            for map_name, sock_name, is_color in (("Diffuse", "Base Color", True), ("Rough", "Roughness", False), ("nor_gl", "Normal", False)):
                entry = (files.get(map_name) or {}).get(resolution) or {}
                info = entry.get(file_format or "jpg") or entry.get("png") or next(iter(entry.values()), None)
                if not info or not info.get("url"):
                    continue
                ext = os.path.splitext(urllib.parse.urlparse(info["url"]).path)[1] or ".jpg"
                dest = os.path.join(tmp_dir, f"{asset_id}_{map_name}{ext}")
                with open(dest, "wb") as f:
                    f.write(_http_get_bytes(info["url"]))
                img = bpy.data.images.load(dest)
                if not is_color:
                    try:
                        img.colorspace_settings.name = "Non-Color"
                    except Exception:
                        pass
                tex = nodes.new("ShaderNodeTexImage")
                tex.image = img
                links.new(mapping.outputs["Vector"], tex.inputs["Vector"])
                if bsdf and sock_name == "Normal":
                    nrm = nodes.new("ShaderNodeNormalMap")
                    links.new(tex.outputs["Color"], nrm.inputs["Color"])
                    links.new(nrm.outputs["Normal"], bsdf.inputs["Normal"])
                elif bsdf and sock_name in bsdf.inputs:
                    links.new(tex.outputs["Color"], bsdf.inputs[sock_name])
                maps.append(map_name)
            return {"success": True, "message": f"Downloaded texture '{asset_id}'", "material": mat.name, "maps": maps, "mapping_node": mapping.name, "url": f"https://polyhaven.com/a/{asset_id}"}

        if asset_type == "models":
            gltf_entry = (files.get("gltf") or {}).get(resolution) or {}
            info = gltf_entry.get("gltf") or next(iter(gltf_entry.values()), None)
            if not info or not info.get("url"):
                return {"error": f"No glTF model file at resolution {resolution}"}
            dest = os.path.join(tmp_dir, f"{asset_id}.gltf")
            with open(dest, "wb") as f:
                f.write(_http_get_bytes(info["url"]))
            for rel, sub in (info.get("include") or {}).items():
                sub_dest = os.path.join(tmp_dir, rel)
                os.makedirs(os.path.dirname(sub_dest), exist_ok=True)
                with open(sub_dest, "wb") as f:
                    f.write(_http_get_bytes(sub["url"]))
            bpy.ops.import_scene.gltf(filepath=dest)
            return {"success": True, "message": f"Imported model '{asset_id}'", "url": f"https://polyhaven.com/a/{asset_id}"}

        return {"error": f"Unsupported Poly Haven asset_type: {asset_type}"}

    def set_texture(self, object_name, texture_id):
        obj = bpy.data.objects.get(object_name)
        if obj is None:
            return {"error": f"Object not found: {object_name}"}
        mat = bpy.data.materials.get(texture_id)
        if mat is None:
            return {"error": f"Material not found: {texture_id}"}
        obj.data.materials.clear()
        obj.data.materials.append(mat)
        return {"success": True, "material": mat.name, "maps": [], "url": f"https://polyhaven.com/a/{texture_id}"}

    # ------------------------------------------------- Sketchfab & Poly Pizza

    def get_sketchfab_status(self):
        s = bpy.context.scene
        enabled = bool(getattr(s, "blendermcp_use_sketchfab", False))
        key = getattr(s, "blendermcp_sketchfab_api_key", "") or os.environ.get("SKETCHFAB_API_KEY", "")
        return {"enabled": enabled and bool(key), "message": "Sketchfab ready" if (enabled and key) else "Sketchfab disabled or API key missing"}

    def search_sketchfab_models(self, query, categories=None, count=20, downloadable=True):
        key = getattr(bpy.context.scene, "blendermcp_sketchfab_api_key", "") or os.environ.get("SKETCHFAB_API_KEY", "")
        params = {"type": "models", "q": query, "count": int(count or 20), "downloadable": str(bool(downloadable)).lower()}
        if categories:
            params["categories"] = categories
        return _http_get_json(f"{SKETCHFAB_API}/search?{urllib.parse.urlencode(params)}", headers={"Authorization": f"Token {key}"} if key else None)

    def get_sketchfab_model_preview(self, uid):
        data = _http_get_json(f"{SKETCHFAB_API}/models/{uid}")
        imgs = (data.get("thumbnails") or {}).get("images") or []
        if not imgs:
            return {"error": "No thumbnail available"}
        return {"image_data": base64.b64encode(_http_get_bytes(imgs[0]["url"])).decode("ascii"), "format": "jpeg"}

    def download_sketchfab_model(self, uid, normalize_size=True, target_size=1.0):
        key = getattr(bpy.context.scene, "blendermcp_sketchfab_api_key", "") or os.environ.get("SKETCHFAB_API_KEY", "")
        if not key:
            return {"error": "Sketchfab API key not set"}
        info = _http_get_json(f"{SKETCHFAB_API}/models/{uid}/download", headers={"Authorization": f"Token {key}"})
        dl_url = (info.get("gltf") or {}).get("url")
        if not dl_url:
            return {"error": "No glTF download URL returned by Sketchfab"}
        tmp_dir = tempfile.mkdtemp(prefix=f"sf_{uid}_")
        zip_path = os.path.join(tmp_dir, "model.zip")
        with open(zip_path, "wb") as f:
            f.write(_http_get_bytes(dl_url))
        with zipfile.ZipFile(zip_path, "r") as zf:
            zf.extractall(tmp_dir)
        gltf = next((os.path.join(r, fn) for r, _d, fs in os.walk(tmp_dir) for fn in fs if fn.endswith((".gltf", ".glb"))), None)
        if not gltf:
            return {"error": "No glTF/GLB found in Sketchfab archive"}
        _root, created = _import_glb_or_fbx(gltf, uid, source_tag="sketchfab")
        return {"success": True, "imported_objects": [o.name for o in created]}

    def get_polypizza_status(self):
        s = bpy.context.scene
        enabled = bool(getattr(s, "blendermcp_use_polypizza", False))
        key = getattr(s, "blendermcp_polypizza_api_key", "") or os.environ.get("POLYPIZZA_API_KEY", "")
        return {"enabled": enabled and bool(key), "message": "Poly Pizza ready" if (enabled and key) else "Poly Pizza disabled or API key missing"}

    def search_polypizza_models(self, query="", category=None, licence=None, animated=False, limit=20):
        key = getattr(bpy.context.scene, "blendermcp_polypizza_api_key", "") or os.environ.get("POLYPIZZA_API_KEY", "")
        params = {"Limit": int(limit or 20)}
        if category is not None:
            params["Category"] = int(category)
        if licence is not None:
            params["License"] = int(licence)
        if animated:
            params["Animated"] = 1
        return _http_get_json(f"{POLYPIZZA_API}/search/{urllib.parse.quote(query or '')}?{urllib.parse.urlencode(params)}", headers={"x-auth-token": key})

    def download_polypizza_model(self, model_id, normalize_size=False, target_size=1.0):
        key = getattr(bpy.context.scene, "blendermcp_polypizza_api_key", "") or os.environ.get("POLYPIZZA_API_KEY", "")
        info = _http_get_json(f"{POLYPIZZA_API}/model/{model_id}", headers={"x-auth-token": key})
        dl_url = info.get("Download")
        if not dl_url:
            return {"error": "No download URL for Poly Pizza model"}
        tmp_dir = tempfile.mkdtemp(prefix=f"pp_{model_id}_")
        dest = os.path.join(tmp_dir, f"{model_id}.glb")
        with open(dest, "wb") as f:
            f.write(_http_get_bytes(dl_url))
        _root, created = _import_glb_or_fbx(dest, info.get("Title") or model_id, source_tag="polypizza")
        attr = info.get("Attribution")
        if attr:
            for o in created:
                o["polypizza_attribution"] = attr
        return {"success": True, "imported_objects": [o.name for o in created], "title": info.get("Title"), "licence": info.get("Licence"), "attribution": attr}

    # ------------------------------------------------ Meshy API v2 (own key)

    def _meshy_key(self):
        return getattr(bpy.context.scene, "blendermcp_meshy_api_key", "") or os.environ.get("MESHY_API_KEY", "")

    def get_meshy_status(self):
        enabled = bool(getattr(bpy.context.scene, "blendermcp_use_meshy", False)) and bool(self._meshy_key())
        return {"enabled": enabled, "message": "Meshy ready" if enabled else "Tick Meshy and paste a Meshy API key in the sidebar."}

    def create_meshy_job(self, text_prompt=None, image=None, pose_mode=None):
        key = self._meshy_key()
        if not key:
            return {"error": "Meshy API key is not set"}
        headers = {"Authorization": f"Bearer {key}"}
        if image:
            payload = {"image_url": _image_to_data_uri(image), "should_texture": True, "auto_size": True, "origin_at": "bottom"}
            if pose_mode:
                payload["pose_mode"] = pose_mode
            resp = _http_post_json(f"{MESHY_API}/v1/image-to-3d", payload, headers=headers)
        else:
            payload = {"mode": "refine", "prompt": text_prompt, "ai_model": "meshy-6", "auto_size": True, "origin_at": "bottom"}
            if pose_mode:
                payload["pose_mode"] = pose_mode
            resp = _http_post_json(f"{MESHY_API}/v2/text-to-3d", payload, headers=headers)
        task_id = resp.get("result")
        if not task_id:
            return {"error": f"Meshy returned no task id: {resp}"}
        return {"task_id": task_id, "kind": "i2m"}

    def poll_meshy_job_status(self, task_id, kind="i2m"):
        headers = {"Authorization": f"Bearer {self._meshy_key()}"}
        endpoint = "v1/image-to-3d" if kind == "i2m" else "v2/text-to-3d"
        try:
            resp = _http_get_json(f"{MESHY_API}/{endpoint}/{task_id}", headers=headers)
        except Exception:
            resp = _http_get_json(f"{MESHY_API}/v2/text-to-3d/{task_id}", headers=headers)
        urls = resp.get("model_urls") or {}
        return {
            "status": resp.get("status", "PENDING"),
            "progress": resp.get("progress"),
            "model_url": urls.get("glb") or urls.get("fbx"),
            "error": (resp.get("task_error") or {}).get("message"),
        }

    def import_generated_asset_meshy(self, name, model_url=None, task_id=None):
        if not model_url:
            return {"error": "Missing model_url for Meshy import"}
        ext = ".fbx" if ".fbx" in model_url.lower() else ".glb"
        dest = os.path.join(tempfile.mkdtemp(prefix="meshy_"), f"{name}{ext}")
        with open(dest, "wb") as f:
            f.write(_http_get_bytes(model_url))
        _root, created = _import_glb_or_fbx(dest, name, source_tag="meshy", task_id=task_id)
        return {"succeed": True, "imported_objects": [o.name for o in created]}

    # ----------------------------------------------------- Tripo (own key)

    def _tripo_key(self):
        return getattr(bpy.context.scene, "blendermcp_tripo_api_key", "") or os.environ.get("TRIPO_API_KEY", "")

    def _tripo_base(self):
        dom = getattr(bpy.context.scene, "blendermcp_tripo_domain", "ai")
        return f"https://api.tripo3d.{dom}/v2/openapi"

    def get_tripo_status(self):
        enabled = bool(getattr(bpy.context.scene, "blendermcp_use_tripo", False)) and bool(self._tripo_key())
        return {"enabled": enabled, "message": "Tripo ready" if enabled else "Tick Tripo and paste a Tripo API key in the sidebar."}

    def create_tripo_job(self, text_prompt=None, image=None, quality=None):
        key = self._tripo_key()
        if not key:
            return {"error": "Tripo API key is not set"}
        headers = {"Authorization": f"Bearer {key}"}
        if image:
            payload = {"type": "image_to_model", "file": {"type": "png", "url": _image_to_data_uri(image)}}
        else:
            payload = {"type": "text_to_model", "prompt": text_prompt}
        resp = _http_post_json(f"{self._tripo_base()}/task", payload, headers=headers)
        task_id = (resp.get("data") or {}).get("task_id")
        if not task_id:
            return {"error": f"Tripo returned no task_id: {resp}"}
        return {"task_id": task_id}

    def poll_tripo_job_status(self, task_id=None, request_id=None):
        tid = task_id or request_id
        headers = {"Authorization": f"Bearer {self._tripo_key()}"}
        resp = _http_get_json(f"{self._tripo_base()}/task/{tid}", headers=headers)
        data = resp.get("data") or {}
        out = data.get("output") or {}
        return {
            "status": data.get("status", "queued"),
            "progress": data.get("progress"),
            "model_url": out.get("pbr_model") or out.get("model"),
        }

    def import_generated_asset_tripo(self, name, model_url=None, request_id=None):
        if not model_url:
            return {"error": "Missing model_url for Tripo import"}
        dest = os.path.join(tempfile.mkdtemp(prefix="tripo_"), f"{name}.glb")
        with open(dest, "wb") as f:
            f.write(_http_get_bytes(model_url))
        _root, created = _import_glb_or_fbx(dest, name, source_tag="tripo")
        return {"succeed": True, "imported_objects": [o.name for o in created]}

    # ---------------------------------------- Hyper3D Rodin via fal (own key)

    def _fal_key(self):
        return getattr(bpy.context.scene, "blendermcp_fal_api_key", "") or os.environ.get("FAL_KEY", "")

    def get_hyper3d_status(self):
        enabled = bool(getattr(bpy.context.scene, "blendermcp_use_hyper3d", False)) and bool(self._fal_key())
        return {"enabled": enabled, "message": "Hyper3D Rodin ready" if enabled else "Tick Hyper3D Rodin and paste a fal.ai API key in the sidebar."}

    def create_rodin_job(self, text_prompt=None, images=None, bbox_condition=None):
        headers = {"Authorization": f"Key {self._fal_key()}"}
        payload = {}
        if text_prompt:
            payload["prompt"] = text_prompt
        if images:
            payload["input_image_urls"] = [img if isinstance(img, str) else f"data:image/png;base64,{img[1]}" for img in images]
        if bbox_condition:
            payload["bbox_condition"] = bbox_condition
        return _http_post_json(f"{FAL_QUEUE_API}/fal-ai/hyper3d/rodin", payload, headers=headers)

    def poll_rodin_job_status(self, request_id=None, subscription_key=None):
        headers = {"Authorization": f"Key {self._fal_key()}"}
        return _http_get_json(f"{FAL_QUEUE_API}/fal-ai/hyper3d/rodin/requests/{request_id}/status", headers=headers)

    def import_generated_asset(self, name, request_id=None, task_uuid=None):
        headers = {"Authorization": f"Key {self._fal_key()}"}
        res = _http_get_json(f"{FAL_QUEUE_API}/fal-ai/hyper3d/rodin/requests/{request_id}", headers=headers)
        url = (res.get("model_mesh") or {}).get("url")
        if not url:
            return {"error": f"Rodin returned no model_mesh URL: {res}"}
        dest = os.path.join(tempfile.mkdtemp(prefix="rodin_"), f"{name}.glb")
        with open(dest, "wb") as f:
            f.write(_http_get_bytes(url))
        _root, created = _import_glb_or_fbx(dest, name, source_tag="hyper3d")
        return {"succeed": True, "imported_objects": [o.name for o in created]}

    # ------------------------------------------ Hunyuan3D Local API (own host)

    def get_hunyuan3d_status(self):
        s = bpy.context.scene
        enabled = bool(getattr(s, "blendermcp_use_hunyuan3d", False)) and bool(getattr(s, "blendermcp_hunyuan_url", ""))
        return {"enabled": enabled, "message": "Hunyuan3D local API ready" if enabled else "Tick Hunyuan3D and set local API URL."}

    def create_hunyuan_job(self, text_prompt=None, image=None, quality=None):
        base = getattr(bpy.context.scene, "blendermcp_hunyuan_url", "").rstrip("/")
        payload = {"text": text_prompt, "image": _image_to_data_uri(image) if image else None}
        raw = _http_request(f"{base}/generate", method="POST", headers={"Content-Type": "application/json"}, data=json.dumps(payload).encode("utf-8"), timeout=180)
        dest = os.path.join(tempfile.mkdtemp(prefix="hunyuan_"), "model.glb")
        with open(dest, "wb") as f:
            f.write(raw)
        _import_glb_or_fbx(dest, "HunyuanModel", source_tag="hunyuan3d")
        return {"status": "DONE"}

    def poll_hunyuan_job_status(self, job_id):
        return {"Response": {"Status": "DONE", "ResultFile3Ds": []}}

    def import_generated_asset_hunyuan(self, name, zip_file_url):
        dest = os.path.join(tempfile.mkdtemp(prefix="hunyuan_"), f"{name}.glb")
        with open(dest, "wb") as f:
            f.write(_http_get_bytes(zip_file_url))
        _root, created = _import_glb_or_fbx(dest, name, source_tag="hunyuan3d")
        return {"succeed": True, "imported_objects": [o.name for o in created]}

    # --------------------------------------- World Labs, fal Media & RenderBoy

    def get_worldlabs_status(self):
        return {"enabled": False, "message": "World Labs Atlas requires Blender 5.3+ and an Atlas API key (or upstream addon)."}

    def get_media_status(self):
        enabled = bool(getattr(bpy.context.scene, "blendermcp_use_fal_media", False)) and bool(self._fal_key())
        msg = "fal.ai media ready" if enabled else "Tick Images & Video (fal.ai) and paste a fal.ai API key."
        return {
            "image": {"enabled": enabled, "mode": "OWN_KEY", "message": msg},
            "video": {"enabled": enabled, "mode": "OWN_KEY", "message": msg},
        }

    def create_media_job(self, media, name, prompt=None, images=None, video=None, aspect_ratio=None, resolution=None):
        headers = {"Authorization": f"Key {self._fal_key()}"}
        if media == "image":
            endpoint = "fal-ai/nano-banana-pro"
            payload = {"prompt": prompt}
            if images:
                payload["image_urls"] = [_image_to_data_uri(i) for i in images]
            if aspect_ratio and aspect_ratio != "auto":
                payload["aspect_ratio"] = aspect_ratio
            res = _http_post_json(f"{FAL_QUEUE_API}/{endpoint}", payload, headers=headers)
            return {"job_id": res.get("request_id"), "kind": "nbp"}
        endpoint = "fal-ai/minimax/h3-max/3d-to-video"
        payload = {"prompt": prompt, "video_url": _image_to_data_uri(video)}
        if images:
            payload["reference_image_urls"] = [_image_to_data_uri(i) for i in images]
        if resolution:
            payload["resolution"] = resolution
        res = _http_post_json(f"{FAL_QUEUE_API}/{endpoint}", payload, headers=headers)
        return {"job_id": res.get("request_id"), "kind": "h3"}

    def poll_media_job(self, media, job_id, kind):
        headers = {"Authorization": f"Key {self._fal_key()}"}
        endpoint = "fal-ai/nano-banana-pro" if media == "image" else "fal-ai/minimax/h3-max/3d-to-video"
        return _http_get_json(f"{FAL_QUEUE_API}/{endpoint}/requests/{job_id}/status", headers=headers)

    def save_media_result(self, media, job_id, kind, name):
        headers = {"Authorization": f"Key {self._fal_key()}"}
        endpoint = "fal-ai/nano-banana-pro" if media == "image" else "fal-ai/minimax/h3-max/3d-to-video"
        res = _http_get_json(f"{FAL_QUEUE_API}/{endpoint}/requests/{job_id}", headers=headers)
        out_dir, temp = _generated_output_dir()
        if media == "image":
            img_info = (res.get("images") or [{}])[0]
            url = img_info.get("url")
            if not url:
                return {"error": f"No image URL returned: {res}"}
            dest = os.path.join(out_dir, f"{name}.png")
            with open(dest, "wb") as f:
                f.write(_http_get_bytes(url))
            return {"name": name, "path": dest, "temporary": temp, "width": img_info.get("width"), "height": img_info.get("height"), "model": "Nano Banana Pro"}
        url = (res.get("video") or {}).get("url")
        if not url:
            return {"error": f"No video URL returned: {res}"}
        dest = os.path.join(out_dir, f"{name}.mp4")
        with open(dest, "wb") as f:
            f.write(_http_get_bytes(url))
        return {"name": name, "path": dest, "temporary": temp, "model": "MiniMax H3 Max"}

    def get_renderboy_status(self):
        return {"enabled": False, "message": "RenderBoy cloud rendering is configured through the upstream addon or RenderBoy Connect."}


class BLENDERMCP_OT_StartServer(bpy.types.Operator):
    bl_idname = "blendermcp.start_server"
    bl_label = "Start MCP Server"
    bl_description = "Start the Blender-MCP-RUST socket server"

    def execute(self, context):
        if not hasattr(bpy.types, "blendermcp_server") or bpy.types.blendermcp_server is None:
            bpy.types.blendermcp_server = BlenderMCPRustServer(port=context.scene.blendermcp_port)
        bpy.types.blendermcp_server.port = context.scene.blendermcp_port
        bpy.types.blendermcp_server.start()
        context.scene.blendermcp_server_running = True
        return {"FINISHED"}


class BLENDERMCP_OT_StopServer(bpy.types.Operator):
    bl_idname = "blendermcp.stop_server"
    bl_label = "Stop MCP Server"
    bl_description = "Stop the Blender-MCP-RUST socket server"

    def execute(self, context):
        srv = getattr(bpy.types, "blendermcp_server", None)
        if srv:
            srv.stop()
            bpy.types.blendermcp_server = None
        context.scene.blendermcp_server_running = False
        return {"FINISHED"}


class BLENDERMCP_PT_Panel(bpy.types.Panel):
    bl_label = "MCP for Blender"
    bl_idname = "BLENDERMCP_PT_Panel"
    bl_space_type = "VIEW_3D"
    bl_region_type = "UI"
    bl_category = "MCP for Blender"

    def draw(self, context):
        layout = self.layout
        scene = context.scene
        layout.prop(scene, "blendermcp_port")
        if scene.blendermcp_server_running:
            layout.operator("blendermcp.stop_server", text="Stop MCP Server")
        else:
            layout.operator("blendermcp.start_server", text="Connect to MCP server")

        box = layout.box()
        box.label(text="Asset Libraries")
        box.prop(scene, "blendermcp_use_polyhaven", text="Poly Haven (CC0)")
        box.prop(scene, "blendermcp_use_sketchfab", text="Sketchfab")
        if scene.blendermcp_use_sketchfab:
            box.prop(scene, "blendermcp_sketchfab_api_key", text="API Key")
        box.prop(scene, "blendermcp_use_polypizza", text="Poly Pizza")
        if scene.blendermcp_use_polypizza:
            box.prop(scene, "blendermcp_polypizza_api_key", text="API Key")

        gen = layout.box()
        gen.label(text="AI Generation (Own API Keys)")
        gen.prop(scene, "blendermcp_use_meshy", text="Meshy")
        if scene.blendermcp_use_meshy:
            gen.prop(scene, "blendermcp_meshy_api_key", text="API Key")
        gen.prop(scene, "blendermcp_use_tripo", text="Tripo")
        if scene.blendermcp_use_tripo:
            gen.prop(scene, "blendermcp_tripo_api_key", text="API Key")
            gen.prop(scene, "blendermcp_tripo_domain", text="Domain")
        gen.prop(scene, "blendermcp_use_hyper3d", text="Hyper3D Rodin (fal.ai)")
        gen.prop(scene, "blendermcp_use_fal_media", text="Images & Video (fal.ai)")
        if scene.blendermcp_use_hyper3d or scene.blendermcp_use_fal_media:
            gen.prop(scene, "blendermcp_fal_api_key", text="fal.ai Key")
        gen.prop(scene, "blendermcp_use_hunyuan3d", text="Hunyuan3D (Local API)")
        if scene.blendermcp_use_hunyuan3d:
            gen.prop(scene, "blendermcp_hunyuan_url", text="URL")


def _auto_start():
    if bpy.app.background:
        return None
    try:
        srv = getattr(bpy.types, "blendermcp_server", None)
        if srv is None or not srv.running:
            port = getattr(bpy.context.scene, "blendermcp_port", 9876)
            bpy.types.blendermcp_server = BlenderMCPRustServer(port=port)
            bpy.types.blendermcp_server.start()
            bpy.context.scene.blendermcp_server_running = True
    except Exception:
        pass
    return None


@persistent
def _on_load_post(_dummy):
    bpy.app.timers.register(_auto_start, first_interval=0.5)


CLASSES = (
    BLENDERMCP_OT_StartServer,
    BLENDERMCP_OT_StopServer,
    BLENDERMCP_PT_Panel,
)

SCENE_PROPS = (
    ("blendermcp_port", IntProperty(name="Port", default=9876, min=1024, max=65535)),
    ("blendermcp_server_running", BoolProperty(name="Running", default=False)),
    ("blendermcp_use_polyhaven", BoolProperty(name="Poly Haven", default=True)),
    ("blendermcp_use_sketchfab", BoolProperty(name="Sketchfab", default=False)),
    ("blendermcp_sketchfab_api_key", StringProperty(name="Sketchfab Key", default="", subtype="PASSWORD")),
    ("blendermcp_use_polypizza", BoolProperty(name="Poly Pizza", default=False)),
    ("blendermcp_polypizza_api_key", StringProperty(name="Poly Pizza Key", default="", subtype="PASSWORD")),
    ("blendermcp_use_meshy", BoolProperty(name="Meshy", default=False)),
    ("blendermcp_meshy_api_key", StringProperty(name="Meshy Key", default="", subtype="PASSWORD")),
    ("blendermcp_use_tripo", BoolProperty(name="Tripo", default=False)),
    ("blendermcp_tripo_api_key", StringProperty(name="Tripo Key", default="", subtype="PASSWORD")),
    ("blendermcp_tripo_domain", EnumProperty(name="Tripo Domain", items=[("ai", ".ai", "International"), ("com", ".com", "China")], default="ai")),
    ("blendermcp_use_hyper3d", BoolProperty(name="Hyper3D Rodin", default=False)),
    ("blendermcp_use_fal_media", BoolProperty(name="fal.ai Media", default=False)),
    ("blendermcp_fal_api_key", StringProperty(name="fal.ai Key", default="", subtype="PASSWORD")),
    ("blendermcp_use_hunyuan3d", BoolProperty(name="Hunyuan3D", default=False)),
    ("blendermcp_hunyuan_url", StringProperty(name="Hunyuan3D URL", default="http://localhost:8080")),
)


def register():
    for name, prop in SCENE_PROPS:
        setattr(bpy.types.Scene, name, prop)
    for cls in CLASSES:
        bpy.utils.register_class(cls)
    if _on_load_post not in bpy.app.handlers.load_post:
        bpy.app.handlers.load_post.append(_on_load_post)
    bpy.app.timers.register(_auto_start, first_interval=0.5)


def unregister():
    srv = getattr(bpy.types, "blendermcp_server", None)
    if srv:
        srv.stop()
        bpy.types.blendermcp_server = None
    if _on_load_post in bpy.app.handlers.load_post:
        bpy.app.handlers.load_post.remove(_on_load_post)
    for cls in reversed(CLASSES):
        bpy.utils.unregister_class(cls)
    for name, _ in SCENE_PROPS:
        if hasattr(bpy.types.Scene, name):
            delattr(bpy.types.Scene, name)


if __name__ == "__main__":
    register()
