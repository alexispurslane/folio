//! Compile-time Naga WGSL -> Rust code generator for Folio's single-source `document.wgsl`.
//!
//! Parses and validates `src/document.wgsl` with `naga` at build time and emits native Rust
//! structs, helper functions, `@vertex` (`vs_main`), and `@fragment` (`fs_main`) entry points
//! into `$OUT_DIR/document_shader_cpu.rs` so `iced_wgpu` (GPU) and `iced_tiny_skia` (CPU)
//! execute the exact same shader source without maintaining two renderers.

use naga::valid::{Capabilities, FunctionInfo, ModuleInfo, ValidationFlags, Validator};
use naga::{
    ArraySize, BinaryOperator, Block, Constant, EntryPoint, Expression, Function, Handle, Literal,
    LocalVariable, MathFunction, Module, Scalar, ScalarKind, ShaderStage, Statement,
    SwizzleComponent, Type, TypeInner, UnaryOperator, VectorSize,
};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

pub fn generate_document_shader_cpu(manifest_dir: &Path, out_dir: &Path) {
    let wgsl_path = manifest_dir.join("src/document.wgsl");
    println!("cargo:rerun-if-changed={}", wgsl_path.display());

    let src = fs::read_to_string(&wgsl_path).expect("read src/document.wgsl");
    let module = naga::front::wgsl::parse_str(&src).unwrap_or_else(|e| {
        panic!("WGSL parse error in src/document.wgsl:\n{}", e.emit_to_string(&src));
    });
    let info = Validator::new(ValidationFlags::all(), Capabilities::empty())
        .validate(&module)
        .unwrap_or_else(|e| {
            panic!("WGSL validation error in src/document.wgsl:\n{e:?}");
        });

    let rust_src = emit_module(&module, &info);
    let out_path = out_dir.join("document_shader_cpu.rs");
    fs::write(&out_path, rust_src).expect("write generated document_shader_cpu.rs");
}

fn emit_module(module: &Module, info: &ModuleInfo) -> String {
    let mut out = String::with_capacity(8192);
    writeln!(
        out,
        "// @generated from src/document.wgsl by build.rs (naga {}).",
        env!("CARGO_PKG_VERSION")
    )
    .unwrap();
    writeln!(out, "// Do not edit by hand; edit src/document.wgsl instead.\n").unwrap();

    emit_structs(module, &mut out);
    emit_ctx_struct(module, &mut out);

    for (fh, func) in module.functions.iter() {
        emit_function(module, func, &info[fh], None, &mut out);
    }

    for (ep_idx, ep) in module.entry_points.iter().enumerate() {
        emit_function(module, &ep.function, info.get_entry_point(ep_idx), Some(ep), &mut out);
    }

    out
}

fn emit_structs(module: &Module, out: &mut String) {
    for (_, ty) in module.types.iter() {
        if let TypeInner::Struct { members, .. } = &ty.inner {
            let name = ty.name.as_deref().expect("named WGSL struct");
            writeln!(out, "#[derive(Debug, Clone, Copy, Default)]").unwrap();
            writeln!(out, "pub struct {name} {{").unwrap();
            for m in members {
                let mname = m.name.as_deref().expect("named struct member");
                let rty = rust_type(module, m.ty);
                writeln!(out, "    pub {mname}: {rty},").unwrap();
            }
            writeln!(out, "}}\n").unwrap();
        }
    }
}

fn emit_ctx_struct(module: &Module, out: &mut String) {
    writeln!(out, "pub struct ShaderCtx<'a> {{").unwrap();
    for (_, gv) in module.global_variables.iter() {
        if matches!(&module.types[gv.ty].inner, TypeInner::Sampler { .. }) {
            continue;
        }
        let gname = gv.name.as_deref().expect("named WGSL global");
        let rty = match &module.types[gv.ty].inner {
            TypeInner::Image { .. } => "AtlasTex<'a>".to_string(),
            _ => rust_type(module, gv.ty),
        };
        writeln!(out, "    pub {gname}: {rty},").unwrap();
    }
    writeln!(out, "}}\n").unwrap();
}

