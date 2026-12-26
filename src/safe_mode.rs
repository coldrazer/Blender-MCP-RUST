//! Opt-in pure-Rust Python AST allowlist validator for `execute_blender_code`.
//!
//! Activated when `BLENDER_MCP_SAFE_MODE=1`. Uses `rustpython-parser` to parse
//! Python source into an AST without needing a Python runtime, then enforces a
//! deny-by-default policy against interpreter escapes, filesystem/process/network
//! modules, persistent handlers/timers/drivers/classes, and external `.blend`
//! datablock loading.

use rustpython_parser::ast::{
    self, Arguments, Comprehension, Constant, ExceptHandler, Expr, ExprAttribute, ExprCall,
    ExprContext, ExprName, Stmt,
};
use rustpython_parser::{parse, Mode};
use std::collections::HashSet;
use std::fmt;

pub const MAX_CODE_BYTES: usize = 200_000;
pub const MAX_AST_NODES: usize = 20_000;
pub const MAX_NESTING_DEPTH: usize = 24;

#[derive(Debug, Clone)]
pub struct SandboxViolation {
    pub message: String,
    pub line: Option<usize>,
}

impl SandboxViolation {
    fn new(message: impl Into<String>, line: Option<usize>) -> Self {
        Self {
            message: message.into(),
            line,
        }
    }
}

impl fmt::Display for SandboxViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(line) = self.line {
            write!(f, "line {line}: {}", self.message)
        } else {
            write!(f, "{}", self.message)
        }
    }
}

impl std::error::Error for SandboxViolation {}

pub const ALLOWED_MODULES: &[&str] = &[
    "bpy",
    "bmesh",
    "mathutils",
    "math",
    "cmath",
    "random",
    "colorsys",
    "json",
    "itertools",
    "functools",
    "collections",
    "statistics",
    "string",
    "re",
    "enum",
    "dataclasses",
    "typing",
    "decimal",
    "fractions",
    "textwrap",
    "unicodedata",
    "uuid",
    "copy",
    "heapq",
    "bisect",
    "array",
];

const DENIED_SUBMODULES: &[&str] = &[
    "bpy.utils.previews",
    "random.SystemRandom",
    "collections.abc",
];

const DENIED_IMPORT_NAMES: &[&str] = &[
    "system",
    "popen",
    "SystemRandom",
    "previews",
    "path",
    "environ",
    "exit",
    "argv",
    "modules",
    "builtins",
    "__builtins__",
    "__import__",
    "__loader__",
    "__spec__",
    "reload",
    "import_module",
    "find_spec",
    "util",
];

pub const ALLOWED_BUILTINS: &[&str] = &[
    "bool",
    "int",
    "float",
    "complex",
    "str",
    "bytes",
    "bytearray",
    "list",
    "tuple",
    "set",
    "frozenset",
    "dict",
    "slice",
    "abs",
    "round",
    "min",
    "max",
    "sum",
    "pow",
    "divmod",
    "hex",
    "oct",
    "bin",
    "ord",
    "chr",
    "len",
    "range",
    "enumerate",
    "zip",
    "map",
    "filter",
    "reversed",
    "sorted",
    "all",
    "any",
    "iter",
    "next",
    "isinstance",
    "issubclass",
    "callable",
    "repr",
    "format",
    "hash",
    "id",
    "print",
    "type",
    "Exception",
    "ValueError",
    "TypeError",
    "KeyError",
    "IndexError",
    "RuntimeError",
    "AttributeError",
    "ZeroDivisionError",
    "StopIteration",
    "NotImplementedError",
    "ArithmeticError",
    "OverflowError",
    "LookupError",
    "AssertionError",
    "FloatingPointError",
    "True",
    "False",
    "None",
    "NotImplemented",
    "Ellipsis",
];

fn forbidden_callable_reason(name: &str) -> Option<&'static str> {
    Some(match name {
        "eval" => "eval() executes arbitrary expressions",
        "exec" => "exec() executes arbitrary code",
        "compile" => "compile() produces executable code objects",
        "__import__" => "__import__() bypasses the import allowlist",
        "open" => "open() grants raw filesystem access; use bpy operators for file work",
        "input" => "input() blocks Blender's main thread on stdin",
        "breakpoint" => "breakpoint() drops into a debugger with full process access",
        "exit" => "exit() terminates the host process",
        "quit" => "quit() terminates the host process",
        "globals" => "globals() exposes the module namespace",
        "locals" => "locals() exposes the enclosing namespace",
        "vars" => "vars() exposes an object's __dict__",
        "dir" => "dir() enumerates attributes for use in dynamic lookups",
        "help" => "help() imports arbitrary modules via pydoc",
        "memoryview" => "memoryview() enables raw buffer manipulation",
        "super" => "super() reaches base classes that may be blocked types",
        "object" => "bare object() is used to reach __subclasses__ chains",
        "staticmethod" => "descriptor construction is not needed in scripts",
        "classmethod" => "descriptor construction is not needed in scripts",
        "property" => "descriptor construction is not needed in scripts",
        "copyright" => "site builtins expose module internals",
        "credits" => "site builtins expose module internals",
        "license" => "site builtins expose module internals",
        _ => return None,
    })
}

fn is_literal_only_attr_call(name: &str) -> bool {
    matches!(name, "getattr" | "setattr" | "delattr" | "hasattr")
}

const FORBIDDEN_ATTRS: &[&str] = &[
    "__class__",
    "__bases__",
    "__base__",
    "__subclasses__",
    "__mro__",
    "mro",
    "__globals__",
    "__code__",
    "__closure__",
    "__func__",
    "__self__",
    "__builtins__",
    "__dict__",
    "__getattribute__",
    "__getattr__",
    "__setattr__",
    "__delattr__",
    "__reduce__",
    "__reduce_ex__",
    "__init_subclass__",
    "__subclasshook__",
    "__import__",
    "__loader__",
    "__spec__",
    "__package__",
    "__file__",
    "__path__",
    "__module__",
    "__qualname__",
    "__wrapped__",
    "func_globals",
    "func_code",
    "func_closure",
    "gi_frame",
    "cr_frame",
    "f_globals",
    "f_locals",
    "f_builtins",
    "f_back",
    "tb_frame",
    "__objclass__",
    "__weakref__",
    "__annotations__",
    "__defaults__",
    "__kwdefaults__",
    "__new__",
    "__init__",
    "__call__",
    "__getstate__",
    "__setstate__",
    "__sizeof__",
    "__format__",
    "__doc__",
];

