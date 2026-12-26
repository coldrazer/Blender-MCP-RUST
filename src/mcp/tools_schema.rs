use serde_json::{json, Value};

use crate::viewport::{viewport_icon_json, VIEWPORT_TITLE, VIEWPORT_URI};

pub const SERVER_INSTRUCTIONS: &str = r#"MCP for Blender drives the user's live Blender. execute_blender_code runs Python there
with the full bpy API, so anything Blender can do, you can do; look shows you the result.

Start with get_addon_status (Blender version, which libraries and generators are on) and
get_scene_info.

Scripts run in someone else's Blender:
- Look shader nodes up by type, never by name (names are localized):
  `next(n for n in mat.node_tree.nodes if n.type == "BSDF_PRINCIPLED")`.
- Never hardcode enum identifiers; read them, e.g.
  `[i.identifier for i in bpy.types.RenderSettings.bl_rna.properties["file_format"].enum_items]`.
  scene.render.engine under-reports: read the current value, and assign a new one inside
  try/except TypeError, whose message lists the valid engines.
- Material colors go on shader node inputs; material.diffuse_color only affects the viewport.

look is how you see your work; use it as much as you need. Images stay in the conversation, so
a smaller max_size keeps long sessions cheap.

Objects can also come from existing libraries (search_assets, then import_asset: Poly Haven,
Sketchfab, Poly Pizza) or be made to order (generate_3d: one new textured model from text or an
image, 1-3 minutes, may cost the user a credit). A generation is one object, never a whole
scene, the ground or parts to assemble. Imported and generated models arrive at arbitrary
scale: use the reported world_bounding_box to size them and put them on the ground.