fn emit_function(
    module: &Module,
    func: &Function,
    finfo: &FunctionInfo,
    ep: Option<&EntryPoint>,
    out: &mut String,
) {
    let name = ep
        .map(|e| e.name.as_str())
        .or(func.name.as_deref())
        .expect("named function");
    let is_fragment = ep.is_some_and(|e| e.stage == ShaderStage::Fragment);
    let vis = if ep.is_some() { "pub " } else { "" };

    let mut params = vec!["_ctx: &ShaderCtx<'_>".to_string()];
    for (idx, arg) in func.arguments.iter().enumerate() {
        let rty = rust_type(module, arg.ty);
        params.push(format!("arg_{idx}: {rty}"));
    }

    let ret_ty = match &func.result {
        Some(res) => {
            let base = rust_type(module, res.ty);
            if is_fragment { format!("Option<{base}>") } else { base }
        }
        None => "()".to_string(),
    };

    writeln!(out, "#[inline(always)]").unwrap();
    writeln!(out, "{vis}fn {name}({}) -> {ret_ty} {{", params.join(", ")).unwrap();

    let mut emitter = FnEmitter {
        module,
        func,
        finfo,
        is_fragment,
        emitted: HashSet::new(),
        out,
    };

    let (stored_locals, whole_stored_locals) = collect_stored_locals(func);
    for (lh, lv) in func.local_variables.iter() {
        let lidx = lh.index();
        let rty = rust_type(module, lv.ty);
        let mut_kw = if stored_locals.contains(&lh) { "mut " } else { "" };
        if let Some(eh) = lv.init {
            let init = emitter.emit_expr_inline(eh);
            writeln!(emitter.out, "    let {mut_kw}l_{lidx}: {rty} = {init};").unwrap();
        } else if whole_stored_locals.contains(&lh) {
            writeln!(emitter.out, "    let {mut_kw}l_{lidx}: {rty};").unwrap();
        } else {
            writeln!(
                emitter.out,
                "    let {mut_kw}l_{lidx}: {rty} = <{rty} as Default>::default();"
            )
            .unwrap();
        }
    }

    emitter.emit_block(&func.body, 1);
    writeln!(emitter.out, "}}\n").unwrap();
}

struct FnEmitter<'a> {
    module: &'a Module,
    func: &'a Function,
    finfo: &'a FunctionInfo,
    is_fragment: bool,
    emitted: HashSet<Handle<Expression>>,
    out: &'a mut String,
}

impl<'a> FnEmitter<'a> {
    fn emit_block(&mut self, block: &Block, indent: usize) {
        let last_idx = block.len().saturating_sub(1);
        let tail_ret_handle = if indent == 1 {
            match block.last() {
                Some(Statement::Return { value: Some(h) }) => Some(*h),
                _ => None,
            }
        } else {
            None
        };
        for (idx, stmt) in block.iter().enumerate() {
            let is_tail_return = indent == 1 && idx == last_idx;
            let skip_expr = if idx + 1 == last_idx { tail_ret_handle } else { None };
            self.emit_stmt(stmt, indent, is_tail_return, skip_expr);
        }
    }