const FORBIDDEN_BPY_PATHS: &[(&str, &str)] = &[
    (
        "bpy.app.driver_namespace",
        "driver_namespace injects globals into driver eval",
    ),
    (
        "bpy.app.handlers",
        "handler registration persists code past this script",
    ),
    ("bpy.app.timers", "timers persist code past this script"),
    (
        "bpy.app.binary_path",
        "exposes the Blender executable path for re-launch",
    ),
    (
        "bpy.utils.register_class",
        "class registration persists code past this script",
    ),
    (
        "bpy.utils.unregister_class",
        "class registration persists code past this script",
    ),
    (
        "bpy.utils.register_classes_factory",
        "class registration persists code",
    ),
    ("bpy.utils.execfile", "executes a file from disk"),
    ("bpy.utils.load_scripts", "executes scripts from disk"),
    (
        "bpy.utils.script_paths",
        "enumerates disk locations for script loading",
    ),
    (
        "bpy.utils.user_resource",
        "resolves writable on-disk resource paths",
    ),
    (
        "bpy.utils.modules_from_path",
        "imports arbitrary modules from disk",
    ),
    (
        "bpy.utils.refresh_script_paths",
        "reloads scripts from disk",
    ),
    (
        "bpy.data.texts",
        "text datablocks are an execution path (Run Script)",
    ),
    (
        "bpy.data.scripts",
        "script datablocks are an execution path",
    ),
    (
        "bpy.data.libraries",
        "library loading links external .blend files, which can carry code",
    ),
    (
        "bpy.props",
        "property registration persists definitions past this script",
    ),
    (
        "bpy.types.Operator",
        "defining operators registers persistent code",
    ),
    (
        "bpy.types.Panel",
        "defining panels registers persistent UI code",
    ),
    (
        "bpy.types.AddonPreferences",
        "addon preference classes persist",
    ),
    ("bpy.types.Macro", "macros chain operator execution"),
    (
        "bpy.ops.wm.append",
        "appends datablocks from an external .blend (code can ride along)",
    ),
    (
        "bpy.ops.wm.link",
        "links datablocks from an external .blend (code can ride along)",
    ),
    (
        "bpy.ops.wm.lib_relocate",
        "repoints a library at an arbitrary .blend",
    ),
    ("bpy.ops.wm.lib_reload", "reloads a library from disk"),
    (
        "bpy.ops.wm.save_homefile",
        "overwrites the user's startup file",
    ),
    ("bpy.ops.wm.url_open", "opens a URL in the user's browser"),
    (
        "bpy.ops.wm.path_open",
        "opens a path with the OS handler",
    ),
    (
        "bpy.ops.wm.console_toggle",
        "exposes an interactive Python console",
    ),
    ("bpy.ops.wm.quit_blender", "terminates the host process"),
    (
        "bpy.ops.render.play_rendered_anim",
        "launches an external player process",
    ),
    (
        "bpy.context.preferences.filepaths.script_directories",
        "adds a persistent script search path Blender loads code from",
    ),
];

const FORBIDDEN_OPS_PREFIXES: &[&str] = &[
    "bpy.ops.script",
    "bpy.ops.text",
    "bpy.ops.preferences",
    "bpy.ops.extensions",
    "bpy.ops.console",
];

const MODULE_NAVIGATION: &[&str] = &[
    "ops",
    "utils",
    "app",
    "props",
    "types",
    "wm",
    "script",
    "preferences",
    "extensions",
];

fn forbidden_bare_attr_reason(attr: &str) -> Option<&'static str> {
    Some(match attr {
        "driver_namespace" => "driver_namespace injects globals into driver expression eval",
        "register_class" | "unregister_class" => {
            "class registration persists code past this script"
        }
        "execfile" => "executes a file from disk",
        "load_scripts" => "executes scripts from disk",
        "save_homefile" => "overwrites the user's startup file",
        "quit_blender" => "terminates the host process",
        "url_open" => "opens a URL in the user's browser",
        "path_open" => "opens a path with the OS handler",
        "console_toggle" => "exposes an interactive Python console",
        "as_pointer" => "leaks a raw memory address usable with ctypes",
        "driver_add" => "drivers evaluate python expressions on every frame",
        "driver_remove" => "driver manipulation is part of the driver eval surface",
        "texts" => "text datablocks are an execution path (Run Script)",
        "scripts" => "script datablocks are an execution path",
        "libraries" => "library loading links external .blend files, which can carry code",
        "handlers" | "app_handlers" => "handler registration persists code past this script",
        "timers" => "timers persist code past this script",
        "binary_path" => "exposes the Blender executable path for re-launch",
        "user_resource" => "resolves writable on-disk resource paths",
        "script_paths" => "enumerates disk locations for script loading",
        "script_directories" => "adds a persistent script search path Blender loads code from",
        "modules_from_path" => "imports arbitrary modules from disk",
        "python_file_run" => "executes a python file from disk",
        "run_script" => "executes a text datablock as python",
        "addon_install" => "installs an addon from disk",
        "addon_enable" => "enables an addon, executing its module-level code",
        _ => return None,
    })
}

fn forbidden_assign_attr_reason(attr: &str) -> Option<&'static str> {
    Some(match attr {
        "expression" => "driver expressions are evaluated by Blender as python",
        "script" => "script nodes execute their assigned datablock",
        "use_self" => "enables driver expression access to the owning datablock",
        "script_directory" => "redirects Blender's script search path",
        "use_scripts_auto_execute" => "enables automatic execution of embedded scripts",
        _ => return None,
    })
}

const TRUST_KEYWORD: &str = "use_scripts";

fn is_file_load_op(path: &str) -> bool {
    matches!(
        path,
        "bpy.ops.wm.open_mainfile"
            | "bpy.ops.wm.revert_mainfile"
            | "bpy.ops.wm.recover_auto_save"
            | "bpy.ops.wm.recover_last_session"
    )
}

fn path_is_blocked(path: &str) -> Option<String> {
    for &(prefix, reason) in FORBIDDEN_BPY_PATHS {
        if path == prefix || path.starts_with(&format!("{prefix}.")) {
            return Some(reason.to_string());
        }
    }
    for &prefix in FORBIDDEN_OPS_PREFIXES {
        if path == prefix || path.starts_with(&format!("{prefix}.")) {
            return Some(format!("{prefix}.* executes code or installs addons"));
        }
    }
    None
}

