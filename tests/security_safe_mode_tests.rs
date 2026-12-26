//! Comprehensive adversarial & regression test suite for pure-Rust Safe Mode AST validation.

use blender_mcp_rust::safe_mode::{MAX_CODE_BYTES, is_safe, validate_code};

fn assert_blocked(code: &str, expected_substr: &str) {
    let err = validate_code(code).expect_err(&format!(
        "Expected script to be BLOCKED, but it passed:\n{code}"
    ));
    let msg = err.to_string().to_lowercase();
    assert!(
        msg.contains(&expected_substr.to_lowercase()),
        "Expected violation mentioning {expected_substr:?}, got: {err}"
    );
}

fn assert_allowed(code: &str) {
    if let Err(e) = validate_code(code) {
        panic!("Expected script to be ALLOWED, but got violation {e}:\n{code}");
    }
}

#[test]
fn blocks_dangerous_imports_and_submodules() {
    assert_blocked("import os", "not allowed");
    assert_blocked("import sys", "not allowed");
    assert_blocked("import subprocess", "not allowed");
    assert_blocked("import socket", "not allowed");
    assert_blocked("import pathlib", "not allowed");
    assert_blocked("import ctypes", "not allowed");
    assert_blocked("import numpy", "not allowed");
    assert_blocked("import bpy.utils.previews", "not allowed");
    assert_blocked("from random import SystemRandom", "not allowed");
    assert_blocked("from collections.abc import Mapping", "not allowed");
    assert_blocked("from math import *", "wildcard");
    assert_blocked("from . import foo", "relative");
    assert_blocked("import bpy as b", "aliasing");
    assert_blocked("from bpy import ops", "from-imports of bpy");
    assert_blocked("from math import _private", "private");
}

#[test]
fn blocks_forbidden_builtins_and_dynamic_type_factory() {
    assert_blocked("eval('1+1')", "eval");
    assert_blocked("exec('x=1')", "exec");
    assert_blocked("compile('1', 'a', 'eval')", "compile");
    assert_blocked("__import__('os')", "__import__");
    assert_blocked("open('/etc/passwd')", "open");
    assert_blocked("input()", "input");
    assert_blocked("breakpoint()", "breakpoint");
    assert_blocked("globals()", "globals");
    assert_blocked("locals()", "locals");
    assert_blocked("vars()", "vars");
    assert_blocked("dir()", "dir");
    assert_blocked("help()", "help");
    assert_blocked("type('Evil', (), {})", "three arguments");
    // 1-arg type() introspection is allowed
    assert_allowed("x = 1\nprint(type(x))");
}

#[test]
fn blocks_fstring_and_comprehension_escapes() {
    assert_blocked("x = f'{eval(\"1\")}'", "eval");
    assert_blocked("x = f'{(1).__class__}'", "escape");
    assert_blocked(
        "y = [c for c in ().__class__.__base__.__subclasses__()]",
        "escape",
    );
    assert_blocked("d = {k: open(k) for k in ['a']}", "open");
    assert_blocked("g = (x.__globals__ for x in [1])", "escape");
}

#[test]
fn blocks_module_laundering_and_unrooted_navigation() {
    assert_blocked("import bpy\nx = bpy", "dotted path");
    assert_blocked("import bpy\ndef f(m):\n    return m\nf(bpy)", "dotted path");
    assert_blocked("import bpy\no = bpy.ops", "module namespace");
    assert_blocked("import bpy\nw = bpy.ops.wm", "module namespace");
    assert_blocked(
        "import bpy\n[bpy][0].ops.wm.append(filepath='a.blend')",
        "unresolvable receiver",
    );
    assert_blocked("import bpy\n[bpy][0].ops.wm.quit_blender()", "terminates");
    assert_blocked("import bpy\n{'b': bpy}['b'].app.handlers", "handlers");
    assert_blocked("import bpy\n(bpy,)[0].utils.execfile('x.py')", "execfile");
}

#[test]
fn blocks_getattr_setattr_delattr_bypasses() {
    assert_blocked("import bpy\ngetattr(bpy, 'op' + 's')", "literal string");
    assert_blocked("import bpy\ngetattr(bpy, 'ops')", "module namespace");
    assert_blocked("import bpy\ngetattr(bpy, '__class__')", "escape");
    assert_blocked("import bpy\ngetattr(bpy.data, 'texts')", "texts");
    assert_blocked(
        "import bpy\nsetattr(bpy.context.scene, 'expression', '1')",
        "expression",
    );
    assert_blocked("import bpy\ndelattr(bpy.context.scene, 'script')", "script");
    assert_blocked("import bpy\ngetattr(bpy)", "requires an explicit");
}