    fn emit_stmt(
        &mut self,
        stmt: &Statement,
        indent: usize,
        is_tail_return: bool,
        skip_expr: Option<Handle<Expression>>,
    ) {
        let pad = "    ".repeat(indent);
        match stmt {
            Statement::Emit(range) => self.emit_range(range.clone(), skip_expr, &pad),
            Statement::Block(inner) => {
                writeln!(self.out, "{pad}{{").unwrap();
                self.emit_block(inner, indent + 1);
                writeln!(self.out, "{pad}}}").unwrap();
            }
            Statement::If { condition, accept, reject } => {
                let cond = self.expr(*condition);
                writeln!(self.out, "{pad}if {cond} {{").unwrap();
                self.emit_block(accept, indent + 1);
                if !reject.is_empty() {
                    writeln!(self.out, "{pad}}} else {{").unwrap();
                    self.emit_block(reject, indent + 1);
                }
                writeln!(self.out, "{pad}}}").unwrap();
            }
            Statement::Store { pointer, value } => {
                let lhs = self.place(*pointer);
                let rhs = self.expr(*value);
                writeln!(self.out, "{pad}{lhs} = {rhs};").unwrap();
            }
            Statement::Call { function, arguments, result } => {
                let fname = self.module.functions[*function]
                    .name
                    .as_deref()
                    .expect("named callee");
                let mut args = vec!["_ctx".to_string()];
                for a in arguments {
                    args.push(self.expr(*a));
                }
                let call = format!("{fname}({})", args.join(", "));
                if let Some(res) = result {
                    self.emitted.insert(*res);
                    writeln!(self.out, "{pad}let _e_{} = {call};", res.index()).unwrap();
                } else {
                    writeln!(self.out, "{pad}{call};").unwrap();
                }
            }
            Statement::Return { value } => match value {
                Some(v) => {
                    let e = self.expr(*v);
                    let wrapped = if self.is_fragment { format!("Some({e})") } else { e };
                    if is_tail_return {
                        writeln!(self.out, "{pad}{wrapped}").unwrap();
                    } else {
                        writeln!(self.out, "{pad}return {wrapped};").unwrap();
                    }
                }
                None if !is_tail_return => writeln!(self.out, "{pad}return;").unwrap(),
                None => {}
            },
            Statement::Kill => writeln!(self.out, "{pad}return None;").unwrap(),
            other => panic!("unsupported WGSL statement in document.wgsl: {other:?}"),
        }
    }

    fn emit_range(
        &mut self,
        range: naga::Range<Expression>,
        skip_expr: Option<Handle<Expression>>,
        pad: &str,
    ) {
        for h in range {
            if self.is_pointer_expr(h) || skip_expr == Some(h) {
                continue;
            }
            let rhs = self.emit_expr_inline(h);
            self.emitted.insert(h);
            writeln!(self.out, "{pad}let _e_{} = {rhs};", h.index()).unwrap();
        }
    }

    fn is_pointer_expr(&self, h: Handle<Expression>) -> bool {
        matches!(
            self.finfo[h].ty.inner_with(&self.module.types),
            TypeInner::Pointer { .. } | TypeInner::ValuePointer { .. }
        )
    }

    fn expr(&self, h: Handle<Expression>) -> String {
        if self.emitted.contains(&h) {
            format!("_e_{}", h.index())
        } else {
            self.emit_expr_inline(h)
        }
    }

    fn place(&self, h: Handle<Expression>) -> String {
        match &self.func.expressions[h] {
            Expression::LocalVariable(lv) => format!("l_{}", lv.index()),
            Expression::GlobalVariable(gv) => {
                let name = self.module.global_variables[*gv]
                    .name
                    .as_deref()
                    .expect("named global");
                format!("_ctx.{name}")
            }
            Expression::AccessIndex { base, index } => {
                let base_str = self.place(*base);
                self.access_index_suffix(*base, *index, &base_str)
            }
            Expression::Access { base, index } => {
                let base_str = self.place(*base);
                let idx_str = self.expr(*index);
                format!("{base_str}[{idx_str} as usize]")
            }
            other => panic!("unsupported pointer expression: {other:?}"),
        }
    }