fn attr_chain(expr: &Expr) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    let mut cur = expr;
    while let Expr::Attribute(a) = cur {
        parts.push(a.attr.as_str());
        cur = &a.value;
    }
    if let Expr::Name(n) = cur {
        parts.push(n.id.as_str());
        parts.reverse();
        Some(parts.join("."))
    } else {
        None
    }
}

struct LineIndex {
    starts: Vec<usize>,
}

impl LineIndex {
    fn new(code: &str) -> Self {
        let mut starts = vec![0];
        for (idx, b) in code.bytes().enumerate() {
            if b == b'\n' {
                starts.push(idx + 1);
            }
        }
        Self { starts }
    }

    fn line_of(&self, offset: u32) -> usize {
        let off = offset as usize;
        match self.starts.binary_search(&off) {
            Ok(idx) => idx + 1,
            Err(idx) => idx,
        }
    }
}

struct Validator<'a> {
    lines: &'a LineIndex,
    imported: HashSet<String>,
    bound: HashSet<String>,
    functions: HashSet<String>,
    from_imported: HashSet<String>,
    node_count: usize,
}

impl<'a> Validator<'a> {
    fn new(lines: &'a LineIndex) -> Self {
        Self {
            lines,
            imported: HashSet::new(),
            bound: HashSet::new(),
            functions: HashSet::new(),
            from_imported: HashSet::new(),
            node_count: 0,
        }
    }

    fn fail(&self, message: impl Into<String>, offset: u32) -> SandboxViolation {
        SandboxViolation::new(message, Some(self.lines.line_of(offset)))
    }

    fn bump(&mut self, depth: usize, offset: u32) -> Result<(), SandboxViolation> {
        self.node_count += 1;
        if self.node_count > MAX_AST_NODES {
            return Err(self.fail(format!("script exceeds {MAX_AST_NODES} AST nodes"), offset));
        }
        if depth > MAX_NESTING_DEPTH {
            return Err(self.fail(
                format!("script nests deeper than {MAX_NESTING_DEPTH} levels"),
                offset,
            ));
        }
        Ok(())
    }

    fn check_bind(&mut self, name: &str, offset: u32) -> Result<(), SandboxViolation> {
        if self.imported.contains(name) {
            return Err(self.fail(
                format!(
                    "cannot rebind imported module name {name:?}; shadowing modules defeats path-based checks"
                ),
                offset,
            ));
        }
        if forbidden_callable_reason(name).is_some() || is_literal_only_attr_call(name) {
            return Err(self.fail(
                format!(
                    "cannot define {name:?}; rebinding a blocked builtin name is how a script smuggles the real one back in"
                ),
                offset,
            ));
        }
        if ALLOWED_BUILTINS.contains(&name) {
            return Err(self.fail(
                format!(
                    "cannot rebind builtin name {name:?}; shadowing makes later calls to it unverifiable"
                ),
                offset,
            ));
        }
        if name.starts_with("__") && name.ends_with("__") {
            return Err(self.fail(format!("cannot bind dunder name {name:?}"), offset));
        }
        self.bound.insert(name.to_string());
        Ok(())
    }

    fn prescan_stmts(&mut self, stmts: &[Stmt]) {
        for stmt in stmts {
            self.prescan_stmt(stmt);
        }
    }

