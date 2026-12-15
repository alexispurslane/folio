//! Compile-time Naga WGSL -> Rust code generator for Folio's single-source `document.wgsl`.
//!
//! Parses and validates `src/document.wgsl` with `naga` at build time and emits native Rust
//! structs, helper functions, `@vertex` (`vs_main`), and `@fragment` (`fs_main`) entry points
//! into `$OUT_DIR/document_shader_cpu.rs` so `iced_wgpu` (GPU) and `iced_tiny_skia` (CPU)
//! execute the exact same shader source without maintaining two renderers.

use naga::valid::{Capabilities, FunctionInfo, ModuleInfo, ValidationFlags, Validator};
use naga::{
    ArraySize, BinaryOperator, Binding, Block, BuiltIn, Constant, EntryPoint, Expression,
    Function, Handle, Interpolation, Literal, LocalVariable, MathFunction, Module, SampleLevel,
    Scalar, ScalarKind, ShaderStage, Statement, SwizzleComponent, Type, TypeInner, UnaryOperator,
    VectorSize,
};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

pub fn generate_document_shader_cpu(manifest_dir: &Path, out_dir: &Path) {
    run_self_checks();

    let wgsl_path = manifest_dir.join("src/document.wgsl");
    println!("cargo:rerun-if-changed={}", wgsl_path.display());

    let src = fs::read_to_string(&wgsl_path).expect("read src/document.wgsl");
    let rust_src = compile_wgsl_to_rust(&src).unwrap_or_else(|e| {
        panic!("WGSL->Rust codegen error in src/document.wgsl:\n{e}");
    });
    assert!(
        !rust_src.contains("wgsl_select(") || !has_eager_srgb_select_in_vs_main(&rust_src),
        "vs_main must branch on u.target_is_srgb instead of eagerly evaluating srgb_to_linear in select()"
    );
    let out_path = out_dir.join("document_shader_cpu.rs");
    if fs::read(&out_path).ok().as_deref() != Some(rust_src.as_bytes()) {
        fs::write(&out_path, &rust_src).expect("write generated document_shader_cpu.rs");
    }
}

fn has_eager_srgb_select_in_vs_main(rust_src: &str) -> bool {
    let Some(vs_start) = rust_src.find("pub fn vs_main(") else {
        return false;
    };
    let vs_body = &rust_src[vs_start..];
    let vs_end = vs_body.find("\npub fn ").unwrap_or(vs_body.len());
    let vs_fn = &vs_body[..vs_end];
    // Look for `else {` followed by unconditional `srgb_to_linear(` without an `if _ctx.u.target_is_srgb` guard.
    let Some(else_idx) = vs_fn.find("} else {") else {
        return false;
    };
    let else_branch = &vs_fn[else_idx..];
    else_branch.contains("srgb_to_linear(")
        && (!else_branch.contains("if ") || else_branch.contains("wgsl_select("))
}

fn compile_wgsl_to_rust(src: &str) -> Result<String, String> {
    let module = naga::front::wgsl::parse_str(src)
        .map_err(|e| format!("WGSL parse error:\n{}", e.emit_to_string(src)))?;
    let info = Validator::new(ValidationFlags::all(), Capabilities::empty())
        .validate(&module)
        .map_err(|e| format!("WGSL validation error:\n{e:?}"))?;
    validate_shader_contract(&module, &info)?;
    emit_module(&module, &info)
}

/// Validates the CPU rasterizer's varying contract:
/// 1. Every `VertexOut` member other than `@builtin(position)` and `uv` must carry `@interpolate(flat)`.
/// 2. No `@fragment` entry point (or helper function reachable from it) may read `@builtin(position)`.
fn validate_shader_contract(module: &Module, info: &ModuleInfo) -> Result<(), String> {
    let mut vout_positions: Vec<(Handle<Type>, Option<u32>)> = Vec::new();
    for ep in &module.entry_points {
        match ep.stage {
            ShaderStage::Vertex => {
                collect_vertex_out_struct(module, ep, &mut vout_positions)?;
            }
            ShaderStage::Fragment => {
                collect_fragment_in_structs(module, ep, &mut vout_positions)?;
            }
            _ => {}
        }
    }

    for (ep_idx, ep) in module.entry_points.iter().enumerate() {
        if ep.stage != ShaderStage::Fragment {
            continue;
        }
        let ep_info = info.get_entry_point(ep_idx);
        check_fn_no_clip_pos_load(module, &ep.function, ep_info, &vout_positions)?;
        for fh in collect_reachable_callees(module, &ep.function) {
            check_fn_no_clip_pos_load(module, &module.functions[fh], &info[fh], &vout_positions)?;
        }
    }
    Ok(())
}

fn collect_vertex_out_struct(
    module: &Module,
    ep: &EntryPoint,
    vout_positions: &mut Vec<(Handle<Type>, Option<u32>)>,
) -> Result<(), String> {
    let Some(res) = &ep.function.result else {
        return Ok(());
    };
    if matches!(module.types[res.ty].inner, TypeInner::Struct { .. }) {
        let pos_idx = validate_vertex_out_struct(module, res.ty)?;
        record_vout_position(vout_positions, res.ty, pos_idx);
    }
    Ok(())
}

fn collect_fragment_in_structs(
    module: &Module,
    ep: &EntryPoint,
    vout_positions: &mut Vec<(Handle<Type>, Option<u32>)>,
) -> Result<(), String> {
    for arg in &ep.function.arguments {
        if matches!(arg.binding, Some(Binding::BuiltIn(BuiltIn::Position { .. }))) {
            return Err(
                "fragment entry point must not accept `@builtin(position)`: cpu_doc does not interpolate screen position"
                    .to_string(),
            );
        }
        if matches!(module.types[arg.ty].inner, TypeInner::Struct { .. }) {
            let pos_idx = validate_vertex_out_struct(module, arg.ty)?;
            record_vout_position(vout_positions, arg.ty, pos_idx);
        }
    }
    Ok(())
}

fn record_vout_position(
    vout_positions: &mut Vec<(Handle<Type>, Option<u32>)>,
    ty: Handle<Type>,
    pos_idx: Option<u32>,
) {
    if !vout_positions.iter().any(|(existing, _)| *existing == ty) {
        vout_positions.push((ty, pos_idx));
    }
}