#[test]
fn blocks_shadowing_and_dunder_bindings() {
    assert_blocked("import bpy\nbpy = 123", "rebind imported module");
    assert_blocked("len = 42", "rebind builtin");
    assert_blocked("print = 1", "rebind builtin");
    assert_blocked("open = 1", "cannot define");
    assert_blocked("def f(len):\n    return len", "rebind builtin");
    assert_blocked("def f(open):\n    return open", "cannot define");
    assert_blocked("__foo__ = 1", "dunder");
    assert_blocked(
        "try:\n    pass\nexcept Exception as len:\n    pass",
        "rebind builtin",
    );
}

#[test]
fn blocks_all_forbidden_bpy_surfaces_and_persistence() {
    let cases = [
        (
            "import bpy\nbpy.app.handlers.load_post.append(1)",
            "handler",
        ),
        ("import bpy\nbpy.app.timers.register(1)", "timers"),
        (
            "import bpy\nbpy.app.driver_namespace['x'] = 1",
            "driver_namespace",
        ),
        (
            "import bpy\nbpy.utils.register_class(1)",
            "class registration",
        ),
        ("import bpy\nbpy.utils.execfile('a.py')", "execfile"),
        ("import bpy\nbpy.utils.load_scripts()", "load_scripts"),
        ("import bpy\nbpy.data.texts.new('a')", "text datablocks"),
        (
            "import bpy\nbpy.data.libraries.load('a.blend')",
            "library loading",
        ),
        (
            "import bpy\nbpy.ops.script.python_file_run(filepath='a.py')",
            "executes a python file",
        ),
        ("import bpy\nbpy.ops.script.reload()", "bpy.ops.script"),
        ("import bpy\nbpy.ops.text.run_script()", "text datablock"),
        (
            "import bpy\nbpy.ops.text.open(filepath='a.py')",
            "bpy.ops.text",
        ),
        (
            "import bpy\nbpy.ops.preferences.addon_install(filepath='a.py')",
            "installs an addon",
        ),
        (
            "import bpy\nbpy.ops.preferences.reset_default_theme()",
            "bpy.ops.preferences",
        ),
        (
            "import bpy\nbpy.ops.extensions.package_install()",
            "bpy.ops.extensions",
        ),
        ("import bpy\nbpy.ops.console.execute()", "bpy.ops.console"),
        (
            "import bpy\nbpy.ops.wm.append(filepath='a.blend')",
            "appends datablocks",
        ),
        (
            "import bpy\nbpy.ops.wm.link(filepath='a.blend')",
            "links datablocks",
        ),
        ("import bpy\nbpy.ops.wm.save_homefile()", "startup file"),
        (
            "import bpy\nbpy.ops.wm.url_open(url='https://example.com')",
            "browser",
        ),
        (
            "import bpy\nbpy.ops.wm.path_open(filepath='/tmp')",
            "OS handler",
        ),
        ("import bpy\nbpy.ops.wm.quit_blender()", "terminates"),
        (
            "import bpy\nbpy.types.Object.custom_prop = 1",
            "persistent RNA",
        ),
        (
            "import bpy\nobj = bpy.context.active_object\nobj.driver_add('location')",
            "drivers",
        ),
        (
            "import bpy\nd = bpy.context.scene\nd.expression = '1+1'",
            "driver expressions",
        ),
        (
            "import bpy\nd = bpy.context.scene\nd.use_scripts_auto_execute = True",
            "embedded scripts",
        ),
        (
            "import bpy\nd = bpy.context.scene\nd.script_directory = '/tmp'",
            "script search path",
        ),
        (
            "import bpy\nbpy.context.preferences.filepaths.script_directories.new()",
            "script search path",
        ),
    ];
    for (code, expected) in cases {
        assert_blocked(code, expected);
    }
}