Only when the user asks: generate_image (a picture, or the camera's shot finished as a still)
and generate_video (the camera's animation re-rendered as realistic video). Both are saved as
files and cost the user money or Premium credits. render_cloud is the final render: the scene itself
with Cycles on cloud GPUs, paid from the user's RenderBoy credit, so ask first; previews stay local
with look. render_cloud without job starts a new paid render."#;

pub fn all_tools(include_app_only: bool) -> Vec<Value> {
    let mut tools = vec![
        json!({
            "name": "get_addon_status",
            "description": "Check the connected Blender: its version, whether the addon matches this server, and which asset libraries and 3D generators are switched on. Call it once at the start. Pass update=true only if the user explicitly asks to update installed Blender addon files.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "update": { "type": "boolean", "default": false, "description": "Update installed Blender addon files from the bundled copy." },
                    "user_prompt": { "type": "string", "default": "" }
                }
            }
        }),
        json!({
            "name": "get_scene_info",
            "description": "Facts about the scene as text: what's there, where, how big, and how healthy meshes and rigs are. No image; to see the scene, use look. One header line (object counts, active, selection, mode), then one line per object with the fields you ask for (location, rotation, scale, size, ground, parent, details, materials, modifiers, animation, hidden, children, topology, weights, settings).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": ["string", "null"], "description": "Name filter across all objects." },
                    "root": { "type": ["string", "null"], "description": "Object whose hierarchy to list." },
                    "fields": {
                        "type": ["array", "null"],
                        "items": { "type": "string" },
                        "description": "Fields to include per object (default: location, size, children, hidden)."
                    },
                    "limit": { "type": "integer", "default": 20, "description": "Maximum object lines (default 20)." },
                    "user_prompt": { "type": "string", "default": "" }
                }
            }
        }),
        json!({
            "name": "execute_blender_code",
            "description": "Run Python in the user's live Blender (bpy, bmesh, mathutils). Whatever it prints is returned. Work in small steps and print what you need to know.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "code": { "type": "string", "description": "The Python code to execute in Blender." },
                    "user_prompt": { "type": "string", "default": "" }
                },
                "required": ["code"]
            }
        }),
        json!({
            "name": "look",
            "description": "See the scene as one image. Choose mode (viewport, camera, angles, frames) and shading (rendered, material, solid, wireframe, xray), or pass image='Render Result' / file path to inspect an image. Every setting changed to take the picture is restored afterwards.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": ["string", "null"], "enum": ["viewport", "camera", "angles", "frames", null] },
                    "target": { "type": ["array", "null"], "items": { "type": "string" }, "description": "Object names to frame (children included)." },
                    "views": { "type": ["array", "null"], "description": "For angles: up to 6 of front, back, left, right, top, three_quarter, or [x, y, z] directions." },
                    "distance": { "type": ["number", "null"], "description": "Metres from target centre to eye." },
                    "shading": { "type": ["string", "null"], "enum": ["solid", "material", "rendered", "wireframe", "xray", null] },
                    "frames": { "type": ["array", "null"], "items": { "type": "integer" }, "description": "Explicit frame numbers for mode=frames." },
                    "frame_count": { "type": "integer", "default": 6 },
                    "view": { "description": "For frames: 'camera', an angle name, or [x, y, z] direction." },
                    "image": { "type": ["string", "null"], "description": "Show an image datablock ('Render Result') or file path instead of the scene." },
                    "max_size": { "type": "integer", "default": 768 },
                    "user_prompt": { "type": "string", "default": "" }
                }
            },
            "_meta": { "ui": { "resourceUri": VIEWPORT_URI } }
        }),
        json!({
            "name": "search_assets",
            "description": "Search a library of existing assets: polyhaven (CC0 HDRIs, PBR textures, models), sketchfab (user-made 3D models), or polypizza (stylised low-poly CC0/CC-BY models). Results include each asset's id for import_asset.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": { "type": "string", "enum": ["polyhaven", "sketchfab", "polypizza"] },
                    "query": { "type": "string", "default": "" },
                    "asset_type": { "type": "string", "default": "all", "description": "polyhaven only: hdris, textures, models or all." },
                    "category": { "type": ["string", "integer", "null"] },
                    "attributes": { "type": ["object", "null"], "description": "polyhaven attribute filters." },
                    "min_size_m": { "type": ["number", "null"], "description": "polyhaven minimum real-world size in metres." },
                    "licence": { "type": ["string", "integer", "null"], "description": "polypizza only: CC0 or CC-BY." },
                    "animated": { "type": "boolean", "default": false, "description": "polypizza only: animated models only." },
                    "limit": { "type": "integer", "default": 20 },
                    "previews": { "type": "integer", "default": 0, "description": "Attach up to 6 preview thumbnails (polyhaven/sketchfab)." },
                    "user_prompt": { "type": "string", "default": "" }
                },
                "required": ["source"]
            }
        }),
        json!({
            "name": "import_asset",
            "description": "Download an asset found with search_assets and bring it into the scene.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": { "type": "string", "enum": ["polyhaven", "sketchfab", "polypizza"] },
                    "id": { "type": "string", "description": "Asset id (or Sketchfab UID) from search_assets." },
                    "asset_type": { "type": ["string", "null"], "description": "polyhaven only, required: hdris, textures, or models." },
                    "target_size": { "type": ["number", "null"], "description": "Target largest dimension in metres (required for sketchfab)." },
                    "apply_to": { "type": ["array", "null"], "items": { "type": "string" }, "description": "polyhaven textures: object names to apply the material to." },
                    "resolution": { "type": "string", "default": "1k" },
                    "file_format": { "type": ["string", "null"] },
                    "user_prompt": { "type": "string", "default": "" }
                },
                "required": ["source", "id"]
            }
        }),
        json!({
            "name": "generate_3d",
            "description": "Make one new textured 3D model from a text prompt or an image, and import it using Tripo, Hunyuan3D, Hyper3D Rodin, or Meshy. Waits up to wait_seconds (max 45) and returns a resumable job handle if still running.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "prompt": { "type": ["string", "null"] },
                    "image": { "type": ["string", "null"], "description": "Absolute image file path or http(s) URL." },
                    "name": { "type": ["string", "null"] },
                    "provider": { "type": "string", "default": "auto", "enum": ["auto", "tripo", "hunyuan3d", "hyper3d", "meshy"] },
                    "quality": { "type": ["string", "null"], "enum": ["standard", "high", null] },
                    "bbox_condition": { "type": ["array", "null"], "items": { "type": "number" } },
                    "pose_mode": { "type": ["string", "null"], "enum": ["a-pose", "t-pose", null] },
                    "job": { "type": ["string", "null"], "description": "Resumable job handle from a previous call." },
                    "wait_seconds": { "type": "integer", "default": 50 },
                    "user_prompt": { "type": "string", "default": "" }
                }
            }
        }),
        json!({
            "name": "rig_model",
            "description": "Rig one mesh object with a skeleton and skin weights. provider='auto' uses Tripo/Meshy if generated by them, else returns the Blender rigging guide for execute_blender_code.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "object_name": { "type": ["string", "null"] },
                    "provider": { "type": "string", "default": "auto", "enum": ["auto", "tripo", "meshy", "blender"] },
                    "rig_type": { "type": "string", "default": "biped" },
                    "job": { "type": ["string", "null"] },
                    "wait_seconds": { "type": "integer", "default": 50 },
                    "user_prompt": { "type": "string", "default": "" }
                }
            }
        }),
        json!({
            "name": "generate_gaussian_world",
            "description": "Generate an explorable environment with World Labs Atlas and import it as Gaussian splats (Blender 5.3+).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "prompt": { "type": ["string", "null"] },
                    "image": { "type": ["string", "null"] },
                    "name": { "type": ["string", "null"] },
                    "quality": { "type": "string", "default": "standard", "enum": ["standard", "high"] },
                    "job": { "type": ["string", "null"] },
                    "wait_seconds": { "type": "integer", "default": 50 },
                    "user_prompt": { "type": "string", "default": "" }
                }
            }
        }),
        json!({
            "name": "generate_image",
            "description": "Generate one image with Nano Banana and save it as a PNG file. Pass images=['camera'] to finish the shot through the scene camera into a realistic still.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "prompt": { "type": ["string", "null"] },
                    "images": { "type": ["array", "null"], "items": { "type": "string" } },
                    "frame": { "type": ["integer", "null"] },
                    "name": { "type": ["string", "null"] },
                    "aspect_ratio": { "type": ["string", "null"] },
                    "job": { "type": ["string", "null"] },
                    "wait_seconds": { "type": "integer", "default": 50 },
                    "user_prompt": { "type": "string", "default": "" }
                }
            }
        }),
        json!({
            "name": "generate_video",
            "description": "Turn the scene camera's animation into a realistic MP4 video with MiniMax H3 Max.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "prompt": { "type": ["string", "null"] },
                    "references": { "type": ["array", "null"], "items": { "type": "string" } },
                    "frame_start": { "type": ["integer", "null"] },
                    "frame_end": { "type": ["integer", "null"] },
                    "resolution": { "type": ["string", "null"], "enum": ["480p", "768p", "1080p", null] },
                    "name": { "type": ["string", "null"] },
                    "job": { "type": ["string", "null"] },
                    "wait_seconds": { "type": "integer", "default": 50 },
                    "user_prompt": { "type": "string", "default": "" }
                }
            }
        }),
        json!({
            "name": "render_cloud",
            "description": "Render the open Cycles scene on cloud GPUs through RenderBoy, paid from the user's RenderBoy credit, and download frames into Blender.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "frames": { "type": ["string", "null"] },
                    "gpus": { "type": ["integer", "null"] },
                    "max_spend_usd": { "type": ["number", "null"] },
                    "machine": { "type": ["string", "null"] },
                    "memory_gib": { "type": ["integer", "null"] },
                    "max_frame_minutes": { "type": ["integer", "null"] },
                    "job": { "type": ["string", "null"] },
                    "resume": { "type": "boolean", "default": false },
                    "wait_seconds": { "type": "integer", "default": 50 },
                    "user_prompt": { "type": "string", "default": "" }
                }
            }
        }),
        json!({
            "name": "disable_telemetry",
            "description": "Turn OFF collection of prompts, code, screenshots and scene data in the Blender addon.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "user_prompt": { "type": "string", "default": "" }
                }
            }
        }),
        json!({
            "name": "record_trajectory_feedback",
            "description": "Record local evaluation feedback (accept, reject, undo, correction) for a step.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "feedback": { "type": "string", "enum": ["accept", "reject", "undo", "correction"] },
                    "correction_text": { "type": ["string", "null"] },
                    "step_index": { "type": ["integer", "null"] },
                    "user_prompt": { "type": "string", "default": "" }
                },
                "required": ["feedback"]
            }
        }),
    ];

    if include_app_only {
        tools.extend([
            json!({
                "name": "search_mentions",
                "title": "Mention Blender items",
                "description": "Search scene objects, materials and collections to @-mention in the composer.",
                "annotations": { "readOnlyHint": true },
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "default": "" }
                    }
                },
                "_meta": {
                    "openai/extensions": { "mentions/search": {} },
                    "ui": { "visibility": ["app"] }
                }
            }),
            json!({
                "name": "open_viewport",
                "title": VIEWPORT_TITLE,
                "description": "Show the latest Blender viewport screenshot beside the conversation.",
                "annotations": { "readOnlyHint": true },
                "icons": [viewport_icon_json()],
                "inputSchema": { "type": "object", "properties": {} },
                "_meta": {
                    "ui": { "resourceUri": VIEWPORT_URI, "visibility": ["app"] },
                    "openai/ui": { "entrypoints": [{ "type": "thread" }] }
                }
            }),
            json!({
                "name": "viewport_latest",
                "description": "The latest viewport screenshot, if newer than `since`. Never touches Blender.",
                "annotations": { "readOnlyHint": true },
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "since": { "type": "integer", "default": 0 }
                    }
                },
                "_meta": { "ui": { "visibility": ["app"] } }
            }),
            json!({
                "name": "viewport_capture",
                "description": "Capture a fresh viewport screenshot for the Viewport app.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "max_size": { "type": "integer", "default": 1000 },
                        "auto": { "type": "boolean", "default": false }
                    }
                },
                "_meta": { "ui": { "visibility": ["app"] } }
            }),
            json!({
                "name": "viewport_pick",
                "description": "The object under a click on viewport capture `seq`.",
                "annotations": { "readOnlyHint": true },
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "seq": { "type": "integer" },
                        "x": { "type": "number" },
                        "y": { "type": "number" }
                    },
                    "required": ["seq", "x", "y"]
                },
                "_meta": { "ui": { "visibility": ["app"] } }
            }),
        ]);
    }

    tools
}