    fn emit_expr_inline(&self, h: Handle<Expression>) -> String {
        match &self.func.expressions[h] {
            Expression::Literal(lit) => emit_literal(*lit),
            Expression::Constant(ch) => emit_constant(self.module, &self.module.constants[*ch]),
            Expression::ZeroValue(ty) => {
                format!("<{} as Default>::default()", rust_type(self.module, *ty))
            }
            Expression::FunctionArgument(i) => format!("arg_{i}"),
            Expression::GlobalVariable(gv) => {
                let name = self.module.global_variables[*gv]
                    .name
                    .as_deref()
                    .expect("named global");
                format!("_ctx.{name}")
            }
            Expression::Load { pointer } => self.place(*pointer),
            Expression::Compose { ty, components } => self.emit_compose(*ty, components),
            Expression::AccessIndex { base, index } => {
                let b = self.expr(*base);
                self.access_index_suffix(*base, *index, &b)
            }
            Expression::Access { base, index } => {
                let b = self.expr(*base);
                let i = self.expr(*index);
                format!("{b}[{i} as usize]")
            }
            Expression::Splat { size, value } => {
                let v = self.expr(*value);
                let ctor = vec_type_name(*size, self.scalar_of(*value));
                format!("{ctor}::splat({v})")
            }
            Expression::Swizzle { size, vector, pattern } => {
                self.emit_swizzle(*size, *vector, *pattern)
            }
            Expression::Unary { op, expr } => {
                let v = self.expr(*expr);
                match op {
                    UnaryOperator::Negate => format!("(-({v}))"),
                    UnaryOperator::LogicalNot | UnaryOperator::BitwiseNot => format!("(!({v}))"),
                }
            }
            Expression::Binary { op, left, right } => {
                let l = self.expr(*left);
                let r = self.expr(*right);
                emit_binary(*op, &l, &r)
            }
            Expression::Select { condition, accept, reject } => {
                let c = self.expr(*condition);
                let a = self.expr(*accept);
                let r = self.expr(*reject);
                format!("wgsl_select({r}, {a}, {c})")
            }
            Expression::Math { fun, arg, arg1, arg2, arg3 } => {
                self.emit_math(*fun, &[Some(*arg), *arg1, *arg2, *arg3])
            }
            Expression::ImageSample { image, coordinate, .. } => {
                let img = self.expr(*image);
                let uv = self.expr(*coordinate);
                format!("{img}.sample_nearest({uv})")
            }
            Expression::As { expr, kind, convert } => {
                let v = self.expr(*expr);
                let width = convert.unwrap_or(4);
                let ty = scalar_rust_name(Scalar { kind: *kind, width });
                format!("({v} as {ty})")
            }
            other => panic!("unsupported WGSL expression in document.wgsl: {other:?}"),
        }
    }

    fn emit_compose(&self, ty: Handle<Type>, components: &[Handle<Expression>]) -> String {
        match &self.module.types[ty].inner {
            TypeInner::Vector { size, scalar } => {
                let mut flat = Vec::new();
                for &ch in components {
                    self.push_flattened_component(ch, &mut flat);
                }
                format!("{}::new({})", vec_type_name(*size, *scalar), flat.join(", "))
            }
            TypeInner::Array { .. } => {
                let items: Vec<String> = components.iter().map(|&ch| self.expr(ch)).collect();
                format!("[{}]", items.join(", "))
            }
            TypeInner::Struct { members, .. } => {
                let sname = self.module.types[ty].name.as_deref().expect("named struct");
                let fields: Vec<String> = members
                    .iter()
                    .zip(components)
                    .map(|(m, &ch)| {
                        let mname = m.name.as_deref().expect("named member");
                        let val = self.expr(ch);
                        format!("{mname}: {val}")
                    })
                    .collect();
                format!("{sname} {{ {} }}", fields.join(", "))
            }
            other => panic!("unsupported Compose type: {other:?}"),
        }
    }

    fn push_flattened_component(&self, ch: Handle<Expression>, flat: &mut Vec<String>) {
        let s = self.expr(ch);
        if let TypeInner::Vector { size: cs, .. } = self.finfo[ch].ty.inner_with(&self.module.types)
        {
            for field in vec_fields(*cs) {
                flat.push(format!("{s}.{field}"));
            }
        } else {
            flat.push(s);
        }
    }

    fn emit_swizzle(
        &self,
        size: VectorSize,
        vec_h: Handle<Expression>,
        pattern: [SwizzleComponent; 4],
    ) -> String {
        let vec_str = self.expr(vec_h);
        let scalar = self.scalar_of(vec_h);
        let count = match size {
            VectorSize::Bi => 2,
            VectorSize::Tri => 3,
            VectorSize::Quad => 4,
        };
        let elems: Vec<String> = pattern[..count]
            .iter()
            .map(|c| format!("{vec_str}.{}", swizzle_field(*c)))
            .collect();
        format!("{}::new({})", vec_type_name(size, scalar), elems.join(", "))
    }