fn validate_vertex_out_struct(module: &Module, ty: Handle<Type>) -> Result<Option<u32>, String> {
    let TypeInner::Struct { members, .. } = &module.types[ty].inner else {
        return Ok(None);
    };
    let sname = module.types[ty].name.as_deref().unwrap_or("<struct>");
    let mut pos_idx = None;
    for (idx, m) in members.iter().enumerate() {
        let mname = m.name.as_deref().unwrap_or("<member>");
        if matches!(m.binding, Some(Binding::BuiltIn(BuiltIn::Position { .. }))) {
            pos_idx = Some(idx as u32);
            continue;
        }
        if mname == "uv" {
            continue;
        }
        let is_flat = matches!(
            m.binding,
            Some(Binding::Location {
                interpolation: Some(Interpolation::Flat),
                ..
            })
        );
        if !is_flat {
            return Err(format!(
                "struct `{sname}` member `{mname}` must carry `@interpolate(flat)` (only `@builtin(position)` and `uv` may be non-flat in cpu_doc)"
            ));
        }
    }
    Ok(pos_idx)
}

fn collect_reachable_callees(module: &Module, root: &Function) -> HashSet<Handle<Function>> {
    let mut visited = HashSet::new();
    let mut worklist = Vec::new();
    scan_block_calls(&root.body, &mut worklist);
    while let Some(fh) = worklist.pop() {
        if visited.insert(fh) {
            scan_block_calls(&module.functions[fh].body, &mut worklist);
        }
    }
    visited
}

fn scan_block_calls(block: &Block, out: &mut Vec<Handle<Function>>) {
    for stmt in block {
        match stmt {
            Statement::Call { function, .. } => out.push(*function),
            Statement::Block(inner) => scan_block_calls(inner, out),
            Statement::If { accept, reject, .. } => {
                scan_block_calls(accept, out);
                scan_block_calls(reject, out);
            }
            Statement::Switch { cases, .. } => {
                for case in cases {
                    scan_block_calls(&case.body, out);
                }
            }
            Statement::Loop {
                body, continuing, ..
            } => {
                scan_block_calls(body, out);
                scan_block_calls(continuing, out);
            }
            _ => {}
        }
    }
}

fn check_fn_no_clip_pos_load(
    module: &Module,
    func: &Function,
    finfo: &FunctionInfo,
    vout_positions: &[(Handle<Type>, Option<u32>)],
) -> Result<(), String> {
    for (_, expr) in func.expressions.iter() {
        if let Expression::AccessIndex { base, index } = expr
            && let Some(struct_ty) = resolve_struct_handle(module, &finfo[*base].ty)
            && vout_positions
                .iter()
                .any(|&(ty, pos_idx)| ty == struct_ty && pos_idx == Some(*index))
        {
            return Err(
                "fragment shader must not load VertexOut `@builtin(position)` (`clip_pos`): cpu_doc does not update clip_pos per pixel"
                    .to_string(),
            );
        }
    }
    Ok(())
}

fn resolve_struct_handle(
    module: &Module,
    ty: &naga::proc::TypeResolution,
) -> Option<Handle<Type>> {
    let mut th = match ty {
        naga::proc::TypeResolution::Handle(h) => *h,
        naga::proc::TypeResolution::Value(_) => return None,
    };
    if let TypeInner::Pointer { base, .. } = module.types[th].inner {
        th = base;
    }
    matches!(module.types[th].inner, TypeInner::Struct { .. }).then_some(th)
}

fn emit_module(module: &Module, info: &ModuleInfo) -> Result<String, String> {
    let mut out = String::with_capacity(8192);
    writeln!(
        out,
        "// @generated from src/document.wgsl by build.rs (naga {}).",
        env!("CARGO_PKG_VERSION")
    )
    .unwrap();
    writeln!(out, "// Do not edit by hand; edit src/document.wgsl instead.\n").unwrap();

    emit_structs(module, &mut out)?;
    emit_ctx_struct(module, &mut out)?;

    for (fh, func) in module.functions.iter() {
        emit_function(module, func, &info[fh], None, &mut out)?;
    }

    for (ep_idx, ep) in module.entry_points.iter().enumerate() {
        emit_function(
            module,
            &ep.function,
            info.get_entry_point(ep_idx),
            Some(ep),
            &mut out,
        )?;
    }

    Ok(out)
}

fn emit_structs(module: &Module, out: &mut String) -> Result<(), String> {
    for (_, ty) in module.types.iter() {
        if let TypeInner::Struct { members, .. } = &ty.inner {
            let name = ty.name.as_deref().ok_or("unnamed WGSL struct")?;
            writeln!(out, "#[derive(Debug, Clone, Copy, Default)]").unwrap();
            writeln!(out, "pub struct {name} {{").unwrap();
            for m in members {
                let mname = m.name.as_deref().ok_or("unnamed struct member")?;
                let rty = rust_type(module, m.ty)?;
                writeln!(out, "    pub {mname}: {rty},").unwrap();
            }
            writeln!(out, "}}\n").unwrap();
        }
    }
    Ok(())
}

fn emit_ctx_struct(module: &Module, out: &mut String) -> Result<(), String> {
    writeln!(out, "pub struct ShaderCtx<'a> {{").unwrap();
    for (_, gv) in module.global_variables.iter() {
        if matches!(&module.types[gv.ty].inner, TypeInner::Sampler { .. }) {
            continue;
        }
        let gname = gv.name.as_deref().ok_or("unnamed WGSL global")?;
        let rty = match &module.types[gv.ty].inner {
            TypeInner::Image { .. } => "AtlasTex<'a>".to_string(),
            _ => rust_type(module, gv.ty)?,
        };
        writeln!(out, "    pub {gname}: {rty},").unwrap();
    }
    writeln!(out, "}}\n").unwrap();
    Ok(())
}