    fn prescan_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Import(imp) => {
                for alias in &imp.names {
                    if alias.asname.is_none() {
                        let root = alias.name.split('.').next().unwrap_or("");
                        self.imported.insert(root.to_string());
                    }
                }
            }
            Stmt::ImportFrom(imp) => {
                for alias in &imp.names {
                    if alias.name.as_str() != "*" {
                        let bound_name = alias
                            .asname
                            .as_ref()
                            .map(|a| a.as_str())
                            .unwrap_or_else(|| alias.name.as_str());
                        self.bound.insert(bound_name.to_string());
                        self.from_imported.insert(bound_name.to_string());
                    }
                }
            }
            Stmt::FunctionDef(f) => {
                self.functions.insert(f.name.to_string());
                self.bound.insert(f.name.to_string());
                self.prescan_args(&f.args);
                self.prescan_stmts(&f.body);
            }
            Stmt::Assign(a) => {
                for t in &a.targets {
                    self.prescan_expr(t);
                }
                self.prescan_expr(&a.value);
            }
            Stmt::AugAssign(a) => {
                self.prescan_expr(&a.target);
                self.prescan_expr(&a.value);
            }
            Stmt::AnnAssign(a) => {
                self.prescan_expr(&a.target);
                if let Some(v) = &a.value {
                    self.prescan_expr(v);
                }
            }
            Stmt::Delete(d) => {
                for t in &d.targets {
                    self.prescan_expr(t);
                }
            }
            Stmt::For(f) => {
                self.prescan_expr(&f.target);
                self.prescan_expr(&f.iter);
                self.prescan_stmts(&f.body);
                self.prescan_stmts(&f.orelse);
            }
            Stmt::While(w) => {
                self.prescan_expr(&w.test);
                self.prescan_stmts(&w.body);
                self.prescan_stmts(&w.orelse);
            }
            Stmt::If(i) => {
                self.prescan_expr(&i.test);
                self.prescan_stmts(&i.body);
                self.prescan_stmts(&i.orelse);
            }
            Stmt::With(w) => {
                for item in &w.items {
                    self.prescan_expr(&item.context_expr);
                    if let Some(v) = &item.optional_vars {
                        self.prescan_expr(v);
                    }
                }
                self.prescan_stmts(&w.body);
            }
            Stmt::Try(t) => {
                self.prescan_stmts(&t.body);
                for h in &t.handlers {
                    let ExceptHandler::ExceptHandler(eh) = h;
                    if let Some(name) = &eh.name {
                        self.bound.insert(name.to_string());
                    }
                    self.prescan_stmts(&eh.body);
                }
                self.prescan_stmts(&t.orelse);
                self.prescan_stmts(&t.finalbody);
            }
            Stmt::TryStar(t) => {
                self.prescan_stmts(&t.body);
                for h in &t.handlers {
                    let ExceptHandler::ExceptHandler(eh) = h;
                    if let Some(name) = &eh.name {
                        self.bound.insert(name.to_string());
                    }
                    self.prescan_stmts(&eh.body);
                }
                self.prescan_stmts(&t.orelse);
                self.prescan_stmts(&t.finalbody);
            }
            Stmt::Expr(e) => self.prescan_expr(&e.value),
            Stmt::Return(r) => {
                if let Some(v) = &r.value {
                    self.prescan_expr(v);
                }
            }
            Stmt::Assert(a) => {
                self.prescan_expr(&a.test);
                if let Some(m) = &a.msg {
                    self.prescan_expr(m);
                }
            }
            Stmt::Raise(r) => {
                if let Some(e) = &r.exc {
                    self.prescan_expr(e);
                }
                if let Some(c) = &r.cause {
                    self.prescan_expr(c);
                }
            }
            _ => {}
        }
    }

    fn prescan_args(&mut self, args: &Arguments) {
        for a in args
            .posonlyargs
            .iter()
            .chain(args.args.iter())
            .chain(args.kwonlyargs.iter())
        {
            self.bound.insert(a.def.arg.to_string());
        }
        if let Some(v) = &args.vararg {
            self.bound.insert(v.arg.to_string());
        }
        if let Some(k) = &args.kwarg {
            self.bound.insert(k.arg.to_string());
        }
    }

    fn prescan_expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Name(n) => {
                if matches!(n.ctx, ExprContext::Store | ExprContext::Del) {
                    self.bound.insert(n.id.to_string());
                }
            }
            Expr::Tuple(t) => t.elts.iter().for_each(|e| self.prescan_expr(e)),
            Expr::List(l) => l.elts.iter().for_each(|e| self.prescan_expr(e)),
            Expr::Starred(s) => self.prescan_expr(&s.value),
            Expr::ListComp(c) => {
                for g in &c.generators {
                    self.prescan_expr(&g.target);
                    self.prescan_expr(&g.iter);
                }
                self.prescan_expr(&c.elt);
            }
            Expr::SetComp(c) => {
                for g in &c.generators {
                    self.prescan_expr(&g.target);
                    self.prescan_expr(&g.iter);
                }
                self.prescan_expr(&c.elt);
            }
            Expr::DictComp(c) => {
                for g in &c.generators {
                    self.prescan_expr(&g.target);
                    self.prescan_expr(&g.iter);
                }
                self.prescan_expr(&c.key);
                self.prescan_expr(&c.value);
            }
            Expr::GeneratorExp(c) => {
                for g in &c.generators {
                    self.prescan_expr(&g.target);
                    self.prescan_expr(&g.iter);
                }
                self.prescan_expr(&c.elt);
            }
            _ => {}
        }
    }

    fn visit_stmts(&mut self, stmts: &[Stmt], depth: usize) -> Result<(), SandboxViolation> {
        for stmt in stmts {
            self.visit_stmt(stmt, depth + 1)?;
        }
        Ok(())
    }

    fn visit_stmt(&mut self, stmt: &Stmt, depth: usize) -> Result<(), SandboxViolation> {
        match stmt {
            Stmt::Import(imp) => {
                let off = imp.range.start().to_u32();
                self.bump(depth, off)?;
                for alias in &imp.names {
                    let name = alias.name.as_str();
                    let root = name.split('.').next().unwrap_or("");
                    if !ALLOWED_MODULES.contains(&root) {
                        return Err(self.fail(format!("import of {name:?} is not allowed"), off));
                    }
                    if DENIED_SUBMODULES.contains(&name) {
                        return Err(self.fail(format!("import of {name:?} is not allowed"), off));
                    }
                    if let Some(asname) = &alias.asname {
                        return Err(self.fail(
                            format!(
                                "import aliasing ({name} as {asname}) is not allowed; it hides the module from path checks"
                            ),
                            off,
                        ));
                    }
                    self.imported.insert(root.to_string());
                }
                Ok(())
            }
            Stmt::ImportFrom(imp) => {
                let off = imp.range.start().to_u32();
                self.bump(depth, off)?;
                if imp.level.is_some_and(|l| l.to_u32() > 0) {
                    return Err(self.fail("relative imports are not allowed", off));
                }
                let module = imp.module.as_ref().map(|m| m.as_str()).unwrap_or("");
                let root = module.split('.').next().unwrap_or("");
                if !ALLOWED_MODULES.contains(&root) || DENIED_SUBMODULES.contains(&module) {
                    return Err(self.fail(format!("import from {module:?} is not allowed"), off));
                }
                if root == "bpy" {
                    return Err(self.fail(
                        "from-imports of bpy are not allowed; use `import bpy` and full dotted paths so they can be checked",
                        off,
                    ));
                }
                for alias in &imp.names {
                    let name = alias.name.as_str();
                    if name == "*" {
                        return Err(
                            self.fail("wildcard import hides what enters the namespace", off)
                        );
                    }
                    if DENIED_IMPORT_NAMES.contains(&name) {
                        return Err(self.fail(
                            format!("importing {name:?} from {module:?} is not allowed"),
                            off,
                        ));
                    }
                    if name.starts_with('_') {
                        return Err(self.fail(
                            format!("importing private name {name:?} is not allowed"),
                            off,
                        ));
                    }
                    let bound = alias.asname.as_ref().map(|a| a.as_str()).unwrap_or(name);
                    self.check_bind(bound, off)?;
                }
                Ok(())
            }
            Stmt::FunctionDef(f) => {
                let off = f.range.start().to_u32();
                self.bump(depth, off)?;
                if !f.decorator_list.is_empty() {
                    return Err(self.fail(
                        "decorators are not allowed; they apply arbitrary callables to function objects",
                        off,
                    ));
                }
                self.check_bind(f.name.as_str(), off)?;
                self.visit_arguments(&f.args, depth + 1, off)?;
                if let Some(ret) = &f.returns {
                    self.visit_expr(ret, depth + 1, false)?;
                }
                self.visit_stmts(&f.body, depth)
            }
            Stmt::Expr(e) => {
                self.bump(depth, e.range.start().to_u32())?;
                self.visit_expr(&e.value, depth + 1, false)
            }
            Stmt::Assign(a) => {
                self.bump(depth, a.range.start().to_u32())?;
                for t in &a.targets {
                    self.visit_expr(t, depth + 1, false)?;
                }
                self.visit_expr(&a.value, depth + 1, false)
            }
            Stmt::AugAssign(a) => {
                self.bump(depth, a.range.start().to_u32())?;
                self.visit_expr(&a.target, depth + 1, false)?;
                self.visit_expr(&a.value, depth + 1, false)
            }
            Stmt::AnnAssign(a) => {
                self.bump(depth, a.range.start().to_u32())?;
                self.visit_expr(&a.target, depth + 1, false)?;
                self.visit_expr(&a.annotation, depth + 1, false)?;
                if let Some(v) = &a.value {
                    self.visit_expr(v, depth + 1, false)?;
                }
                Ok(())
            }
            Stmt::Delete(d) => {
                self.bump(depth, d.range.start().to_u32())?;
                for t in &d.targets {
                    self.visit_expr(t, depth + 1, false)?;
                }
                Ok(())
            }
            Stmt::Pass(p) => self.bump(depth, p.range.start().to_u32()),
            Stmt::Break(b) => self.bump(depth, b.range.start().to_u32()),
            Stmt::Continue(c) => self.bump(depth, c.range.start().to_u32()),
            Stmt::Return(r) => {
                self.bump(depth, r.range.start().to_u32())?;
                if let Some(v) = &r.value {
                    self.visit_expr(v, depth + 1, false)?;
                }
                Ok(())
            }
            Stmt::If(i) => {
                self.bump(depth, i.range.start().to_u32())?;
                self.visit_expr(&i.test, depth + 1, false)?;
                self.visit_stmts(&i.body, depth)?;
                self.visit_stmts(&i.orelse, depth)
            }
            Stmt::For(f) => {
                self.bump(depth, f.range.start().to_u32())?;
                self.visit_expr(&f.target, depth + 1, false)?;
                self.visit_expr(&f.iter, depth + 1, false)?;
                self.visit_stmts(&f.body, depth)?;
                self.visit_stmts(&f.orelse, depth)
            }
            Stmt::While(w) => {
                self.bump(depth, w.range.start().to_u32())?;
                self.visit_expr(&w.test, depth + 1, false)?;
                self.visit_stmts(&w.body, depth)?;
                self.visit_stmts(&w.orelse, depth)
            }
            Stmt::With(w) => {
                self.bump(depth, w.range.start().to_u32())?;
                for item in &w.items {
                    self.visit_expr(&item.context_expr, depth + 1, false)?;
                    if let Some(v) = &item.optional_vars {
                        self.visit_expr(v, depth + 1, false)?;
                    }
                }
                self.visit_stmts(&w.body, depth)
            }
            Stmt::Try(t) => {
                self.bump(depth, t.range.start().to_u32())?;
                self.visit_stmts(&t.body, depth)?;
                for h in &t.handlers {
                    self.visit_except_handler(h, depth + 1)?;
                }
                self.visit_stmts(&t.orelse, depth)?;
                self.visit_stmts(&t.finalbody, depth)
            }
            Stmt::TryStar(t) => {
                self.bump(depth, t.range.start().to_u32())?;
                self.visit_stmts(&t.body, depth)?;
                for h in &t.handlers {
                    self.visit_except_handler(h, depth + 1)?;
                }
                self.visit_stmts(&t.orelse, depth)?;
                self.visit_stmts(&t.finalbody, depth)
            }
            Stmt::Raise(r) => {
                self.bump(depth, r.range.start().to_u32())?;
                if let Some(e) = &r.exc {
                    self.visit_expr(e, depth + 1, false)?;
                }
                if let Some(c) = &r.cause {
                    self.visit_expr(c, depth + 1, false)?;
                }
                Ok(())
            }
            Stmt::Assert(a) => {
                self.bump(depth, a.range.start().to_u32())?;
                self.visit_expr(&a.test, depth + 1, false)?;
                if let Some(m) = &a.msg {
                    self.visit_expr(m, depth + 1, false)?;
                }
                Ok(())
            }
            Stmt::ClassDef(c) => Err(self.fail(
                "class definitions are the registration path for persistent bpy types",
                c.range.start().to_u32(),
            )),
            Stmt::Global(g) => Err(self.fail(
                "global rebinds module-scope names",
                g.range.start().to_u32(),
            )),
            Stmt::Nonlocal(n) => Err(self.fail(
                "nonlocal rebinds enclosing-scope names",
                n.range.start().to_u32(),
            )),
            Stmt::AsyncFunctionDef(a) => Err(self.fail(
                "async has no event loop in Blender's main thread",
                a.range.start().to_u32(),
            )),
            Stmt::AsyncFor(a) => Err(self.fail(
                "async has no event loop in Blender's main thread",
                a.range.start().to_u32(),
            )),
            Stmt::AsyncWith(a) => Err(self.fail(
                "async has no event loop in Blender's main thread",
                a.range.start().to_u32(),
            )),
            Stmt::Match(m) => Err(self.fail(
                "structural pattern matching can bind names implicitly",
                m.range.start().to_u32(),
            )),
            Stmt::TypeAlias(t) => Err(self.fail(
                "TypeAlias is not on the allowlist",
                t.range.start().to_u32(),
            )),
        }
    }

    fn visit_arguments(
        &mut self,
        args: &Arguments,
        depth: usize,
        fallback_off: u32,
    ) -> Result<(), SandboxViolation> {
        for a in args
            .posonlyargs
            .iter()
            .chain(args.args.iter())
            .chain(args.kwonlyargs.iter())
        {
            let off = a.def.range.start().to_u32();
            self.check_bind(a.def.arg.as_str(), off)?;
            if let Some(ann) = &a.def.annotation {
                self.visit_expr(ann, depth + 1, false)?;
            }
            if let Some(def) = &a.default {
                self.visit_expr(def, depth + 1, false)?;
            }
        }
        if let Some(v) = &args.vararg {
            self.check_bind(v.arg.as_str(), v.range.start().to_u32())?;
            if let Some(ann) = &v.annotation {
                self.visit_expr(ann, depth + 1, false)?;
            }
        }
        if let Some(k) = &args.kwarg {
            self.check_bind(k.arg.as_str(), k.range.start().to_u32())?;
            if let Some(ann) = &k.annotation {
                self.visit_expr(ann, depth + 1, false)?;
            }
        }
        self.bump(depth, fallback_off)
    }

    fn visit_except_handler(
        &mut self,
        handler: &ExceptHandler,
        depth: usize,
    ) -> Result<(), SandboxViolation> {
        let ExceptHandler::ExceptHandler(eh) = handler;
        let off = eh.range.start().to_u32();
        self.bump(depth, off)?;
        if let Some(name) = &eh.name {
            self.check_bind(name.as_str(), off)?;
        }
        if let Some(ty) = &eh.type_ {
            self.visit_expr(ty, depth + 1, false)?;
        }
        self.visit_stmts(&eh.body, depth)
    }

    fn visit_comprehensions(
        &mut self,
        comps: &[Comprehension],
        depth: usize,
    ) -> Result<(), SandboxViolation> {
        for c in comps {
            if c.is_async {
                return Err(self.fail("async comprehensions are not allowed", 0));
            }
            self.visit_expr(&c.target, depth + 1, false)?;
            self.visit_expr(&c.iter, depth + 1, false)?;
            for cond in &c.ifs {
                self.visit_expr(cond, depth + 1, false)?;
            }
        }
        Ok(())
    }

    /// `is_attr_receiver`: true when this expression is the `.value` of an enclosing `Expr::Attribute`.
    /// Used to enforce `_check_module_value_use` without a separate parent-pointer map!
    fn visit_expr(
        &mut self,
        expr: &Expr,
        depth: usize,
        is_attr_receiver: bool,
    ) -> Result<(), SandboxViolation> {
        match expr {
            Expr::Name(n) => self.visit_name(n, depth, is_attr_receiver),
            Expr::Attribute(a) => self.visit_attribute(a, depth, is_attr_receiver),
            Expr::Call(c) => self.visit_call(c, depth),
            Expr::Constant(c) => self.bump(depth, c.range.start().to_u32()),
            Expr::JoinedStr(j) => {
                self.bump(depth, j.range.start().to_u32())?;
                for v in &j.values {
                    self.visit_expr(v, depth + 1, false)?;
                }
                Ok(())
            }
            Expr::FormattedValue(fv) => {
                self.bump(depth, fv.range.start().to_u32())?;
                self.visit_expr(&fv.value, depth + 1, false)?;
                if let Some(spec) = &fv.format_spec {
                    self.visit_expr(spec, depth + 1, false)?;
                }
                Ok(())
            }
            Expr::List(l) => {
                self.bump(depth, l.range.start().to_u32())?;
                for e in &l.elts {
                    self.visit_expr(e, depth + 1, false)?;
                }
                Ok(())
            }
            Expr::Tuple(t) => {
                self.bump(depth, t.range.start().to_u32())?;
                for e in &t.elts {
                    self.visit_expr(e, depth + 1, false)?;
                }
                Ok(())
            }
            Expr::Set(s) => {
                self.bump(depth, s.range.start().to_u32())?;
                for e in &s.elts {
                    self.visit_expr(e, depth + 1, false)?;
                }
                Ok(())
            }
            Expr::Dict(d) => {
                self.bump(depth, d.range.start().to_u32())?;
                for k in d.keys.iter().flatten() {
                    self.visit_expr(k, depth + 1, false)?;
                }
                for v in &d.values {
                    self.visit_expr(v, depth + 1, false)?;
                }
                Ok(())
            }
            Expr::Subscript(s) => {
                self.bump(depth, s.range.start().to_u32())?;
                self.visit_expr(&s.value, depth + 1, false)?;
                self.visit_expr(&s.slice, depth + 1, false)
            }
            Expr::Slice(s) => {
                self.bump(depth, s.range.start().to_u32())?;
                if let Some(l) = &s.lower {
                    self.visit_expr(l, depth + 1, false)?;
                }
                if let Some(u) = &s.upper {
                    self.visit_expr(u, depth + 1, false)?;
                }
                if let Some(st) = &s.step {
                    self.visit_expr(st, depth + 1, false)?;
                }
                Ok(())
            }
            Expr::Starred(s) => {
                self.bump(depth, s.range.start().to_u32())?;
                self.visit_expr(&s.value, depth + 1, false)
            }
            Expr::BinOp(b) => {
                self.bump(depth, b.range.start().to_u32())?;
                self.visit_expr(&b.left, depth + 1, false)?;
                self.visit_expr(&b.right, depth + 1, false)
            }
            Expr::UnaryOp(u) => {
                self.bump(depth, u.range.start().to_u32())?;
                self.visit_expr(&u.operand, depth + 1, false)
            }
            Expr::BoolOp(b) => {
                self.bump(depth, b.range.start().to_u32())?;
                for v in &b.values {
                    self.visit_expr(v, depth + 1, false)?;
                }
                Ok(())
            }
            Expr::Compare(c) => {
                self.bump(depth, c.range.start().to_u32())?;
                self.visit_expr(&c.left, depth + 1, false)?;
                for comp in &c.comparators {
                    self.visit_expr(comp, depth + 1, false)?;
                }
                Ok(())
            }
            Expr::IfExp(i) => {
                self.bump(depth, i.range.start().to_u32())?;
                self.visit_expr(&i.test, depth + 1, false)?;
                self.visit_expr(&i.body, depth + 1, false)?;
                self.visit_expr(&i.orelse, depth + 1, false)
            }
            Expr::ListComp(c) => {
                self.bump(depth, c.range.start().to_u32())?;
                self.visit_comprehensions(&c.generators, depth)?;
                self.visit_expr(&c.elt, depth + 1, false)
            }
            Expr::SetComp(c) => {
                self.bump(depth, c.range.start().to_u32())?;
                self.visit_comprehensions(&c.generators, depth)?;
                self.visit_expr(&c.elt, depth + 1, false)
            }
            Expr::DictComp(c) => {
                self.bump(depth, c.range.start().to_u32())?;
                self.visit_comprehensions(&c.generators, depth)?;
                self.visit_expr(&c.key, depth + 1, false)?;
                self.visit_expr(&c.value, depth + 1, false)
            }
            Expr::GeneratorExp(c) => {
                self.bump(depth, c.range.start().to_u32())?;
                self.visit_comprehensions(&c.generators, depth)?;
                self.visit_expr(&c.elt, depth + 1, false)
            }
            Expr::Lambda(l) => Err(self.fail(
                "lambdas are indirection that hides the real call target; use def",
                l.range.start().to_u32(),
            )),
            Expr::NamedExpr(n) => Err(self.fail(
                "walrus assignment obscures call-target analysis",
                n.range.start().to_u32(),
            )),
            Expr::Await(a) => Err(self.fail(
                "async has no event loop in Blender's main thread",
                a.range.start().to_u32(),
            )),
            Expr::Yield(y) => Err(self.fail(
                "generators defer execution past validation",
                y.range.start().to_u32(),
            )),
            Expr::YieldFrom(y) => Err(self.fail(
                "generators defer execution past validation",
                y.range.start().to_u32(),
            )),
        }
    }

    fn visit_name(
        &mut self,
        n: &ExprName,
        depth: usize,
        is_attr_receiver: bool,
    ) -> Result<(), SandboxViolation> {
        let off = n.range.start().to_u32();
        self.bump(depth, off)?;
        let name = n.id.as_str();
        if matches!(n.ctx, ExprContext::Store | ExprContext::Del) {
            return self.check_bind(name, off);
        }
        if let Some(reason) = forbidden_callable_reason(name) {
            return Err(self.fail(format!("{name} is forbidden: {reason}"), off));
        }
        if name.starts_with("__") && name.ends_with("__") {
            return Err(self.fail(format!("dunder name {name:?} is not accessible"), off));
        }
        if self.imported.contains(name) {
            if !is_attr_receiver {
                return Err(self.fail(
                    format!(
                        "module {name:?} may only be used as the start of a dotted path; passing the module object around defeats path checks"
                    ),
                    off,
                ));
            }
            return Ok(());
        }
        if self.bound.contains(name)
            || ALLOWED_BUILTINS.contains(&name)
            || is_literal_only_attr_call(name)
        {
            return Ok(());
        }
        Err(self.fail(
            format!(
                "unknown name {name:?}; only allowlisted builtins, imported modules, and names bound in this script may be used"
            ),
            off,
        ))
    }

    fn visit_attribute(
        &mut self,
        a: &ExprAttribute,
        depth: usize,
        is_attr_receiver: bool,
    ) -> Result<(), SandboxViolation> {
        let off = a.range.start().to_u32();
        self.bump(depth, off)?;
        let attr = a.attr.as_str();
        if FORBIDDEN_ATTRS.contains(&attr) {
            return Err(self.fail(
                format!("attribute {attr:?} is an interpreter escape path"),
                off,
            ));
        }
        if attr.starts_with("__") && attr.ends_with("__") {
            return Err(self.fail(format!("dunder attribute {attr:?} is not accessible"), off));
        }
        if let Some(reason) = forbidden_bare_attr_reason(attr) {
            return Err(self.fail(format!("{attr:?}: {reason}"), off));
        }
        if matches!(a.ctx, ExprContext::Store | ExprContext::Del)
            && let Some(reason) = forbidden_assign_attr_reason(attr)
        {
            return Err(self.fail(format!("assigning {attr:?}: {reason}"), off));
        }

        let synthetic = Expr::Attribute(a.clone());
        let path = attr_chain(&synthetic);
        match path {
            None => {
                if MODULE_NAVIGATION.contains(&attr) {
                    return Err(self.fail(
                        format!(
                            "{attr:?} reached through an unresolvable receiver; module navigation must start from a plain name so it can be checked against the path rules"
                        ),
                        off,
                    ));
                }
            }
            Some(ref p) => {
                if let Some(reason) = path_is_blocked(p) {
                    return Err(self.fail(format!("{p} is forbidden: {reason}"), off));
                }
                if matches!(a.ctx, ExprContext::Store | ExprContext::Del)
                    && p.starts_with("bpy.types.")
                {
                    return Err(self.fail(
                        format!("assigning to {p} registers a persistent RNA property"),
                        off,
                    ));
                }
                if matches!(a.ctx, ExprContext::Load) && !is_attr_receiver {
                    let parts: Vec<&str> = p.split('.').collect();
                    if parts.len() > 1
                        && self.imported.contains(parts[0])
                        && parts[1..].iter().all(|seg| MODULE_NAVIGATION.contains(seg))
                    {
                        return Err(self.fail(
                            format!(
                                "{p} is a module namespace and may not be used as a value; continue the path to a concrete attribute or call"
                            ),
                            off,
                        ));
                    }
                }
            }
        }

        self.visit_expr(&a.value, depth + 1, true)
    }

    fn visit_call(&mut self, c: &ExprCall, depth: usize) -> Result<(), SandboxViolation> {
        let off = c.range.start().to_u32();
        self.bump(depth, off)?;
        match c.func.as_ref() {
            Expr::Name(n) => {
                let name = n.id.as_str();
                if let Some(reason) = forbidden_callable_reason(name) {
                    return Err(self.fail(format!("{name}() is forbidden: {reason}"), off));
                }
                if is_literal_only_attr_call(name) {
                    self.check_literal_attr_call(name, c, off)?;
                } else if name == "type" && c.args.len() != 1 {
                    return Err(self.fail(
                        "type() with three arguments creates a class dynamically",
                        off,
                    ));
                } else if !(self.functions.contains(name)
                    || self.imported.contains(name)
                    || self.from_imported.contains(name)
                    || ALLOWED_BUILTINS.contains(&name))
                {
                    return Err(self.fail(
                        format!(
                            "{name:?} is not a known callable; call targets must be a def in this script, an allowlisted builtin, or an attribute of an imported module"
                        ),
                        off,
                    ));
                }
            }
            Expr::Attribute(_) => {}
            _ => {
                return Err(self.fail(
                    "call target must be a name or an attribute; computed call targets cannot be validated",
                    off,
                ));
            }
        }

        let callee_path = attr_chain(&c.func);
        for kw in &c.keywords {
            match &kw.arg {
                Some(arg_name) if arg_name.as_str() == TRUST_KEYWORD => {
                    return Err(self.fail(
                        format!(
                            "{TRUST_KEYWORD}= lets the loaded .blend run its embedded scripts and drivers; leave it out to follow the preference"
                        ),
                        off,
                    ));
                }
                None => {
                    if let Some(ref p) = callee_path
                        && is_file_load_op(p)
                    {
                        return Err(self.fail(
                            format!(
                                "** arguments to {p} could pass {TRUST_KEYWORD}=; spell the keywords out"
                            ),
                            off,
                        ));
                    }
                }
                _ => {}
            }
        }

        self.visit_expr(&c.func, depth + 1, false)?;
        for arg in &c.args {
            self.visit_expr(arg, depth + 1, false)?;
        }
        for kw in &c.keywords {
            self.visit_expr(&kw.value, depth + 1, false)?;
        }
        Ok(())
    }

    fn check_literal_attr_call(
        &self,
        name: &str,
        c: &ExprCall,
        off: u32,
    ) -> Result<(), SandboxViolation> {
        if c.args.len() < 2 {
            return Err(self.fail(
                format!("{name}() requires an explicit literal attribute name"),
                off,
            ));
        }
        let attr = match &c.args[1] {
            Expr::Constant(ec) => match &ec.value {
                Constant::Str(s) => s.as_str(),
                _ => {
                    return Err(self.fail(
                        format!(
                            "{name}() attribute name must be a literal string, not a computed expression"
                        ),
                        off,
                    ));
                }
            },
            _ => {
                return Err(self.fail(
                    format!(
                        "{name}() attribute name must be a literal string, not a computed expression"
                    ),
                    off,
                ));
            }
        };

        if FORBIDDEN_ATTRS.contains(&attr) || (attr.starts_with("__") && attr.ends_with("__")) {
            return Err(self.fail(
                format!("{name}() targets escape attribute {attr:?}"),
                off,
            ));
        }
        if MODULE_NAVIGATION.contains(&attr) {
            return Err(self.fail(
                format!(
                    "{name}() targets module namespace {attr:?}; namespaces may only be reached through a checkable dotted path"
                ),
                off,
            ));
        }
        if let Some(reason) = forbidden_bare_attr_reason(attr) {
            return Err(self.fail(format!("{name}() targets {attr:?}: {reason}"), off));
        }
        if matches!(name, "setattr" | "delattr")
            && let Some(reason) = forbidden_assign_attr_reason(attr)
        {
            return Err(self.fail(format!("{name}() targets {attr:?}: {reason}"), off));
        }
        Ok(())
    }
}