    fn emit_math(&self, fun: MathFunction, math_args: &[Option<Handle<Expression>>]) -> String {
        let args: Vec<String> = math_args.iter().flatten().map(|&a| self.expr(a)).collect();
        let helper = match fun {
            MathFunction::Abs => "wgsl_abs",
            MathFunction::Min => "wgsl_min",
            MathFunction::Max => "wgsl_max",
            MathFunction::Clamp => "wgsl_clamp",
            MathFunction::Pow => "wgsl_pow",
            MathFunction::Sin => "wgsl_sin",
            MathFunction::Cos => "wgsl_cos",
            MathFunction::Sqrt => "wgsl_sqrt",
            MathFunction::Mix => "wgsl_mix",
            MathFunction::SmoothStep => "wgsl_smoothstep",
            MathFunction::Dot => "wgsl_dot",
            MathFunction::Floor => "wgsl_floor",
            MathFunction::Ceil => "wgsl_ceil",
            MathFunction::Round => "wgsl_round",
            other => panic!("unsupported WGSL math function in document.wgsl: {other:?}"),
        };
        format!("{helper}({})", args.join(", "))
    }

    fn access_index_suffix(&self, base: Handle<Expression>, index: u32, base_str: &str) -> String {
        let mut inner = self.finfo[base].ty.inner_with(&self.module.types);
        if let TypeInner::Pointer { base: pbase, .. } = inner {
            inner = &self.module.types[*pbase].inner;
        }
        match inner {
            TypeInner::Struct { members, .. } => {
                let mname = members[index as usize].name.as_deref().expect("named field");
                format!("{base_str}.{mname}")
            }
            TypeInner::Vector { .. } | TypeInner::ValuePointer { size: Some(_), .. } => {
                let f = ["x", "y", "z", "w"][index as usize];
                format!("{base_str}.{f}")
            }
            TypeInner::Array { .. } => format!("{base_str}[{index}]"),
            other => panic!("unsupported AccessIndex base {other:?}"),
        }
    }

    fn scalar_of(&self, h: Handle<Expression>) -> Scalar {
        match self.finfo[h].ty.inner_with(&self.module.types) {
            TypeInner::Scalar(s) | TypeInner::Vector { scalar: s, .. } => *s,
            other => panic!("expected scalar/vector, got {other:?}"),
        }
    }
}

fn collect_stored_locals(
    func: &Function,
) -> (HashSet<Handle<LocalVariable>>, HashSet<Handle<LocalVariable>>) {
    let mut any_stored = HashSet::new();
    let mut whole_stored = HashSet::new();
    scan_block_stores(func, &func.body, &mut any_stored, &mut whole_stored);
    (any_stored, whole_stored)
}

fn scan_block_stores(
    func: &Function,
    block: &Block,
    any_stored: &mut HashSet<Handle<LocalVariable>>,
    whole_stored: &mut HashSet<Handle<LocalVariable>>,
) {
    for stmt in block {
        match stmt {
            Statement::Block(b) => scan_block_stores(func, b, any_stored, whole_stored),
            Statement::If { accept, reject, .. } => {
                scan_block_stores(func, accept, any_stored, whole_stored);
                scan_block_stores(func, reject, any_stored, whole_stored);
            }
            Statement::Store { pointer, .. } => {
                if let Expression::LocalVariable(lv) = func.expressions[*pointer] {
                    any_stored.insert(lv);
                    whole_stored.insert(lv);
                } else if let Some(lv) = root_local(func, *pointer) {
                    any_stored.insert(lv);
                }
            }
            _ => {}
        }
    }
}

fn root_local(func: &Function, mut h: Handle<Expression>) -> Option<Handle<LocalVariable>> {
    loop {
        match func.expressions[h] {
            Expression::LocalVariable(lv) => return Some(lv),
            Expression::Access { base, .. } | Expression::AccessIndex { base, .. } => h = base,
            _ => return None,
        }
    }
}

fn emit_literal(lit: Literal) -> String {
    match lit {
        Literal::F32(v) => format!("{v:?}_f32"),
        Literal::U32(v) => format!("{v}_u32"),
        Literal::I32(v) => format!("{v}_i32"),
        Literal::Bool(v) => v.to_string(),
        other => panic!("unsupported WGSL literal: {other:?}"),
    }
}

fn emit_constant(module: &Module, c: &Constant) -> String {
    emit_const_expr(module, c.init)
}