fn emit_function(
    module: &Module,
    func: &Function,
    finfo: &FunctionInfo,
    ep: Option<&EntryPoint>,
    out: &mut String,
) -> Result<(), String> {
    let name = ep
        .map(|e| e.name.as_str())
        .or(func.name.as_deref())
        .ok_or("unnamed function")?;
    let is_fragment = ep.is_some_and(|e| e.stage == ShaderStage::Fragment);
    let vis = if ep.is_some() { "pub " } else { "" };

    let mut params = vec!["_ctx: &ShaderCtx<'_>".to_string()];
    for (idx, arg) in func.arguments.iter().enumerate() {
        let rty = rust_type(module, arg.ty)?;
        params.push(format!("arg_{idx}: {rty}"));
    }

    let ret_ty = match &func.result {
        Some(res) => {
            let base = rust_type(module, res.ty)?;
            if is_fragment {
                format!("Option<{base}>")
            } else {
                base
            }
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

    let stored_locals = collect_stored_locals(func);
    for (lh, lv) in func.local_variables.iter() {
        let lidx = lh.index();
        let rty = rust_type(module, lv.ty)?;
        let mut_kw = if stored_locals.contains(&lh) { "mut " } else { "" };
        if let Some(eh) = lv.init {
            let init = strip_enclosing_parens(&emitter.emit_expr_inline(eh)?);
            writeln!(emitter.out, "    let {mut_kw}l_{lidx}: {rty} = {init};").unwrap();
        } else if definitely_whole_assigned(func, lh) {
            writeln!(emitter.out, "    let {mut_kw}l_{lidx}: {rty};").unwrap();
        } else {
            writeln!(
                emitter.out,
                "    let {mut_kw}l_{lidx}: {rty} = <{rty} as Default>::default();"
            )
            .unwrap();
        }
    }

    emitter.emit_block(&func.body, 1)?;
    writeln!(emitter.out, "}}\n").unwrap();
    Ok(())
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
    fn emit_block(&mut self, block: &Block, indent: usize) -> Result<(), String> {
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
            let skip_expr = if idx + 1 == last_idx {
                tail_ret_handle
            } else {
                None
            };
            self.emit_stmt(stmt, indent, is_tail_return, skip_expr)?;
        }
        Ok(())
    }

    fn emit_stmt(
        &mut self,
        stmt: &Statement,
        indent: usize,
        is_tail_return: bool,
        skip_expr: Option<Handle<Expression>>,
    ) -> Result<(), String> {
        let pad = "    ".repeat(indent);
        match stmt {
            Statement::Emit(range) => self.emit_range(range.clone(), skip_expr, &pad)?,
            Statement::Block(inner) => {
                writeln!(self.out, "{pad}{{").unwrap();
                self.emit_block(inner, indent + 1)?;
                writeln!(self.out, "{pad}}}").unwrap();
            }
            Statement::If {
                condition,
                accept,
                reject,
            } => {
                let cond = strip_enclosing_parens(&self.expr(*condition)?);
                writeln!(self.out, "{pad}if {cond} {{").unwrap();
                self.emit_block(accept, indent + 1)?;
                if !reject.is_empty() {
                    writeln!(self.out, "{pad}}} else {{").unwrap();
                    self.emit_block(reject, indent + 1)?;
                }
                writeln!(self.out, "{pad}}}").unwrap();
            }
            Statement::Store { pointer, value } => {
                let lhs = self.place(*pointer)?;
                let rhs = strip_enclosing_parens(&self.expr(*value)?);
                writeln!(self.out, "{pad}{lhs} = {rhs};").unwrap();
            }
            Statement::Call {
                function,
                arguments,
                result,
            } => {
                let fname = self.module.functions[*function]
                    .name
                    .as_deref()
                    .ok_or("unnamed callee")?;
                let mut args = vec!["_ctx".to_string()];
                for a in arguments {
                    args.push(strip_enclosing_parens(&self.expr(*a)?));
                }
                let call = format!("{fname}({})", args.join(", "));
                if let Some(res) = result {
                    self.emitted.insert(*res);
                    writeln!(self.out, "{pad}let _e_{} = {call};", res.index()).unwrap();
                } else {
                    writeln!(self.out, "{pad}{call};").unwrap();
                }
            }
            Statement::Return { value } => self.emit_return(*value, is_tail_return, &pad)?,
            Statement::Kill => {
                if !self.is_fragment {
                    return Err(
                        "WGSL `discard` (`Statement::Kill`) is only supported inside `@fragment` entry points"
                            .to_string(),
                    );
                }
                writeln!(self.out, "{pad}return None;").unwrap();
            }
            other => {
                return Err(format!("unsupported WGSL statement in document.wgsl: {other:?}"));
            }
        }
        Ok(())
    }

    fn emit_return(
        &mut self,
        value: Option<Handle<Expression>>,
        is_tail_return: bool,
        pad: &str,
    ) -> Result<(), String> {
        match value {
            Some(v) => {
                let e = strip_enclosing_parens(&self.expr(v)?);
                let wrapped = if self.is_fragment {
                    format!("Some({e})")
                } else {
                    e
                };
                if is_tail_return {
                    writeln!(self.out, "{pad}{wrapped}").unwrap();
                } else {
                    writeln!(self.out, "{pad}return {wrapped};").unwrap();
                }
            }
            None if !is_tail_return => writeln!(self.out, "{pad}return;").unwrap(),
            None => {}
        }
        Ok(())
    }

    fn emit_range(
        &mut self,
        range: naga::Range<Expression>,
        skip_expr: Option<Handle<Expression>>,
        pad: &str,
    ) -> Result<(), String> {
        for h in range {
            if self.is_pointer_expr(h) || skip_expr == Some(h) {
                continue;
            }
            let rhs = strip_enclosing_parens(&self.emit_expr_inline(h)?);
            self.emitted.insert(h);
            writeln!(self.out, "{pad}let _e_{} = {rhs};", h.index()).unwrap();
        }
        Ok(())
    }

    fn is_pointer_expr(&self, h: Handle<Expression>) -> bool {
        matches!(
            self.finfo[h].ty.inner_with(&self.module.types),
            TypeInner::Pointer { .. } | TypeInner::ValuePointer { .. }
        )
    }

    fn expr(&self, h: Handle<Expression>) -> Result<String, String> {
        if self.emitted.contains(&h) {
            Ok(format!("_e_{}", h.index()))
        } else {
            self.emit_expr_inline(h)
        }
    }

    fn place(&self, h: Handle<Expression>) -> Result<String, String> {
        match &self.func.expressions[h] {
            Expression::LocalVariable(lv) => Ok(format!("l_{}", lv.index())),
            Expression::GlobalVariable(gv) => {
                let name = self.module.global_variables[*gv]
                    .name
                    .as_deref()
                    .ok_or("unnamed global")?;
                Ok(format!("_ctx.{name}"))
            }
            Expression::AccessIndex { base, index } => {
                let base_str = self.place(*base)?;
                self.access_index_suffix(*base, *index, &base_str)
            }
            Expression::Access { base, index } => {
                let base_str = self.place(*base)?;
                let idx_str = self.expr(*index)?;
                Ok(format!("{base_str}[{idx_str} as usize]"))
            }
            other => Err(format!("unsupported pointer expression: {other:?}")),
        }
    }

    fn emit_expr_inline(&self, h: Handle<Expression>) -> Result<String, String> {
        match &self.func.expressions[h] {
            Expression::Literal(lit) => emit_literal(*lit),
            Expression::Constant(ch) => emit_constant(self.module, &self.module.constants[*ch]),
            Expression::ZeroValue(ty) => {
                Ok(format!("<{} as Default>::default()", rust_type(self.module, *ty)?))
            }
            Expression::FunctionArgument(i) => Ok(format!("arg_{i}")),
            Expression::GlobalVariable(gv) => {
                let name = self.module.global_variables[*gv]
                    .name
                    .as_deref()
                    .ok_or("unnamed global")?;
                Ok(format!("_ctx.{name}"))
            }
            Expression::Load { pointer } => self.place(*pointer),
            Expression::Compose { ty, components } => self.emit_compose(*ty, components),
            Expression::AccessIndex { base, index } => {
                let b = self.expr(*base)?;
                self.access_index_suffix(*base, *index, &b)
            }
            Expression::Access { base, index } => {
                let b = self.expr(*base)?;
                let i = self.expr(*index)?;
                Ok(format!("{b}[{i} as usize]"))
            }
            Expression::Splat { size, value } => {
                let v = strip_enclosing_parens(&self.expr(*value)?);
                emit_splat(*size, self.scalar_of(*value)?, &v)
            }
            Expression::Swizzle {
                size,
                vector,
                pattern,
            } => self.emit_swizzle(*size, *vector, *pattern),
            Expression::Unary { op, expr } => {
                let v = self.expr(*expr)?;
                match op {
                    UnaryOperator::Negate => Ok(format!("(-{v})")),
                    UnaryOperator::LogicalNot | UnaryOperator::BitwiseNot => Ok(format!("(!{v})")),
                }
            }
            Expression::Binary { op, left, right } => self.emit_binary_expr(*op, *left, *right),
            Expression::Select {
                condition,
                accept,
                reject,
            } => self.emit_select_expr(*condition, *accept, *reject),
            Expression::Math {
                fun,
                arg,
                arg1,
                arg2,
                arg3,
            } => self.emit_math(*fun, &[Some(*arg), *arg1, *arg2, *arg3]),
            Expression::ImageSample {
                image,
                sampler: _,
                gather,
                coordinate,
                array_index,
                offset,
                level,
                depth_ref,
                clamp_to_edge,
            } => self.emit_image_sample(
                *image,
                *coordinate,
                gather.is_some()
                    || array_index.is_some()
                    || offset.is_some()
                    || depth_ref.is_some()
                    || *clamp_to_edge,
                *level,
            ),
            Expression::As {
                expr,
                kind,
                convert,
            } => self.emit_as_expr(*expr, *kind, *convert),
            other => Err(format!("unsupported WGSL expression in document.wgsl: {other:?}")),
        }
    }

    fn emit_binary_expr(
        &self,
        op: BinaryOperator,
        left: Handle<Expression>,
        right: Handle<Expression>,
    ) -> Result<String, String> {
        let is_vec_operand = matches!(
            self.finfo[left].ty.inner_with(&self.module.types),
            TypeInner::Vector { .. }
        ) || matches!(
            self.finfo[right].ty.inner_with(&self.module.types),
            TypeInner::Vector { .. }
        );
        if is_vec_operand && is_comparison_op(op) {
            return Err(format!(
                "unsupported vector comparison operator {op:?}: wgsl_rt does not support vecN<bool>"
            ));
        }
        let l = self.expr(left)?;
        let r = self.expr(right)?;
        Ok(emit_binary(op, &l, &r))
    }

    fn emit_select_expr(
        &self,
        condition: Handle<Expression>,
        accept: Handle<Expression>,
        reject: Handle<Expression>,
    ) -> Result<String, String> {
        if matches!(
            self.finfo[condition].ty.inner_with(&self.module.types),
            TypeInner::Vector { .. }
        ) {
            return Err(
                "unsupported vector select condition: wgsl_select only supports scalar bool"
                    .to_string(),
            );
        }
        let c = strip_enclosing_parens(&self.expr(condition)?);
        let a = strip_enclosing_parens(&self.expr(accept)?);
        let r = strip_enclosing_parens(&self.expr(reject)?);
        Ok(format!("wgsl_select({r}, {a}, {c})"))
    }

    fn emit_image_sample(
        &self,
        image: Handle<Expression>,
        coordinate: Handle<Expression>,
        has_unsupported_option: bool,
        level: SampleLevel,
    ) -> Result<String, String> {
        if has_unsupported_option || !matches!(level, SampleLevel::Auto | SampleLevel::Zero) {
            return Err(format!(
                "unsupported WGSL ImageSample options (level={level:?}, extra_options={has_unsupported_option})"
            ));
        }
        let img = self.expr(image)?;
        let uv = strip_enclosing_parens(&self.expr(coordinate)?);
        Ok(format!("{img}.sample_nearest({uv})"))
    }

    fn emit_as_expr(
        &self,
        expr: Handle<Expression>,
        kind: ScalarKind,
        convert: Option<u8>,
    ) -> Result<String, String> {
        let TypeInner::Scalar(src) = *self.finfo[expr].ty.inner_with(&self.module.types) else {
            return Err(format!(
                "unsupported non-scalar WGSL `as`/`bitcast` expression on {:?}",
                self.finfo[expr].ty.inner_with(&self.module.types)
            ));
        };
        let v = self.expr(expr)?;
        if let Some(width) = convert {
            let ty = scalar_rust_name(Scalar { kind, width })?;
            return Ok(format!("({v} as {ty})"));
        }
        let v_clean = strip_enclosing_parens(&v);
        if src.width != 4 {
            return Err(format!("unsupported WGSL bitcast from {src:?} to {kind:?}"));
        }
        match (src.kind, kind) {
            (ScalarKind::Float, ScalarKind::Uint) => Ok(format!("f32::to_bits({v_clean})")),
            (ScalarKind::Float, ScalarKind::Sint) => Ok(format!("(f32::to_bits({v_clean}) as i32)")),
            (ScalarKind::Uint, ScalarKind::Float) => Ok(format!("f32::from_bits({v_clean})")),
            (ScalarKind::Sint, ScalarKind::Float) => Ok(format!("f32::from_bits({v} as u32)")),
            (ScalarKind::Uint, ScalarKind::Sint) => Ok(format!("({v} as i32)")),
            (ScalarKind::Sint, ScalarKind::Uint) => Ok(format!("({v} as u32)")),
            (a, b) if a == b => Ok(v),
            _ => Err(format!("unsupported WGSL bitcast from {src:?} to {kind:?}")),
        }
    }

    fn emit_compose(
        &self,
        ty: Handle<Type>,
        components: &[Handle<Expression>],
    ) -> Result<String, String> {
        match &self.module.types[ty].inner {
            TypeInner::Vector { size, scalar } => {
                let mut flat = Vec::new();
                for &ch in components {
                    self.push_flattened_component(ch, &mut flat)?;
                }
                Ok(format!(
                    "{}::new({})",
                    vec_type_name(*size, *scalar)?,
                    flat.join(", ")
                ))
            }
            TypeInner::Array { .. } => {
                let mut items = Vec::with_capacity(components.len());
                for &ch in components {
                    items.push(strip_enclosing_parens(&self.expr(ch)?));
                }
                Ok(format!("[{}]", items.join(", ")))
            }
            TypeInner::Struct { members, .. } => {
                let sname = self.module.types[ty]
                    .name
                    .as_deref()
                    .ok_or("unnamed struct")?;
                let mut fields = Vec::with_capacity(members.len());
                for (m, &ch) in members.iter().zip(components) {
                    let mname = m.name.as_deref().ok_or("unnamed member")?;
                    let val = strip_enclosing_parens(&self.expr(ch)?);
                    fields.push(format!("{mname}: {val}"));
                }
                Ok(format!("{sname} {{ {} }}", fields.join(", ")))
            }
            other => Err(format!("unsupported Compose type: {other:?}")),
        }
    }

    fn push_flattened_component(
        &self,
        ch: Handle<Expression>,
        flat: &mut Vec<String>,
    ) -> Result<(), String> {
        let s = self.expr(ch)?;
        if let TypeInner::Vector { size: cs, .. } = self.finfo[ch].ty.inner_with(&self.module.types)
        {
            for field in vec_fields(*cs) {
                flat.push(format!("{s}.{field}"));
            }
        } else {
            flat.push(strip_enclosing_parens(&s));
        }
        Ok(())
    }

    fn emit_swizzle(
        &self,
        size: VectorSize,
        vec_h: Handle<Expression>,
        pattern: [SwizzleComponent; 4],
    ) -> Result<String, String> {
        let vec_str = self.expr(vec_h)?;
        let scalar = self.scalar_of(vec_h)?;
        let count = match size {
            VectorSize::Bi => 2,
            VectorSize::Tri => 3,
            VectorSize::Quad => 4,
        };
        let elems: Vec<String> = pattern[..count]
            .iter()
            .map(|c| format!("{vec_str}.{}", swizzle_field(*c)))
            .collect();
        Ok(format!(
            "{}::new({})",
            vec_type_name(size, scalar)?,
            elems.join(", ")
        ))
    }

    fn emit_math(
        &self,
        fun: MathFunction,
        math_args: &[Option<Handle<Expression>>],
    ) -> Result<String, String> {
        let mut args = Vec::new();
        for a in math_args.iter().flatten() {
            args.push(strip_enclosing_parens(&self.expr(*a)?));
        }
        let helper = match fun {
            MathFunction::Abs => "wgsl_abs",
            MathFunction::Max => "wgsl_max",
            MathFunction::Clamp => "wgsl_clamp",
            MathFunction::Pow => "wgsl_pow",
            MathFunction::Sin => "wgsl_sin",
            MathFunction::Cos => "wgsl_cos",
            MathFunction::Sqrt => "wgsl_sqrt",
            MathFunction::Mix => "wgsl_mix",
            MathFunction::SmoothStep => "wgsl_smoothstep",
            MathFunction::Dot => "wgsl_dot",
            other => {
                return Err(format!(
                    "unsupported WGSL math function in document.wgsl: {other:?}"
                ));
            }
        };
        Ok(format!("{helper}({})", args.join(", ")))
    }

    fn access_index_suffix(
        &self,
        base: Handle<Expression>,
        index: u32,
        base_str: &str,
    ) -> Result<String, String> {
        let mut inner = self.finfo[base].ty.inner_with(&self.module.types);
        if let TypeInner::Pointer { base: pbase, .. } = inner {
            inner = &self.module.types[*pbase].inner;
        }
        match inner {
            TypeInner::Struct { members, .. } => {
                let mname = members[index as usize]
                    .name
                    .as_deref()
                    .ok_or("unnamed field")?;
                Ok(format!("{base_str}.{mname}"))
            }
            TypeInner::Vector { .. } | TypeInner::ValuePointer { size: Some(_), .. } => {
                let f = ["x", "y", "z", "w"][index as usize];
                Ok(format!("{base_str}.{f}"))
            }
            TypeInner::Array { .. } => Ok(format!("{base_str}[{index}]")),
            other => Err(format!("unsupported AccessIndex base {other:?}")),
        }
    }

    fn scalar_of(&self, h: Handle<Expression>) -> Result<Scalar, String> {
        match self.finfo[h].ty.inner_with(&self.module.types) {
            TypeInner::Scalar(s) | TypeInner::Vector { scalar: s, .. } => Ok(*s),
            other => Err(format!("expected scalar/vector, got {other:?}")),
        }
    }
}

fn collect_stored_locals(func: &Function) -> HashSet<Handle<LocalVariable>> {
    let mut any_stored = HashSet::new();
    scan_block_stores(func, &func.body, &mut any_stored);
    any_stored
}

fn scan_block_stores(
    func: &Function,
    block: &Block,
    any_stored: &mut HashSet<Handle<LocalVariable>>,
) {
    for stmt in block {
        match stmt {
            Statement::Block(b) => scan_block_stores(func, b, any_stored),
            Statement::If { accept, reject, .. } => {
                scan_block_stores(func, accept, any_stored);
                scan_block_stores(func, reject, any_stored);
            }
            Statement::Store { pointer, .. } => {
                if let Some(lv) = root_local(func, *pointer) {
                    any_stored.insert(lv);
                }
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InitFlow {
    Unchanged,
    DefinitelyWritten,
    NeedsDefaultInit,
    Terminated,
}

/// Returns `true` only when `target` is unconditionally whole-stored before any read or
/// partial field/index store along all continuing paths in `func`.
fn definitely_whole_assigned(func: &Function, target: Handle<LocalVariable>) -> bool {
    analyze_block_init(func, &func.body, target) == InitFlow::DefinitelyWritten
}

fn analyze_block_init(
    func: &Function,
    block: &Block,
    target: Handle<LocalVariable>,
) -> InitFlow {
    let mut state = InitFlow::Unchanged;
    for stmt in block {
        if state != InitFlow::Unchanged {
            break;
        }
        state = analyze_stmt_init(func, stmt, target);
    }
    state
}

fn analyze_stmt_init(
    func: &Function,
    stmt: &Statement,
    target: Handle<LocalVariable>,
) -> InitFlow {
    match stmt {
        Statement::Emit(range) => {
            if range.clone().any(|h| expr_reads_local(func, h, target)) {
                InitFlow::NeedsDefaultInit
            } else {
                InitFlow::Unchanged
            }
        }
        Statement::Block(inner) => analyze_block_init(func, inner, target),
        Statement::If {
            condition,
            accept,
            reject,
        } => {
            if expr_reads_local(func, *condition, target) {
                return InitFlow::NeedsDefaultInit;
            }
            let a = analyze_block_init(func, accept, target);
            let r = analyze_block_init(func, reject, target);
            merge_branch_init(a, r)
        }
        Statement::Store { pointer, value } => {
            if expr_reads_local(func, *value, target) {
                return InitFlow::NeedsDefaultInit;
            }
            if matches!(func.expressions[*pointer], Expression::LocalVariable(lv) if lv == target) {
                InitFlow::DefinitelyWritten
            } else if root_local(func, *pointer) == Some(target) {
                InitFlow::NeedsDefaultInit
            } else {
                InitFlow::Unchanged
            }
        }
        Statement::Call { arguments, .. } => {
            if arguments.iter().any(|&a| expr_reads_local(func, a, target)) {
                InitFlow::NeedsDefaultInit
            } else {
                InitFlow::Unchanged
            }
        }
        Statement::Return { value } => {
            if value.is_some_and(|v| expr_reads_local(func, v, target)) {
                InitFlow::NeedsDefaultInit
            } else {
                InitFlow::Terminated
            }
        }
        Statement::Kill => InitFlow::Terminated,
        _ => InitFlow::NeedsDefaultInit,
    }
}

fn merge_branch_init(a: InitFlow, r: InitFlow) -> InitFlow {
    match (a, r) {
        (InitFlow::NeedsDefaultInit, _) | (_, InitFlow::NeedsDefaultInit) => {
            InitFlow::NeedsDefaultInit
        }
        (InitFlow::DefinitelyWritten, InitFlow::DefinitelyWritten)
        | (InitFlow::DefinitelyWritten, InitFlow::Terminated)
        | (InitFlow::Terminated, InitFlow::DefinitelyWritten) => InitFlow::DefinitelyWritten,
        (InitFlow::Terminated, InitFlow::Terminated) => InitFlow::Terminated,
        (InitFlow::Unchanged, InitFlow::Unchanged)
        | (InitFlow::Unchanged, InitFlow::Terminated)
        | (InitFlow::Terminated, InitFlow::Unchanged) => InitFlow::Unchanged,
        (InitFlow::DefinitelyWritten, InitFlow::Unchanged)
        | (InitFlow::Unchanged, InitFlow::DefinitelyWritten) => InitFlow::NeedsDefaultInit,
    }
}

fn expr_reads_local(
    func: &Function,
    h: Handle<Expression>,
    target: Handle<LocalVariable>,
) -> bool {
    match &func.expressions[h] {
        Expression::Load { pointer } => root_local(func, *pointer) == Some(target),
        Expression::Compose { components, .. } => {
            components.iter().any(|&c| expr_reads_local(func, c, target))
        }
        Expression::Access { base, index } => {
            expr_reads_local(func, *base, target) || expr_reads_local(func, *index, target)
        }
        Expression::AccessIndex { base, .. }
        | Expression::Splat { value: base, .. }
        | Expression::Swizzle { vector: base, .. }
        | Expression::Unary { expr: base, .. }
        | Expression::As { expr: base, .. } => expr_reads_local(func, *base, target),
        Expression::Binary { left, right, .. } => {
            expr_reads_local(func, *left, target) || expr_reads_local(func, *right, target)
        }
        Expression::Select {
            condition,
            accept,
            reject,
        } => {
            expr_reads_local(func, *condition, target)
                || expr_reads_local(func, *accept, target)
                || expr_reads_local(func, *reject, target)
        }
        Expression::Math {
            arg,
            arg1,
            arg2,
            arg3,
            ..
        } => [Some(*arg), *arg1, *arg2, *arg3]
            .into_iter()
            .flatten()
            .any(|a| expr_reads_local(func, a, target)),
        Expression::ImageSample {
            image, coordinate, ..
        } => expr_reads_local(func, *image, target) || expr_reads_local(func, *coordinate, target),
        _ => false,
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

fn emit_literal(lit: Literal) -> Result<String, String> {
    match lit {
        Literal::F32(v) => Ok(format!("{v:?}_f32")),
        Literal::U32(v) => Ok(format!("{v}_u32")),
        Literal::I32(v) => Ok(format!("{v}_i32")),
        Literal::Bool(v) => Ok(v.to_string()),
        other => Err(format!("unsupported WGSL literal: {other:?}")),
    }
}

fn emit_constant(module: &Module, c: &Constant) -> Result<String, String> {
    emit_const_expr(module, c.init)
}

fn emit_const_expr(module: &Module, h: Handle<Expression>) -> Result<String, String> {
    match &module.global_expressions[h] {
        Expression::Literal(lit) => emit_literal(*lit),
        Expression::ZeroValue(ty) => {
            Ok(format!("<{} as Default>::default()", rust_type(module, *ty)?))
        }
        Expression::Compose { ty, components } => {
            let mut vals = Vec::with_capacity(components.len());
            for &c in components {
                vals.push(strip_enclosing_parens(&emit_const_expr(module, c)?));
            }
            match &module.types[*ty].inner {
                TypeInner::Vector { size, scalar } => Ok(format!(
                    "{}::new({})",
                    vec_type_name(*size, *scalar)?,
                    vals.join(", ")
                )),
                TypeInner::Array { .. } => Ok(format!("[{}]", vals.join(", "))),
                other => Err(format!("unsupported const Compose: {other:?}")),
            }
        }
        Expression::Splat { size, value } => {
            let scalar = const_expr_scalar(module, *value)?;
            let v = strip_enclosing_parens(&emit_const_expr(module, *value)?);
            emit_splat(*size, scalar, &v)
        }
        other => Err(format!("unsupported const expression: {other:?}")),
    }
}

fn const_expr_scalar(module: &Module, h: Handle<Expression>) -> Result<Scalar, String> {
    match &module.global_expressions[h] {
        Expression::Literal(lit) => match lit {
            Literal::F32(_) => Ok(Scalar::F32),
            Literal::U32(_) => Ok(Scalar::U32),
            Literal::I32(_) => Ok(Scalar::I32),
            Literal::Bool(_) => Ok(Scalar::BOOL),
            other => Err(format!("unsupported const splat literal: {other:?}")),
        },
        Expression::ZeroValue(ty) => match module.types[*ty].inner {
            TypeInner::Scalar(s) => Ok(s),
            ref other => Err(format!("expected scalar ZeroValue in const splat, got {other:?}")),
        },
        Expression::Constant(ch) => match module.types[module.constants[*ch].ty].inner {
            TypeInner::Scalar(s) => Ok(s),
            ref other => Err(format!("expected scalar Constant in const splat, got {other:?}")),
        },
        other => Err(format!("unsupported const splat value expression: {other:?}")),
    }
}

fn emit_splat(size: VectorSize, scalar: Scalar, val: &str) -> Result<String, String> {
    let ctor = vec_type_name(size, scalar)?;
    if size != VectorSize::Tri {
        return Err(format!(
            "unsupported splat on {ctor}: only Vec3f::splat is implemented in wgsl_rt"
        ));
    }
    Ok(format!("{ctor}::splat({val})"))
}

fn is_comparison_op(op: BinaryOperator) -> bool {
    matches!(
        op,
        BinaryOperator::Equal
            | BinaryOperator::NotEqual
            | BinaryOperator::Less
            | BinaryOperator::LessEqual
            | BinaryOperator::Greater
            | BinaryOperator::GreaterEqual
    )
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
    format!("({l} {sym} {r})")
}

/// Strips one outer matching `(...)` pair when the opening `(` at byte 0 closes at the last byte.
fn strip_enclosing_parens(s: &str) -> String {
    let bytes = s.as_bytes();
    if bytes.len() >= 2 && bytes[0] == b'(' && bytes[bytes.len() - 1] == b')' {
        let mut depth = 0usize;
        for (i, &b) in bytes.iter().enumerate() {
            match b {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 && i + 1 < bytes.len() {
                        return s.to_string();
                    }
                }
                _ => {}
            }
        }
        return s[1..bytes.len() - 1].to_string();
    }
    s.to_string()
}

fn rust_type(module: &Module, handle: Handle<Type>) -> Result<String, String> {
    match &module.types[handle].inner {
        TypeInner::Scalar(s) => Ok(scalar_rust_name(*s)?.to_string()),
        TypeInner::Vector { size, scalar } => Ok(vec_type_name(*size, *scalar)?.to_string()),
        TypeInner::Array {
            base,
            size: ArraySize::Constant(n),
            ..
        } => Ok(format!("[{}; {}]", rust_type(module, *base)?, n.get())),
        TypeInner::Struct { .. } => module.types[handle]
            .name
            .clone()
            .ok_or_else(|| "unnamed struct".to_string()),
        other => Err(format!("unsupported WGSL type in document.wgsl: {other:?}")),
    }
}

fn scalar_rust_name(s: Scalar) -> Result<&'static str, String> {
    match (s.kind, s.width) {
        (ScalarKind::Float, 4) => Ok("f32"),
        (ScalarKind::Uint, 4) => Ok("u32"),
        (ScalarKind::Sint, 4) => Ok("i32"),
        (ScalarKind::Bool, _) => Ok("bool"),
        other => Err(format!("unsupported scalar type: {other:?}")),
    }
}

fn vec_type_name(size: VectorSize, scalar: Scalar) -> Result<&'static str, String> {
    match (size, scalar.kind, scalar.width) {
        (VectorSize::Bi, ScalarKind::Float, 4) => Ok("Vec2f"),
        (VectorSize::Tri, ScalarKind::Float, 4) => Ok("Vec3f"),
        (VectorSize::Quad, ScalarKind::Float, 4) => Ok("Vec4f"),
        other => Err(format!("unsupported vector type in wgsl_rt: {other:?}")),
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

/// Fast (< 2 ms) build-time self-check ensuring `wgsl_to_rust` catches silent miscompilation traps.
fn run_self_checks() {
    check_bitcast_and_binary_codegen();
    check_local_init_and_const_splat();
    check_rejection_traps();
    check_control_flow_callee_traps();
}

fn check_bitcast_and_binary_codegen() {
    let sum = emit_binary(BinaryOperator::Add, "a", "b");
    let prod = emit_binary(BinaryOperator::Multiply, &sum, "c");
    assert_eq!(prod, "((a + b) * c)");
    assert_eq!(strip_enclosing_parens(&prod), "(a + b) * c");
    assert_eq!(strip_enclosing_parens("(a + b) * (c + d)"), "(a + b) * (c + d)");

    let bitcast_wgsl = r#"
        fn f(x: f32, u: u32, i: i32) -> f32 {
            let a = bitcast<u32>(x);
            let b = bitcast<f32>(u);
            let c = bitcast<i32>(x);
            let d = bitcast<f32>(i);
            let e = bitcast<i32>(u);
            let g = bitcast<u32>(i);
            return b + d + f32(a + g) + f32(c + e);
        }
    "#;
    let rust = compile_wgsl_to_rust(bitcast_wgsl).expect("valid scalar bitcasts");
    assert!(rust.contains("f32::to_bits("));
    assert!(rust.contains("f32::from_bits("));
    assert!(rust.contains("as i32"));
    assert!(rust.contains("as u32"));
    assert!(rust.contains("as f32"));
}

fn check_local_init_and_const_splat() {
    let cond_local = r#"
        fn f(cond: bool) -> f32 {
            var x: f32;
            if (cond) {
                x = 1.0;
            }
            return x;
        }
    "#;
    let rust_cond = compile_wgsl_to_rust(cond_local).expect("conditional local");
    assert!(
        rust_cond.contains("= <f32 as Default>::default();"),
        "conditional local store must retain WGSL zero-init:\n{rust_cond}"
    );

    let def_local = r#"
        fn f(cond: bool) -> f32 {
            var x: f32;
            x = 2.0;
            if (cond) {
                x = 3.0;
            }
            return x;
        }
    "#;
    let rust_def = compile_wgsl_to_rust(def_local).expect("definitely assigned local");
    assert!(
        !rust_def.contains("Default::default"),
        "definitely assigned local should omit dead default init:\n{rust_def}"
    );

    let const_splat_f32 = r#"
        const C: vec3<f32> = vec3<f32>(1.0);
        fn f(i: u32) -> f32 {
            var arr = array<vec3<f32>, 1>(C);
            return arr[i].x;
        }
    "#;
    let rust_splat = compile_wgsl_to_rust(const_splat_f32).expect("const f32 splat");
    assert!(rust_splat.contains("Vec3f::splat(1.0_f32)"));
}

fn check_rejection_traps() {
    let cases: &[(&str, &str, &str)] = &[
        (
            "vector bitcast",
            "fn f(v: vec2<f32>) -> vec2<u32> { return bitcast<vec2<u32>>(v); }",
            "unsupported vector type",
        ),
        (
            "vector bitcast expression",
            "fn f(v: vec2<f32>) -> f32 { let b = bitcast<vec2<f32>>(v); return b.x; }",
            "unsupported non-scalar WGSL `as`/`bitcast`",
        ),
        (
            "ImageSample offset",
            "const OFF: vec2<i32> = vec2<i32>(1, 0);
             @group(0) @binding(0) var t: texture_2d<f32>;
             @group(0) @binding(1) var s: sampler;
             @fragment fn fs_main() -> @location(0) vec4<f32> {
                 return textureSample(t, s, vec2<f32>(0.5, 0.5), OFF);
             }",
            "unsupported WGSL ImageSample options",
        ),
        (
            "ImageSample explicit non-zero level",
            "@group(0) @binding(0) var t: texture_2d<f32>;
             @group(0) @binding(1) var s: sampler;
             @fragment fn fs_main() -> @location(0) vec4<f32> {
                 return textureSampleLevel(t, s, vec2<f32>(0.5, 0.5), 1.0);
             }",
            "unsupported WGSL ImageSample options",
        ),
        (
            "ImageSample gather",
            "@group(0) @binding(0) var t: texture_2d<f32>;
             @group(0) @binding(1) var s: sampler;
             @fragment fn fs_main() -> @location(0) vec4<f32> {
                 return textureGather(0, t, s, vec2<f32>(0.5, 0.5));
             }",
            "unsupported WGSL ImageSample options",
        ),
        (
            "vector Equal comparison",
            "fn f(a: vec3<f32>, b: vec3<f32>) -> f32 { let eq = (a == b); return select(0.0, 1.0, eq.x); }",
            "unsupported vector comparison operator Equal",
        ),
        (
            "vector Less comparison",
            "fn f(a: vec3<f32>, b: vec3<f32>) -> f32 { let lt = (a < b); return select(0.0, 1.0, lt.x); }",
            "unsupported vector comparison operator Less",
        ),
        (
            "discard inside non-fragment helper",
            "fn helper() { discard; }",
            "Statement::Kill",
        ),
        (
            "non-flat VertexOut varying",
            "struct VertexOut {
                 @builtin(position) clip_pos: vec4<f32>,
                 @location(0) uv: vec2<f32>,
                 @location(1) smooth_col: vec4<f32>,
             };
             @vertex fn vs_main() -> VertexOut {
                 var o: VertexOut;
                 o.clip_pos = vec4<f32>(0.0, 0.0, 0.0, 1.0);
                 o.uv = vec2<f32>(0.0, 0.0);
                 o.smooth_col = vec4<f32>(1.0, 1.0, 1.0, 1.0);
                 return o;
             }",
            "@interpolate(flat)",
        ),
        (
            "fs_main reading clip_pos directly",
            "struct VertexOut {
                 @builtin(position) clip_pos: vec4<f32>,
                 @location(0) uv: vec2<f32>,
             };
             @fragment fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
                 return in.clip_pos;
             }",
            "clip_pos",
        ),
        (
            "fs_main reading clip_pos via helper",
            "struct VertexOut {
                 @builtin(position) clip_pos: vec4<f32>,
                 @location(0) uv: vec2<f32>,
             };
             fn read_pos(v: VertexOut) -> vec4<f32> { return v.clip_pos; }
             @fragment fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
                 return read_pos(in);
             }",
            "clip_pos",
        ),
        (
            "const u32 splat",
            "const C: vec3<u32> = vec3<u32>(1u);
             fn f(i: u32) -> u32 {
                 return C[i];
             }",
            "unsupported vector type",
        ),
        (
            "unimplemented math helper (floor)",
            "fn f(x: f32) -> f32 { return floor(x); }",
            "unsupported WGSL math function",
        ),
        (
            "unimplemented vector type (vec2<u32>)",
            "fn f(v: vec2<u32>) -> u32 { return v.x; }",
            "unsupported vector type",
        ),
    ];

    assert_rejection_cases(cases);
}

fn check_control_flow_callee_traps() {
    let cases: &[(&str, &str, &str)] = &[
        (
            "fs_main reading clip_pos via helper inside switch",
            "struct VertexOut {
                 @builtin(position) clip_pos: vec4<f32>,
                 @location(0) uv: vec2<f32>,
                 @location(1) @interpolate(flat) kind: u32,
             };
             fn read_pos(v: VertexOut) -> vec4<f32> { return v.clip_pos; }
             @fragment fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
                 switch (in.kind) {
                     case 0u: { return read_pos(in); }
                     default: { return vec4<f32>(0.0, 0.0, 0.0, 1.0); }
                 }
             }",
            "clip_pos",
        ),
        (
            "fs_main reading clip_pos via helper inside loop",
            "struct VertexOut {
                 @builtin(position) clip_pos: vec4<f32>,
                 @location(0) uv: vec2<f32>,
             };
             fn read_pos(v: VertexOut) -> vec4<f32> { return v.clip_pos; }
             @fragment fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
                 var out = vec4<f32>(0.0, 0.0, 0.0, 1.0);
                 loop {
                     out = read_pos(in);
                     break;
                 }
                 return out;
             }",
            "clip_pos",
        ),
    ];
    assert_rejection_cases(cases);
}

fn assert_rejection_cases(cases: &[(&str, &str, &str)]) {
    for &(label, wgsl, expected_err) in cases {
        let Err(err) = compile_wgsl_to_rust(wgsl) else {
            panic!("wgsl_to_rust self-check `{label}` unexpectedly succeeded");
        };
        assert!(
            !err.starts_with("WGSL parse error:") && !err.starts_with("WGSL validation error:"),
            "wgsl_to_rust self-check `{label}` failed WGSL parse/validation instead of codegen guard:\n{err}"
        );
        assert!(
            err.contains(expected_err),
            "wgsl_to_rust self-check `{label}` error did not contain `{expected_err}`:\n{err}"
        );
    }
}