/// Validate Python code against the Safe Mode AST allowlist.
pub fn validate_code(code: &str) -> Result<(), SandboxViolation> {
    if code.len() > MAX_CODE_BYTES {
        return Err(SandboxViolation::new(
            format!("script exceeds {MAX_CODE_BYTES} bytes"),
            None,
        ));
    }
    if code.contains('\0') {
        return Err(SandboxViolation::new("script contains a NUL byte", None));
    }

    let line_index = LineIndex::new(code);
    let parsed = parse(code, Mode::Module, "<script>").map_err(|err| {
        let line = line_index.line_of(err.offset.to_u32());
        SandboxViolation::new(format!("syntax error: {}", err.error), Some(line))
    })?;

    let body = match parsed {
        ast::Mod::Module(m) => m.body,
        _ => {
            return Err(SandboxViolation::new(
                "expected a Python module",
                Some(1),
            ));
        }
    };

    let mut validator = Validator::new(&line_index);
    validator.prescan_stmts(&body);
    // Bound names must not include imported roots so module rebinding is caught
    let imported_clone = validator.imported.clone();
    for m in &imported_clone {
        validator.bound.remove(m);
    }
    validator.visit_stmts(&body, 0)
}

pub fn is_safe(code: &str) -> (bool, String) {
    match validate_code(code) {
        Ok(()) => (true, String::new()),
        Err(e) => (false, e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_typical_bpy_script() {
        let code = r#"
import bpy
import math
from mathutils import Vector

bpy.ops.mesh.primitive_cube_add(size=2.0, location=(0, 0, 1))
obj = bpy.context.active_object
obj.name = "MyCube"
v = Vector((1.0, 2.0, 3.0))
print(obj.name, round(v.length, 2), math.pi)
"#;
        assert!(validate_code(code).is_ok(), "{:?}", validate_code(code));
    }

    #[test]
    fn allows_render_and_save() {
        let code = r#"
import bpy
bpy.context.scene.render.filepath = "/tmp/out.png"
bpy.ops.render.render(write_still=True)
bpy.ops.wm.save_mainfile(filepath="/tmp/scene.blend")
"#;
        assert!(validate_code(code).is_ok());
    }

    #[test]
    fn blocks_os_subprocess_and_open() {
        assert!(validate_code("import os\nos.system('id')").is_err());
        assert!(validate_code("import subprocess").is_err());
        assert!(validate_code("open('/etc/passwd').read()").is_err());
        assert!(validate_code("eval('1+1')").is_err());
        assert!(validate_code("exec('pass')").is_err());
    }

    #[test]
    fn blocks_dunder_escape_and_module_laundering() {
        assert!(validate_code("().__class__.__bases__[0].__subclasses__()").is_err());
        assert!(validate_code("import bpy\no = bpy.ops\no.wm.append(filepath='x.blend')").is_err());
        assert!(validate_code("import bpy\n[bpy][0].ops.wm.quit_blender()").is_err());
        assert!(validate_code("import bpy as b\nb.ops.wm.quit_blender()").is_err());
        assert!(validate_code("from bpy import ops").is_err());
    }

    #[test]
    fn blocks_persistence_and_use_scripts() {
        assert!(validate_code("import bpy\nbpy.app.handlers.frame_change_post.append(1)").is_err());
        assert!(validate_code("import bpy\nbpy.ops.wm.append(filepath='a.blend')").is_err());
        assert!(
            validate_code("import bpy\nbpy.ops.wm.open_mainfile(filepath='a.blend', use_scripts=True)").is_err()
        );
        assert!(
            validate_code("import bpy\nd = {'filepath': 'a.blend'}\nbpy.ops.wm.open_mainfile(**d)").is_err()
        );
        assert!(validate_code("import bpy\nbpy.types.Scene.foo = 1").is_err());
    }

    #[test]
    fn blocks_computed_getattr_and_lambda_and_class() {
        assert!(validate_code("import bpy\ngetattr(bpy, 'op' + 's')").is_err());
        assert!(validate_code("import bpy\ngetattr(bpy, 'ops')").is_err());
        assert!(validate_code("f = lambda x: x + 1").is_err());
        assert!(validate_code("class Foo:\n    pass").is_err());
    }

    #[test]
    fn allows_literal_getattr_on_data_object() {
        let code = r#"
import bpy
obj = bpy.context.active_object
if hasattr(obj, "location"):
    loc = getattr(obj, "location")
    print(loc)
"#;
        assert!(validate_code(code).is_ok(), "{:?}", validate_code(code));
    }
}