fn emit_const_expr(module: &Module, h: Handle<Expression>) -> String {
    match &module.global_expressions[h] {
        Expression::Literal(lit) => emit_literal(*lit),
        Expression::ZeroValue(ty) => format!("<{} as Default>::default()", rust_type(module, *ty)),
        Expression::Compose { ty, components } => {
            let vals: Vec<String> = components.iter().map(|c| emit_const_expr(module, *c)).collect();
            match &module.types[*ty].inner {
                TypeInner::Vector { size, scalar } => {
                    format!("{}::new({})", vec_type_name(*size, *scalar), vals.join(", "))
                }
                TypeInner::Array { .. } => format!("[{}]", vals.join(", ")),
                other => panic!("unsupported const Compose: {other:?}"),
            }
        }
        Expression::Splat { size, value } => {
            let v = emit_const_expr(module, *value);
            format!("{}::splat({v})", vec_type_name(*size, Scalar::F32))
        }
        other => panic!("unsupported const expression: {other:?}"),
    }
}

fn emit_binary(op: BinaryOperator, l: &str, r: &str) -> String {
    let sym = match op {
        BinaryOperator::Add => "+",
        BinaryOperator::Subtract => "-",
        BinaryOperator::Multiply => "*",
        BinaryOperator::Divide => "/",
        BinaryOperator::Modulo => "%",
        BinaryOperator::Equal => "==",
        BinaryOperator::NotEqual => "!=",
        BinaryOperator::Less => "<",
        BinaryOperator::LessEqual => "<=",
        BinaryOperator::Greater => ">",
        BinaryOperator::GreaterEqual => ">=",
        BinaryOperator::LogicalAnd => "&&",
        BinaryOperator::LogicalOr => "||",
        BinaryOperator::And => "&",
        BinaryOperator::InclusiveOr => "|",
        BinaryOperator::ExclusiveOr => "^",
        BinaryOperator::ShiftLeft => "<<",
        BinaryOperator::ShiftRight => ">>",
    };
    format!("{l} {sym} {r}")
}

fn rust_type(module: &Module, handle: Handle<Type>) -> String {
    match &module.types[handle].inner {
        TypeInner::Scalar(s) => scalar_rust_name(*s).to_string(),
        TypeInner::Vector { size, scalar } => vec_type_name(*size, *scalar).to_string(),
        TypeInner::Array { base, size: ArraySize::Constant(n), .. } => {
            format!("[{}; {}]", rust_type(module, *base), n.get())
        }
        TypeInner::Struct { .. } => module.types[handle].name.clone().expect("named struct"),
        other => panic!("unsupported WGSL type in document.wgsl: {other:?}"),
    }
}

fn scalar_rust_name(s: Scalar) -> &'static str {
    match (s.kind, s.width) {
        (ScalarKind::Float, 4) => "f32",
        (ScalarKind::Uint, 4) => "u32",
        (ScalarKind::Sint, 4) => "i32",
        (ScalarKind::Bool, _) => "bool",
        other => panic!("unsupported scalar type: {other:?}"),
    }
}

fn vec_type_name(size: VectorSize, scalar: Scalar) -> &'static str {
    match (size, scalar.kind) {
        (VectorSize::Bi, ScalarKind::Float) => "Vec2f",
        (VectorSize::Tri, ScalarKind::Float) => "Vec3f",
        (VectorSize::Quad, ScalarKind::Float) => "Vec4f",
        (VectorSize::Bi, ScalarKind::Uint) => "Vec2u",
        (VectorSize::Tri, ScalarKind::Uint) => "Vec3u",
        (VectorSize::Quad, ScalarKind::Uint) => "Vec4u",
        other => panic!("unsupported vector type: {other:?}"),
    }
}

fn vec_fields(size: VectorSize) -> &'static [&'static str] {
    match size {
        VectorSize::Bi => &["x", "y"],
        VectorSize::Tri => &["x", "y", "z"],
        VectorSize::Quad => &["x", "y", "z", "w"],
    }
}

fn swizzle_field(c: SwizzleComponent) -> &'static str {
    match c {
        SwizzleComponent::X => "x",
        SwizzleComponent::Y => "y",
        SwizzleComponent::Z => "z",
        SwizzleComponent::W => "w",
    }
}