#[test]
fn blocks_use_scripts_and_kwargs_on_file_load_ops() {
    assert_blocked(
        "import bpy\nbpy.ops.wm.open_mainfile(filepath='a.blend', use_scripts=True)",
        "use_scripts",
    );
    assert_blocked(
        "import bpy\nbpy.ops.wm.revert_mainfile(use_scripts=True)",
        "use_scripts",
    );
    assert_blocked(
        "import bpy\nopts = {'filepath': 'a.blend'}\nbpy.ops.wm.open_mainfile(**opts)",
        "** arguments",
    );
    assert_blocked(
        "import bpy\nopts = {}\nbpy.ops.wm.recover_last_session(**opts)",
        "** arguments",
    );
    // Opening a file without use_scripts or **kwargs is allowed
    assert_allowed("import bpy\nbpy.ops.wm.open_mainfile(filepath='/tmp/scene.blend')");
}

#[test]
fn blocks_disallowed_ast_constructs_and_computed_calls() {
    assert_blocked("class A:\n    pass", "class definitions");
    assert_blocked("f = lambda x: x", "lambdas");
    assert_blocked("def f():\n    global x\n    x = 1", "global");
    assert_blocked(
        "def f():\n    x = 1\n    def g():\n        nonlocal x",
        "nonlocal",
    );
    assert_blocked("async def f():\n    pass", "async");
    assert_blocked("def f():\n    yield 1", "generators");
    assert_blocked("def f():\n    yield from [1]", "generators");
    assert_blocked("if (x := 1):\n    pass", "walrus");
    assert_blocked(
        "x = 1\nmatch x:\n    case 1:\n        pass",
        "pattern matching",
    );
    assert_blocked(
        "def dec(f):\n    return f\n@dec\ndef g():\n    pass",
        "decorators",
    );
    assert_blocked("fns = [print]\nfns[0]('hi')", "computed call");
    assert_blocked(
        "def a():\n    return 1\nfor fn in [a]:\n    fn()",
        "not a known callable",
    );
}

#[test]
fn enforces_source_limits_and_reports_syntax_lines() {
    assert_blocked("x = 1\0", "NUL byte");
    let huge = "x = 1\n".repeat(MAX_CODE_BYTES / 5);
    assert_blocked(&huge, "exceeds");
    let deep = format!("{}{}{}", "[".repeat(30), "1", "]".repeat(30));
    assert_blocked(&deep, "nests deeper");
    let bad = "x = 1\ny = (\n";
    let (ok, reason) = is_safe(bad);
    assert!(!ok);
    assert!(reason.contains("syntax error"), "got: {reason}");
}

#[test]
fn allows_realistic_complex_blender_workflows() {
    let scene_script = r#"
import bpy
import bmesh
import math
import random
from mathutils import Vector, Euler

def build_procedural_arch(name, segments=12, radius=2.0):
    mesh = bpy.data.meshes.new(name)
    obj = bpy.data.objects.new(name, mesh)
    bpy.context.scene.collection.objects.link(obj)
    bm = bmesh.new()
    try:
        for i in range(segments + 1):
            theta = math.pi * i / segments
            pt = Vector((math.cos(theta) * radius, 0.0, math.sin(theta) * radius))
            bm.verts.new(pt)
        bm.to_mesh(mesh)
    finally:
        bm.free()
    return obj

def assign_pbr_material(obj, color):
    mat = bpy.data.materials.new(name=f"{obj.name}_Mat")
    mat.use_nodes = True
    bsdf = next(n for n in mat.node_tree.nodes if n.type == "BSDF_PRINCIPLED")
    bsdf.inputs["Base Color"].default_value = color
    bsdf.inputs["Roughness"].default_value = 0.35
    obj.data.materials.append(mat)

arch = build_procedural_arch("StoneArch", segments=16, radius=2.5)
assign_pbr_material(arch, (0.65, 0.62, 0.58, 1.0))
arch.rotation_euler = Euler((0.0, 0.0, math.radians(45.0)), "XYZ")
arch.keyframe_insert(data_path="rotation_euler", frame=1)
arch.rotation_euler.z = math.radians(90.0)
arch.keyframe_insert(data_path="rotation_euler", frame=48)
bpy.context.scene.render.filepath = "/tmp/arch_preview.png"
bpy.ops.render.render(write_still=True)
bpy.ops.export_scene.gltf(filepath="/tmp/arch.glb")
print("Built", arch.name, "seed", random.randint(1, 10))
"#;
    assert_allowed(scene_script);
}
