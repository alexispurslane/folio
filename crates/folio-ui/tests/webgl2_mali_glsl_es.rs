//! WebGL2 / OpenGL ES 3.00 (ARM Mali-G715 + Chromium ANGLE) shader specifications and
//! differential Naga IR property tests.
//!
//! Specification reference:
//! - OpenGL ES Shading Language 3.00 (`#version 300 es`), Section 4.5.4 ("Default Precision
//!   Qualifiers"): fragment shaders define no default precision qualifier for `float`.
//! - Chromium's ANGLE WebGL2 translator strips global `precision highp float;` directives from
//!   fragment shaders and qualifies variable declarations individually, leaving anonymous float,
//!   vector, and matrix array constructor rvalues (`vec4[8](...)`, `float[8](...)`, `vec2[6](...)`)
//!   unqualified. ARM Mali drivers reject such shaders with `S0032: no default precision defined`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use naga::back::glsl;
use naga::proc::BoundsCheckPolicies;
use naga::valid::{Capabilities, ValidationFlags, Validator};
use naga::{
    BinaryOperator, Block, Expression, Function, Handle, Literal, MathFunction, Module,
    ScalarKind, ShaderStage, Statement, SwitchValue, UnaryOperator,
};
use proptest::prelude::*;
use regex::Regex;

struct ShaderPipelineSpec {
    name: &'static str,
    rel_files: &'static [&'static str],
}

const SHADER_PIPELINES: &[ShaderPipelineSpec] = &[
    ShaderPipelineSpec {
        name: "iced_wgpu::blit",
        rel_files: &["patches/iced_wgpu/src/shader/blit.wgsl"],
    },
    ShaderPipelineSpec {
        name: "iced_wgpu::image",
        rel_files: &[
            "patches/iced_wgpu/src/shader/vertex.wgsl",
            "patches/iced_wgpu/src/shader/image.wgsl",
        ],
    },
    ShaderPipelineSpec {
        name: "iced_wgpu::quad::solid",
        rel_files: &[
            "patches/iced_wgpu/src/shader/color.wgsl",
            "patches/iced_wgpu/src/shader/quad.wgsl",
            "patches/iced_wgpu/src/shader/vertex.wgsl",
            "patches/iced_wgpu/src/shader/quad/solid.wgsl",
        ],
    },
    ShaderPipelineSpec {
        name: "iced_wgpu::quad::gradient",
        rel_files: &[
            "patches/iced_wgpu/src/shader/quad.wgsl",
            "patches/iced_wgpu/src/shader/vertex.wgsl",
            "patches/iced_wgpu/src/shader/quad/gradient.wgsl",
            "patches/iced_wgpu/src/shader/color.wgsl",
            "patches/iced_wgpu/src/shader/color/linear_rgb.wgsl",
        ],
    },
    ShaderPipelineSpec {
        name: "iced_wgpu::triangle::solid",
        rel_files: &[
            "patches/iced_wgpu/src/shader/triangle.wgsl",
            "patches/iced_wgpu/src/shader/triangle/solid.wgsl",
            "patches/iced_wgpu/src/shader/color.wgsl",
        ],
    },
    ShaderPipelineSpec {
        name: "iced_wgpu::triangle::gradient",
        rel_files: &[
            "patches/iced_wgpu/src/shader/triangle.wgsl",
            "patches/iced_wgpu/src/shader/triangle/gradient.wgsl",
            "patches/iced_wgpu/src/shader/color.wgsl",
            "patches/iced_wgpu/src/shader/color/linear_rgb.wgsl",
        ],
    },
    ShaderPipelineSpec {
        name: "folio_ui::document",
        rel_files: &["crates/folio-ui/src/document.wgsl"],
    },
];

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn load_concatenated_wgsl(rel_files: &[&str]) -> String {
    let root = workspace_root();
    let mut combined = String::new();
    for rel in rel_files {
        let path = root.join(rel);
        let text = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed reading {}: {e}", path.display()));
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(&text);
    }
    combined
}

fn parse_and_check_webgl2_mali_glsl(pipeline_name: &str, wgsl_src: &str) -> Result<Module, String> {
    let module = naga::front::wgsl::parse_str(wgsl_src)
        .map_err(|e| format!("{pipeline_name}: WGSL parse error: {}", e.emit_to_string(wgsl_src)))?;
    let info = Validator::new(ValidationFlags::all(), Capabilities::SHADER_FLOAT16_IN_FLOAT32)
        .validate(&module)
        .map_err(|e| format!("{pipeline_name}: WGSL validation error: {e:?}"))?;

    let array_ctor_re =
        Regex::new(r"\b(float|vec[234]|mat[234](?:x[234])?)\s*\[\s*\d+\s*\]\s*\(").unwrap();
    let frag_mat_ctor_re = Regex::new(r"\bmat[234](?:x[234])?\s*\(").unwrap();

    let mut violations = Vec::new();
    let options = glsl::Options {
        version: glsl::Version::Embedded {
            version: 300,
            is_webgl: true,
        },
        writer_flags: glsl::WriterFlags::ADJUST_COORDINATE_SPACE,
        binding_map: glsl::BindingMap::default(),
        zero_initialize_workgroup_memory: true,
    };

    for ep in &module.entry_points {
        let pipeline_options = glsl::PipelineOptions {
            shader_stage: ep.stage,
            entry_point: ep.name.clone(),
            multiview: None,
        };
        let mut glsl_out = String::new();
        let mut writer = glsl::Writer::new(
            &mut glsl_out,
            &module,
            &info,
            &options,
            &pipeline_options,
            BoundsCheckPolicies::default(),
        )
        .map_err(|e| format!("{pipeline_name}::{}: GLSL writer init error: {e}", ep.name))?;
        writer
            .write()
            .map_err(|e| format!("{pipeline_name}::{}: GLSL write error: {e}", ep.name))?;

        for (line_idx, line) in glsl_out.lines().enumerate() {
            if let Some(m) = array_ctor_re.find(line) {
                violations.push(format!(
                    "{pipeline_name}::{} ({:?}) line {}: forbidden GLSL ES 3.00 float/vec/mat array constructor `{}` in `{}`",
                    ep.name,
                    ep.stage,
                    line_idx + 1,
                    m.as_str(),
                    line.trim()
                ));
            }
            if ep.stage == ShaderStage::Fragment
                && !line.trim_start().starts_with("uniform ")
                && !line.trim_start().starts_with("in ")
                && !line.trim_start().starts_with("out ")
                && let Some(m) = frag_mat_ctor_re.find(line)
            {
                violations.push(format!(
                    "{pipeline_name}::{} (Fragment) line {}: forbidden fragment matrix constructor `{}` in `{}`",
                    ep.name,
                    line_idx + 1,
                    m.as_str(),
                    line.trim()
                ));
            }
        }
    }

    if violations.is_empty() {
        Ok(module)
    } else {
        Err(violations.join("\n"))
    }
}

/// Level 1 BDD regression specification for GitHub issue #25 (blank white screen on Pixel 8
/// ARM Mali-G715 under Vanadium WebView WebGL2).
#[test]
fn all_folio_and_iced_wgpu_shaders_emit_webgl2_mali_safe_glsl_es_300() {
    // Given every WGSL shader module compiled by Folio and iced_wgpu on WebGL2 / OpenGL ES 3.0
    let mut all_errors = Vec::new();

    // When each vertex and fragment entry point is lowered through Naga to WebGL2 `#version 300 es`
    for spec in SHADER_PIPELINES {
        let src = load_concatenated_wgsl(spec.rel_files);
        if let Err(err) = parse_and_check_webgl2_mali_glsl(spec.name, &src) {
            all_errors.push(err);
        }
    }

    // Then zero entry points emit anonymous float/vector/matrix array constructors or fragment matrix constructors
    assert!(
        all_errors.is_empty(),
        "WebGL2 / ARM Mali GLSL ES 3.00 precision violations detected:\n{}",
        all_errors.join("\n")
    );
}

// ---------------------------------------------------------------------------
// Minimal CPU Naga IR evaluator for differential PBT against naive math models
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Val {
    F32(f32),
    I32(i32),
    U32(u32),
    Bool(bool),
    Vec(Vec<Val>),
    Struct(Vec<Val>),
}

impl Val {
    fn as_f32(&self) -> f32 {
        match self {
            Self::F32(v) => *v,
            other => panic!("expected f32, got {other:?}"),
        }
    }
    fn as_u32(&self) -> u32 {
        match self {
            Self::U32(v) => *v,
            other => panic!("expected u32, got {other:?}"),
        }
    }
    fn as_bool(&self) -> bool {
        match self {
            Self::Bool(v) => *v,
            other => panic!("expected bool, got {other:?}"),
        }
    }
    fn as_vec_f32(&self) -> Vec<f32> {
        match self {
            Self::Vec(items) => items.iter().map(Self::as_f32).collect(),
            other => panic!("expected vec<f32>, got {other:?}"),
        }
    }
    fn as_struct(&self) -> &[Val] {
        match self {
            Self::Struct(fields) => fields,
            other => panic!("expected struct, got {other:?}"),
        }
    }
}

#[derive(Debug)]
enum Flow {
    Next,
    Break,
    Continue,
    Return(Option<Val>),
}

fn zero_val(module: &Module, ty: Handle<naga::Type>) -> Val {
    match &module.types[ty].inner {
        naga::TypeInner::Scalar(s) => match s.kind {
            ScalarKind::Float => Val::F32(0.0),
            ScalarKind::Sint => Val::I32(0),
            ScalarKind::Uint => Val::U32(0),
            ScalarKind::Bool => Val::Bool(false),
            ScalarKind::AbstractInt | ScalarKind::AbstractFloat => unreachable!(),
        },
        naga::TypeInner::Vector { size, scalar } => {
            let n = *size as usize;
            let elem = match scalar.kind {
                ScalarKind::Float => Val::F32(0.0),
                ScalarKind::Sint => Val::I32(0),
                ScalarKind::Uint => Val::U32(0),
                ScalarKind::Bool => Val::Bool(false),
                ScalarKind::AbstractInt | ScalarKind::AbstractFloat => unreachable!(),
            };
            Val::Vec(vec![elem; n])
        }
        naga::TypeInner::Matrix { columns, rows, .. } => {
            let col = Val::Vec(vec![Val::F32(0.0); *rows as usize]);
            Val::Vec(vec![col; *columns as usize])
        }
        naga::TypeInner::Array { base, size, .. } => {
            let n = match size {
                naga::ArraySize::Constant(nz) => nz.get() as usize,
                other => panic!("unsupported array size {other:?}"),
            };
            Val::Vec(vec![zero_val(module, *base); n])
        }
        naga::TypeInner::Struct { members, .. } => {
            Val::Struct(members.iter().map(|m| zero_val(module, m.ty)).collect())
        }
        other => panic!("unsupported zero_val type: {other:?}"),
    }
}

struct NagaEval<'a> {
    module: &'a Module,
    globals: HashMap<String, Val>,
}

impl<'a> NagaEval<'a> {
    fn new(module: &'a Module) -> Self {
        let mut globals = HashMap::new();
        for (_, gv) in module.global_variables.iter() {
            if let Some(name) = &gv.name
                && let Some(init) = gv.init
            {
                let dummy_fn = Function::default();
                let val = eval_const_expr(module, &dummy_fn, init);
                globals.insert(name.clone(), val);
            }
        }
        Self { module, globals }
    }

    fn call_entry_point(&mut self, name: &str, args: Vec<Val>) -> Val {
        let ep = self
            .module
            .entry_points
            .iter()
            .find(|ep| ep.name == name)
            .unwrap_or_else(|| panic!("entry point {name} not found"));
        self.eval_fn(&ep.function, args)
            .expect("entry point return value")
    }

    fn eval_fn(&mut self, func: &Function, args: Vec<Val>) -> Option<Val> {
        let locals: Vec<Val> = func
            .local_variables
            .iter()
            .map(|(_, lv)| {
                if let Some(init) = lv.init {
                    eval_const_expr(self.module, func, init)
                } else {
                    zero_val(self.module, lv.ty)
                }
            })
            .collect();
        let mut frame = FnFrame {
            func,
            args,
            locals,
            baked: HashMap::new(),
        };
        match self.exec_block(&mut frame, &func.body) {
            Flow::Return(v) => v,
            Flow::Next => None,
            other => panic!("unexpected top-level flow {other:?}"),
        }
    }

    fn exec_block(&mut self, frame: &mut FnFrame<'_>, block: &Block) -> Flow {
        for stmt in block.iter() {
            let flow = self.exec_stmt(frame, stmt);
            if !matches!(flow, Flow::Next) {
                return flow;
            }
        }
        Flow::Next
    }

    fn exec_stmt(&mut self, frame: &mut FnFrame<'_>, stmt: &Statement) -> Flow {
        match stmt {
            Statement::Emit(range) => {
                self.emit_range(frame, range.clone());
                Flow::Next
            }
            Statement::Block(inner) => self.exec_block(frame, inner),
            Statement::If {
                condition,
                accept,
                reject,
            } => {
                let cond = self.eval_expr(frame, *condition).as_bool();
                self.exec_block(frame, if cond { accept } else { reject })
            }
            Statement::Switch { selector, cases } => self.exec_switch(frame, *selector, cases),
            Statement::Loop {
                body,
                continuing,
                break_if,
            } => self.exec_loop(frame, body, continuing, *break_if),
            Statement::Break => Flow::Break,
            Statement::Continue => Flow::Continue,
            Statement::Return { value } => Flow::Return(value.map(|h| self.eval_expr(frame, h))),
            Statement::Store { pointer, value } => {
                let rhs = self.eval_expr(frame, *value);
                self.store_ptr(frame, *pointer, rhs);
                Flow::Next
            }
            Statement::Call {
                function,
                arguments,
                result,
            } => {
                let call_args: Vec<Val> = arguments
                    .iter()
                    .map(|a| self.eval_expr(frame, *a))
                    .collect();
                let callee = &self.module.functions[*function];
                let ret = self.eval_fn(callee, call_args);
                if let (Some(res_h), Some(val)) = (result, ret) {
                    frame.baked.insert(*res_h, val);
                }
                Flow::Next
            }
            other => panic!("unsupported statement in test evaluator: {other:?}"),
        }
    }

    fn emit_range(&self, frame: &mut FnFrame<'_>, range: naga::Range<Expression>) {
        for h in range {
            if !is_ptr_expr(frame.func, h) {
                let v = self.eval_expr_inner(frame, h);
                frame.baked.insert(h, v);
            }
        }
    }

    fn exec_switch(
        &mut self,
        frame: &mut FnFrame<'_>,
        selector: Handle<Expression>,
        cases: &[naga::SwitchCase],
    ) -> Flow {
        let sel_i64 = match self.eval_expr(frame, selector) {
            Val::I32(v) => i64::from(v),
            Val::U32(v) => i64::from(v),
            other => panic!("invalid switch selector {other:?}"),
        };
        let start = cases
            .iter()
            .position(|c| match c.value {
                SwitchValue::I32(v) => i64::from(v) == sel_i64,
                SwitchValue::U32(v) => i64::from(v) == sel_i64,
                SwitchValue::Default => false,
            })
            .or_else(|| {
                cases
                    .iter()
                    .position(|c| matches!(c.value, SwitchValue::Default))
            });
        let Some(idx) = start else {
            return Flow::Next;
        };
        for case in &cases[idx..] {
            match self.exec_block(frame, &case.body) {
                Flow::Break => return Flow::Next,
                Flow::Next if !case.fall_through => return Flow::Next,
                Flow::Next => continue,
                flow @ (Flow::Continue | Flow::Return(_)) => return flow,
            }
        }
        Flow::Next
    }

    fn exec_loop(
        &mut self,
        frame: &mut FnFrame<'_>,
        body: &Block,
        continuing: &Block,
        break_if: Option<Handle<Expression>>,
    ) -> Flow {
        loop {
            match self.exec_block(frame, body) {
                Flow::Next | Flow::Continue => {}
                Flow::Break => return Flow::Next,
                ret @ Flow::Return(_) => return ret,
            }
            match self.exec_block(frame, continuing) {
                Flow::Next => {}
                Flow::Break => return Flow::Next,
                ret @ Flow::Return(_) => return ret,
                Flow::Continue => unreachable!(),
            }
            if let Some(cond_h) = break_if
                && self.eval_expr(frame, cond_h).as_bool()
            {
                return Flow::Next;
            }
        }
    }

    fn store_ptr(&mut self, frame: &mut FnFrame<'_>, ptr: Handle<Expression>, rhs: Val) {
        let mut indices = Vec::new();
        let mut cur = ptr;
        loop {
            match &frame.func.expressions[cur] {
                Expression::LocalVariable(lv) => {
                    assign_nested(&mut frame.locals[lv.index()], &indices, rhs);
                    return;
                }
                Expression::AccessIndex { base, index } => {
                    indices.push(*index as usize);
                    cur = *base;
                }
                Expression::Access { base, index } => {
                    let idx_v = self.eval_expr_inner(frame, *index);
                    let i = match idx_v {
                        Val::I32(v) => usize::try_from(v).expect("non-negative index"),
                        Val::U32(v) => v as usize,
                        other => panic!("invalid index {other:?}"),
                    };
                    indices.push(i);
                    cur = *base;
                }
                other => panic!("unsupported store target {other:?}"),
            }
        }
    }

    fn eval_expr(&self, frame: &FnFrame<'_>, h: Handle<Expression>) -> Val {
        if let Some(v) = frame.baked.get(&h) {
            return v.clone();
        }
        self.eval_expr_inner(frame, h)
    }

    fn eval_expr_inner(&self, frame: &FnFrame<'_>, h: Handle<Expression>) -> Val {
        let func = frame.func;
        match &func.expressions[h] {
            Expression::Literal(lit) => eval_lit(*lit),
            Expression::Constant(ch) => {
                eval_const_expr(self.module, func, self.module.constants[*ch].init)
            }
            Expression::ZeroValue(ty) => zero_val(self.module, *ty),
            Expression::FunctionArgument(i) => frame.args[*i as usize].clone(),
            Expression::LocalVariable(lv) => frame.locals[lv.index()].clone(),
            Expression::GlobalVariable(gv) => {
                let name = self.module.global_variables[*gv]
                    .name
                    .as_deref()
                    .expect("named global");
                self.globals
                    .get(name)
                    .unwrap_or_else(|| panic!("missing global `{name}`"))
                    .clone()
            }
            Expression::Load { pointer } => self.eval_expr_inner(frame, *pointer),
            Expression::Compose { ty, components } => {
                let vals: Vec<Val> = components
                    .iter()
                    .map(|c| self.eval_expr(frame, *c))
                    .collect();
                compose_val(self.module, *ty, vals)
            }
            Expression::Splat { size, value } => {
                let v = self.eval_expr(frame, *value);
                Val::Vec(vec![v; *size as usize])
            }
            Expression::Swizzle {
                size,
                vector,
                pattern,
            } => {
                let Val::Vec(items) = self.eval_expr(frame, *vector) else {
                    panic!("swizzle on non-vec");
                };
                Val::Vec(
                    (0..*size as usize)
                        .map(|i| items[pattern[i] as usize].clone())
                        .collect(),
                )
            }
            Expression::AccessIndex { base, index } => {
                match self.eval_expr(frame, *base) {
                    Val::Vec(items) | Val::Struct(items) => items[*index as usize].clone(),
                    other => panic!("AccessIndex on {other:?}"),
                }
            }
            Expression::Access { base, index } => {
                let b = self.eval_expr(frame, *base);
                let idx = match self.eval_expr(frame, *index) {
                    Val::I32(v) => usize::try_from(v).expect("non-negative index"),
                    Val::U32(v) => v as usize,
                    other => panic!("bad index {other:?}"),
                };
                match b {
                    Val::Vec(items) => items[idx].clone(),
                    other => panic!("Access on {other:?}"),
                }
            }
            Expression::Unary { op, expr } => eval_unary(*op, self.eval_expr(frame, *expr)),
            Expression::Binary { op, left, right } => {
                eval_binary(*op, self.eval_expr(frame, *left), self.eval_expr(frame, *right))
            }
            Expression::Select {
                condition,
                accept,
                reject,
            } => eval_select(
                self.eval_expr(frame, *condition),
                self.eval_expr(frame, *accept),
                self.eval_expr(frame, *reject),
            ),
            Expression::As {
                expr,
                kind,
                convert,
            } => {
                let val = self.eval_expr(frame, *expr);
                if convert.is_some() {
                    eval_cast(val, *kind)
                } else {
                    eval_bitcast(val, *kind)
                }
            }
            Expression::Math {
                fun,
                arg,
                arg1,
                arg2,
                ..
            } => {
                let a0 = self.eval_expr(frame, *arg);
                let a1 = arg1.map(|h| self.eval_expr(frame, h));
                let a2 = arg2.map(|h| self.eval_expr(frame, h));
                eval_math(*fun, a0, a1, a2)
            }
            other => panic!("unsupported expression in test evaluator: {other:?}"),
        }
    }
}

struct FnFrame<'a> {
    func: &'a Function,
    args: Vec<Val>,
    locals: Vec<Val>,
    baked: HashMap<Handle<Expression>, Val>,
}

fn compose_val(module: &Module, ty: Handle<naga::Type>, vals: Vec<Val>) -> Val {
    match &module.types[ty].inner {
        naga::TypeInner::Struct { .. } => Val::Struct(vals),
        naga::TypeInner::Vector { .. } => {
            let mut flat = Vec::new();
            for v in vals {
                match v {
                    Val::Vec(inner) => flat.extend(inner),
                    scalar => flat.push(scalar),
                }
            }
            Val::Vec(flat)
        }
        naga::TypeInner::Matrix { .. } | naga::TypeInner::Array { .. } => Val::Vec(vals),
        other => panic!("unsupported compose {other:?}"),
    }
}

fn eval_select(c: Val, a: Val, r: Val) -> Val {
    match (c, a, r) {
        (Val::Bool(b), a, r) => {
            if b {
                a
            } else {
                r
            }
        }
        (Val::Vec(cs), Val::Vec(as_), Val::Vec(rs)) => Val::Vec(
            cs.into_iter()
                .zip(as_.into_iter().zip(rs))
                .map(|(cb, (av, rv))| if cb.as_bool() { av } else { rv })
                .collect(),
        ),
        other => panic!("unsupported select {other:?}"),
    }
}

fn is_ptr_expr(func: &Function, h: Handle<Expression>) -> bool {
    match &func.expressions[h] {
        Expression::LocalVariable(_) | Expression::GlobalVariable(_) => true,
        Expression::AccessIndex { base, .. } | Expression::Access { base, .. } => {
            is_ptr_expr(func, *base)
        }
        _ => false,
    }
}

fn assign_nested(target: &mut Val, rev_indices: &[usize], rhs: Val) {
    if let Some((&idx, rest)) = rev_indices.split_last() {
        match target {
            Val::Vec(items) | Val::Struct(items) => assign_nested(&mut items[idx], rest, rhs),
            other => panic!("cannot index into {other:?}"),
        }
    } else {
        *target = rhs;
    }
}

fn eval_lit(lit: Literal) -> Val {
    match lit {
        Literal::F32(v) => Val::F32(v),
        Literal::I32(v) => Val::I32(v),
        Literal::U32(v) => Val::U32(v),
        Literal::Bool(v) => Val::Bool(v),
        other => panic!("unsupported literal {other:?}"),
    }
}

fn eval_const_expr(module: &Module, func: &Function, h: Handle<Expression>) -> Val {
    let expr = if h.index() < module.global_expressions.len()
        && (func.expressions.is_empty() || h.index() >= func.expressions.len())
    {
        &module.global_expressions[h]
    } else if !func.expressions.is_empty() && h.index() < func.expressions.len() {
        &func.expressions[h]
    } else {
        &module.global_expressions[h]
    };
    match expr {
        Expression::Literal(lit) => eval_lit(*lit),
        Expression::ZeroValue(ty) => zero_val(module, *ty),
        Expression::Compose { ty, components } => {
            let vals: Vec<Val> = components
                .iter()
                .map(|c| eval_const_expr(module, func, *c))
                .collect();
            match &module.types[*ty].inner {
                naga::TypeInner::Struct { .. } => Val::Struct(vals),
                _ => Val::Vec(vals),
            }
        }
        other => panic!("unsupported const expr {other:?}"),
    }
}

fn eval_unary(op: UnaryOperator, v: Val) -> Val {
    match (op, v) {
        (UnaryOperator::Negate, Val::F32(x)) => Val::F32(-x),
        (UnaryOperator::Negate, Val::I32(x)) => Val::I32(-x),
        (UnaryOperator::Negate, Val::Vec(xs)) => {
            Val::Vec(xs.into_iter().map(|e| eval_unary(op, e)).collect())
        }
        (UnaryOperator::LogicalNot, Val::Bool(b)) => Val::Bool(!b),
        other => panic!("unsupported unary {other:?}"),
    }
}

fn eval_cast(v: Val, kind: ScalarKind) -> Val {
    match (v, kind) {
        (Val::Vec(xs), k) => Val::Vec(xs.into_iter().map(|e| eval_cast(e, k)).collect()),
        (Val::Bool(b), ScalarKind::Float) => Val::F32(if b { 1.0 } else { 0.0 }),
        (Val::U32(u), ScalarKind::Bool) => Val::Bool(u != 0),
        (Val::U32(u), ScalarKind::Float) => Val::F32(u as f32),
        (Val::I32(i), ScalarKind::Float) => Val::F32(i as f32),
        other => panic!("unsupported cast {other:?}"),
    }
}

fn eval_bitcast(v: Val, kind: ScalarKind) -> Val {
    match (v, kind) {
        (Val::Vec(xs), k) => Val::Vec(xs.into_iter().map(|e| eval_bitcast(e, k)).collect()),
        (Val::U32(u), ScalarKind::Float) => Val::F32(f32::from_bits(u)),
        (Val::F32(f), ScalarKind::Uint) => Val::U32(f.to_bits()),
        (Val::I32(i), ScalarKind::Float) => Val::F32(f32::from_bits(i as u32)),
        (Val::F32(f), ScalarKind::Sint) => Val::I32(f.to_bits() as i32),
        other => panic!("unsupported bitcast {other:?}"),
    }
}

fn eval_binary(op: BinaryOperator, l: Val, r: Val) -> Val {
    if let (Val::Vec(cols), Val::Vec(vec_rhs)) = (&l, &r)
        && matches!(cols.first(), Some(Val::Vec(_)))
        && matches!(op, BinaryOperator::Multiply)
    {
        if matches!(vec_rhs.first(), Some(Val::Vec(_))) {
            let out_cols = vec_rhs
                .iter()
                .map(|rhs_col| eval_binary(BinaryOperator::Multiply, l.clone(), rhs_col.clone()))
                .collect();
            return Val::Vec(out_cols);
        }
        let rows = cols[0].as_vec_f32().len();
        let mut out = vec![0.0f32; rows];
        for (c_idx, col) in cols.iter().enumerate() {
            let rhs_s = vec_rhs[c_idx].as_f32();
            for (r_idx, cv) in col.as_vec_f32().into_iter().enumerate() {
                out[r_idx] += cv * rhs_s;
            }
        }
        return Val::Vec(out.into_iter().map(Val::F32).collect());
    }
    match (l, r) {
        (Val::Vec(ls), Val::Vec(rs)) => Val::Vec(
            ls.into_iter()
                .zip(rs)
                .map(|(a, b)| eval_binary(op, a, b))
                .collect(),
        ),
        (Val::Vec(ls), scalar) => Val::Vec(
            ls.into_iter()
                .map(|a| eval_binary(op, a, scalar.clone()))
                .collect(),
        ),
        (scalar, Val::Vec(rs)) => Val::Vec(
            rs.into_iter()
                .map(|b| eval_binary(op, scalar.clone(), b))
                .collect(),
        ),
        (Val::F32(a), Val::F32(b)) => match op {
            BinaryOperator::Add => Val::F32(a + b),
            BinaryOperator::Subtract => Val::F32(a - b),
            BinaryOperator::Multiply => Val::F32(a * b),
            BinaryOperator::Divide => Val::F32(a / b),
            BinaryOperator::Less => Val::Bool(a < b),
            BinaryOperator::LessEqual => Val::Bool(a <= b),
            BinaryOperator::Greater => Val::Bool(a > b),
            BinaryOperator::GreaterEqual => Val::Bool(a >= b),
            BinaryOperator::Equal => Val::Bool(a == b),
            BinaryOperator::NotEqual => Val::Bool(a != b),
            other => panic!("f32 op {other:?}"),
        },
        (Val::I32(a), Val::I32(b)) => match op {
            BinaryOperator::Add => Val::I32(a + b),
            BinaryOperator::Subtract => Val::I32(a - b),
            BinaryOperator::Less => Val::Bool(a < b),
            BinaryOperator::LessEqual => Val::Bool(a <= b),
            BinaryOperator::Greater => Val::Bool(a > b),
            BinaryOperator::GreaterEqual => Val::Bool(a >= b),
            BinaryOperator::Equal => Val::Bool(a == b),
            BinaryOperator::NotEqual => Val::Bool(a != b),
            other => panic!("i32 op {other:?}"),
        },
        (Val::U32(a), Val::U32(b)) => match op {
            BinaryOperator::Add => Val::U32(a.wrapping_add(b)),
            BinaryOperator::Subtract => Val::U32(a.wrapping_sub(b)),
            BinaryOperator::Modulo => Val::U32(a % b),
            BinaryOperator::And => Val::U32(a & b),
            BinaryOperator::InclusiveOr => Val::U32(a | b),
            BinaryOperator::ExclusiveOr => Val::U32(a ^ b),
            BinaryOperator::ShiftLeft => Val::U32(a.wrapping_shl(b)),
            BinaryOperator::ShiftRight => Val::U32(a.wrapping_shr(b)),
            BinaryOperator::Less => Val::Bool(a < b),
            BinaryOperator::LessEqual => Val::Bool(a <= b),
            BinaryOperator::Greater => Val::Bool(a > b),
            BinaryOperator::GreaterEqual => Val::Bool(a >= b),
            BinaryOperator::Equal => Val::Bool(a == b),
            BinaryOperator::NotEqual => Val::Bool(a != b),
            other => panic!("u32 op {other:?}"),
        },
        (Val::Bool(a), Val::Bool(b)) => match op {
            BinaryOperator::LogicalAnd | BinaryOperator::And => Val::Bool(a && b),
            BinaryOperator::LogicalOr | BinaryOperator::InclusiveOr => Val::Bool(a || b),
            other => panic!("bool op {other:?}"),
        },
        other => panic!("unsupported binary {other:?}"),
    }
}

fn eval_math(fun: MathFunction, a0: Val, a1: Option<Val>, a2: Option<Val>) -> Val {
    match fun {
        MathFunction::Dot => {
            let u = a0.as_vec_f32();
            let v = a1.unwrap().as_vec_f32();
            Val::F32(u.iter().zip(v.iter()).map(|(x, y)| x * y).sum())
        }
        MathFunction::Length => {
            let u = a0.as_vec_f32();
            Val::F32(u.iter().map(|x| x * x).sum::<f32>().sqrt())
        }
        MathFunction::Normalize => {
            let u = a0.as_vec_f32();
            let len = u.iter().map(|x| x * x).sum::<f32>().sqrt();
            Val::Vec(u.into_iter().map(|x| Val::F32(x / len)).collect())
        }
        MathFunction::Unpack2x16float => {
            let bits = a0.as_u32();
            let lo = f16_bits_to_f32((bits & 0xFFFF) as u16);
            let hi = f16_bits_to_f32((bits >> 16) as u16);
            Val::Vec(vec![Val::F32(lo), Val::F32(hi)])
        }
        MathFunction::Sin => map_unary_f32(a0, f32::sin),
        MathFunction::Cos => map_unary_f32(a0, f32::cos),
        MathFunction::Fract => map_unary_f32(a0, |x| x - x.floor()),
        MathFunction::Abs => map_unary_f32(a0, f32::abs),
        MathFunction::Round => map_unary_f32(a0, f32::round_ties_even),
        MathFunction::Min => map_binary_f32(a0, a1.unwrap(), f32::min),
        MathFunction::Max => map_binary_f32(a0, a1.unwrap(), f32::max),
        MathFunction::Clamp => map_ternary_f32(a0, a1.unwrap(), a2.unwrap(), |x, lo, hi| {
            x.max(lo).min(hi)
        }),
        MathFunction::Mix => {
            let x = a0;
            let y = a1.unwrap();
            let t = a2.unwrap();
            match (&x, &y, &t) {
                (Val::Vec(_), Val::Vec(_), Val::F32(tf)) => {
                    let tv = Val::Vec(vec![Val::F32(*tf); x.as_vec_f32().len()]);
                    map_ternary_f32(x, y, tv, |a, b, s| a + (b - a) * s)
                }
                _ => map_ternary_f32(x, y, t, |a, b, s| a + (b - a) * s),
            }
        }
        MathFunction::SmoothStep => {
            map_ternary_f32(a0, a1.unwrap(), a2.unwrap(), |e0, e1, x| {
                let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
                t * t * (3.0 - 2.0 * t)
            })
        }
        other => panic!("unsupported math {other:?}"),
    }
}

fn map_unary_f32(a: Val, f: impl Fn(f32) -> f32 + Copy) -> Val {
    match a {
        Val::F32(x) => Val::F32(f(x)),
        Val::Vec(xs) => Val::Vec(xs.into_iter().map(|e| map_unary_f32(e, f)).collect()),
        other => panic!("unary f32 on {other:?}"),
    }
}

fn map_binary_f32(a: Val, b: Val, f: impl Fn(f32, f32) -> f32 + Copy) -> Val {
    match (a, b) {
        (Val::F32(x), Val::F32(y)) => Val::F32(f(x, y)),
        (Val::Vec(xs), Val::Vec(ys)) => Val::Vec(
            xs.into_iter()
                .zip(ys)
                .map(|(x, y)| map_binary_f32(x, y, f))
                .collect(),
        ),
        other => panic!("binary f32 on {other:?}"),
    }
}

fn map_ternary_f32(a: Val, b: Val, c: Val, f: impl Fn(f32, f32, f32) -> f32 + Copy) -> Val {
    match (a, b, c) {
        (Val::F32(x), Val::F32(y), Val::F32(z)) => Val::F32(f(x, y, z)),
        (Val::Vec(xs), Val::Vec(ys), Val::Vec(zs)) => Val::Vec(
            xs.into_iter()
                .zip(ys.into_iter().zip(zs))
                .map(|(x, (y, z))| map_ternary_f32(x, y, z, f))
                .collect(),
        ),
        other => panic!("ternary f32 on {other:?}"),
    }
}

fn f32_to_f16_bits(val: f32) -> u16 {
    let bits = val.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF) as i32;
    let mant = bits & 0x007F_FFFF;
    if exp == 0 {
        return sign;
    }
    if exp == 0xFF {
        return sign | 0x7C00 | if mant != 0 { 0x0200 } else { 0 };
    }
    let half_exp = exp - 127 + 15;
    if half_exp >= 31 {
        return sign | 0x7C00;
    }
    if half_exp <= 0 {
        if half_exp < -10 {
            return sign;
        }
        let m = (mant | 0x0080_0000) >> (1 - half_exp);
        return sign | ((m + 0x1000) >> 13) as u16;
    }
    let round_mant = mant + 0x0000_0FFF + ((mant >> 13) & 1);
    if round_mant & 0x0080_0000 != 0 {
        let next_exp = half_exp + 1;
        if next_exp >= 31 {
            return sign | 0x7C00;
        }
        return sign | ((next_exp as u16) << 10);
    }
    sign | ((half_exp as u16) << 10) | ((round_mant >> 13) as u16)
}

fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exp = ((bits >> 10) & 0x1F) as u32;
    let mant = (bits & 0x03FF) as u32;
    let f_bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            let mut m = mant;
            let mut e = 127u32 - 14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03FF;
            sign | (e << 23) | (m << 13)
        }
    } else if exp == 31 {
        sign | 0x7F80_0000 | (mant << 13)
    } else {
        sign | ((exp + 127 - 15) << 23) | (mant << 13)
    };
    f32::from_bits(f_bits)
}

fn pack_f16_pair(a: f32, b: f32) -> u32 {
    (u32::from(f32_to_f16_bits(a)) << 16) | u32::from(f32_to_f16_bits(b))
}

fn naive_gradient_color(
    raw_pos: [f32; 2],
    dir: [f32; 4],
    packed_colors: [[u32; 2]; 8],
    packed_offsets: [u32; 4],
    is_triangle_shader: bool,
) -> [f32; 4] {
    let unpack_pair = |u: u32| -> [f32; 2] {
        let lo = f16_bits_to_f32((u & 0xFFFF) as u16);
        let hi = f16_bits_to_f32((u >> 16) as u16);
        [hi, lo]
    };
    let mut colors = [[0.0f32; 4]; 8];
    for i in 0..8 {
        let rg = unpack_pair(packed_colors[i][0]);
        let ba = unpack_pair(packed_colors[i][1]);
        colors[i] = [rg[0] * ba[1], rg[1] * ba[1], ba[0] * ba[1], ba[1]];
    }
    let o01 = unpack_pair(packed_offsets[0]);
    let o23 = unpack_pair(packed_offsets[1]);
    let o45 = unpack_pair(packed_offsets[2]);
    let o67 = unpack_pair(packed_offsets[3]);
    let offsets = [o01[0], o01[1], o23[0], o23[1], o45[0], o45[1], o67[0], o67[1]];

    let mut last_index: i32 = 7;
    for (i, &off) in offsets.iter().enumerate() {
        if is_triangle_shader {
            if off >= 1.0 {
                last_index = i as i32;
                break;
            }
        } else if off > 1.0 {
            last_index = i as i32 - 1;
            break;
        }
    }

    let v1 = [dir[2] - dir[0], dir[3] - dir[1]];
    let v2 = [raw_pos[0] - dir[0], raw_pos[1] - dir[1]];
    let len = (v1[0] * v1[0] + v1[1] * v1[1]).sqrt();
    let unit = [v1[0] / len, v1[1] / len];
    let coord_offset = (unit[0] * v2[0] + unit[1] * v2[1]) / len;

    let mut color = [0.0f32; 4];
    for i in 0..last_index {
        let idx = i as usize;
        let curr = offsets[idx];
        let next = offsets[idx + 1];
        if coord_offset <= offsets[0] {
            color = colors[0];
        }
        if curr <= coord_offset && coord_offset <= next {
            let t = ((coord_offset - curr) / (next - curr)).clamp(0.0, 1.0);
            let factor = t * t * (3.0 - 2.0 * t);
            for ch in 0..4 {
                color[ch] = colors[idx][ch] + (colors[idx + 1][ch] - colors[idx][ch]) * factor;
            }
        }
        if coord_offset >= offsets[last_index as usize] {
            color = colors[last_index as usize];
        }
    }

    let noise_granularity = 0.3f32 / 255.0;
    let dot_val = raw_pos[0] * 12.9898 + raw_pos[1] * 78.233;
    let s = dot_val.sin() * 43_758.547_f32;
    let rnd = s - s.floor();
    let dither = -noise_granularity + (noise_granularity - (-noise_granularity)) * rnd;
    for ch in &mut color {
        *ch += dither;
    }
    color
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Level 2 differential stateless PBT: evaluates the real WGSL `gradient_fs_main` shaders
    /// of both `triangle/gradient.wgsl` and `quad/gradient.wgsl` across randomized 2..=8 stop
    /// linear gradients against an independent naive reference model, while requiring zero
    /// forbidden WebGL2 / ARM Mali GLSL ES 3.00 array or fragment matrix constructors.
    #[test]
    fn pbt_triangle_and_quad_gradient_shaders_match_naive_8_stop_reference_and_are_mali_safe(
        stop_count in 2usize..=8,
        raw_offsets in prop::collection::vec(0.0f32..=1.0, 8),
        rgba_stops in prop::collection::vec([0.0f32..=1.0, 0.0f32..=1.0, 0.0f32..=1.0, 0.0f32..=1.0], 8),
        px in 0.0f32..400.0,
        py in 0.0f32..400.0,
        dx in 10.0f32..300.0,
        dy in 10.0f32..300.0,
    ) {
        let tri_src = load_concatenated_wgsl(&[
            "patches/iced_wgpu/src/shader/triangle.wgsl",
            "patches/iced_wgpu/src/shader/triangle/gradient.wgsl",
            "patches/iced_wgpu/src/shader/color.wgsl",
            "patches/iced_wgpu/src/shader/color/linear_rgb.wgsl",
        ]);
        let quad_src = load_concatenated_wgsl(&[
            "patches/iced_wgpu/src/shader/quad.wgsl",
            "patches/iced_wgpu/src/shader/vertex.wgsl",
            "patches/iced_wgpu/src/shader/quad/gradient.wgsl",
            "patches/iced_wgpu/src/shader/color.wgsl",
            "patches/iced_wgpu/src/shader/color/linear_rgb.wgsl",
        ]);

        let tri_mod = parse_and_check_webgl2_mali_glsl("iced_wgpu::triangle::gradient", &tri_src)
            .expect("triangle::gradient must be WebGL2 Mali GLSL ES 3.00 safe");
        let quad_mod = parse_and_check_webgl2_mali_glsl("iced_wgpu::quad::gradient", &quad_src)
            .expect("quad::gradient must be WebGL2 Mali GLSL ES 3.00 safe");

        let mut sorted = raw_offsets[..stop_count].to_vec();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
        // Ensure strictly increasing f16 stop offsets so smoothstep(e0, e1, x) never divides by 0.
        for i in 1..stop_count {
            if f32_to_f16_bits(sorted[i]) <= f32_to_f16_bits(sorted[i - 1]) {
                sorted[i] = (sorted[i - 1] + 0.02).min(1.0);
            }
        }
        sorted.dedup_by(|a, b| f32_to_f16_bits(*a) == f32_to_f16_bits(*b));
        if sorted.len() < 2 {
            sorted = vec![0.0, 1.0];
        }
        let active_count = sorted.len();

        let mut packed_colors = [[0u32; 2]; 8];
        let mut stop_offsets = [2.0f32; 8];
        for i in 0..active_count {
            let c = rgba_stops[i];
            packed_colors[i] = [pack_f16_pair(c[0], c[1]), pack_f16_pair(c[2], c[3])];
            stop_offsets[i] = sorted[i];
        }
        let packed_offsets = [
            pack_f16_pair(stop_offsets[0], stop_offsets[1]),
            pack_f16_pair(stop_offsets[2], stop_offsets[3]),
            pack_f16_pair(stop_offsets[4], stop_offsets[5]),
            pack_f16_pair(stop_offsets[6], stop_offsets[7]),
        ];
        let dir = [20.0, 30.0, 20.0 + dx, 30.0 + dy];

        let vec4_u32 = |a: [u32; 4]| Val::Vec(a.into_iter().map(Val::U32).collect());
        let vec4_f32 = |a: [f32; 4]| Val::Vec(a.into_iter().map(Val::F32).collect());
        let colors_1 = vec4_u32([
            packed_colors[0][0],
            packed_colors[0][1],
            packed_colors[1][0],
            packed_colors[1][1],
        ]);
        let colors_2 = vec4_u32([
            packed_colors[2][0],
            packed_colors[2][1],
            packed_colors[3][0],
            packed_colors[3][1],
        ]);
        let colors_3 = vec4_u32([
            packed_colors[4][0],
            packed_colors[4][1],
            packed_colors[5][0],
            packed_colors[5][1],
        ]);
        let colors_4 = vec4_u32([
            packed_colors[6][0],
            packed_colors[6][1],
            packed_colors[7][0],
            packed_colors[7][1],
        ]);
        let offsets_val = vec4_u32(packed_offsets);

        // 1. Triangle gradient fragment entry point
        let tri_input = Val::Struct(vec![
            vec4_f32([px, py, 0.0, 1.0]),
            Val::Vec(vec![Val::F32(px), Val::F32(py)]),
            colors_1.clone(),
            colors_2.clone(),
            colors_3.clone(),
            colors_4.clone(),
            offsets_val.clone(),
            vec4_f32(dir),
        ]);
        let tri_got = NagaEval::new(&tri_mod)
            .call_entry_point("gradient_fs_main", vec![tri_input])
            .as_vec_f32();
        let tri_expected = naive_gradient_color([px, py], dir, packed_colors, packed_offsets, true);
        for ch in 0..4 {
            prop_assert!(
                (tri_got[ch] - tri_expected[ch]).abs() <= 1e-5,
                "triangle gradient mismatch ch {ch}: got {:?}, expected {:?}",
                tri_got,
                tri_expected
            );
        }

        // 2. Quad gradient fragment entry point (inside large unrounded unbordered quad)
        let quad_input = Val::Struct(vec![
            vec4_f32([px, py, 0.0, 1.0]),
            colors_1,
            colors_2,
            colors_3,
            colors_4,
            offsets_val,
            vec4_f32(dir),
            vec4_f32([-100.0, -100.0, 1000.0, 1000.0]),
            vec4_f32([0.0, 0.0, 0.0, 0.0]),
            vec4_f32([0.0, 0.0, 0.0, 0.0]),
            Val::F32(0.0),
        ]);
        let quad_got = NagaEval::new(&quad_mod)
            .call_entry_point("gradient_fs_main", vec![quad_input])
            .as_vec_f32();
        let quad_expected = naive_gradient_color([px, py], dir, packed_colors, packed_offsets, false);
        for ch in 0..4 {
            prop_assert!(
                (quad_got[ch] - quad_expected[ch]).abs() <= 1e-5,
                "quad gradient mismatch ch {ch}: got {:?}, expected {:?}",
                quad_got,
                quad_expected
            );
        }
    }

    /// Level 2 differential stateless PBT: evaluates `blit.wgsl`, `image.wgsl`, and `document.wgsl`
    /// vertex entry points across all 6 quad vertex indices and randomized transforms against
    /// independent geometric reference equations, while enforcing Mali GLSL ES 3.00 safety.
    #[test]
    fn pbt_blit_image_and_document_vertex_shaders_match_naive_geometry_and_are_mali_safe(
        vid in 0u32..6u32,
        rx in 0.2f32..1.0,
        ry in 0.2f32..1.0,
        tx in 10.0f32..200.0,
        ty in 10.0f32..200.0,
        tw in 20.0f32..160.0,
        th in 20.0f32..160.0,
        rot in -3.0f32..3.0,
    ) {
        // 1. blit.wgsl
        let blit_src = load_concatenated_wgsl(&["patches/iced_wgpu/src/shader/blit.wgsl"]);
        let blit_mod = parse_and_check_webgl2_mali_glsl("iced_wgpu::blit", &blit_src)
            .expect("blit.wgsl must be WebGL2 Mali GLSL ES 3.00 safe");
        let mut blit_eval = NagaEval::new(&blit_mod);
        blit_eval.globals.insert(
            "u_ratio".to_string(),
            Val::Vec(vec![Val::F32(rx), Val::F32(ry), Val::F32(0.0), Val::F32(0.0)]),
        );
        let blit_out = blit_eval.call_entry_point("vs_main", vec![Val::Struct(vec![Val::U32(vid)])]);
        let blit_fields = blit_out.as_struct();
        let expected_blit_uv = match vid {
            0 | 3 => [0.0f32, 0.0],
            1 => [1.0, 0.0],
            2 | 5 => [1.0, 1.0],
            4 => [0.0, 1.0],
            _ => unreachable!(),
        };
        let got_blit_pos = blit_fields[0].as_vec_f32();
        let got_blit_uv = blit_fields[1].as_vec_f32();
        prop_assert!((got_blit_uv[0] - expected_blit_uv[0] * rx).abs() <= 1e-6);
        prop_assert!((got_blit_uv[1] - expected_blit_uv[1] * ry).abs() <= 1e-6);
        prop_assert!((got_blit_pos[0] - (expected_blit_uv[0] * 2.0 - 1.0)).abs() <= 1e-6);
        prop_assert!((got_blit_pos[1] - (expected_blit_uv[1] * -2.0 + 1.0)).abs() <= 1e-6);

        // 2. image.wgsl
        let img_src = load_concatenated_wgsl(&[
            "patches/iced_wgpu/src/shader/vertex.wgsl",
            "patches/iced_wgpu/src/shader/image.wgsl",
        ]);
        let img_mod = parse_and_check_webgl2_mali_glsl("iced_wgpu::image", &img_src)
            .expect("image.wgsl must be WebGL2 Mali GLSL ES 3.00 safe");
        let mut img_eval = NagaEval::new(&img_mod);
        let identity_mat = Val::Vec(vec![
            Val::Vec(vec![Val::F32(1.0), Val::F32(0.0), Val::F32(0.0), Val::F32(0.0)]),
            Val::Vec(vec![Val::F32(0.0), Val::F32(1.0), Val::F32(0.0), Val::F32(0.0)]),
            Val::Vec(vec![Val::F32(0.0), Val::F32(0.0), Val::F32(1.0), Val::F32(0.0)]),
            Val::Vec(vec![Val::F32(0.0), Val::F32(0.0), Val::F32(0.0), Val::F32(1.0)]),
        ]);
        img_eval.globals.insert(
            "globals".to_string(),
            Val::Struct(vec![identity_mat, Val::F32(1.0)]),
        );
        let center = [tx + tw * 0.5, ty + th * 0.5];
        let clip = [0.0f32, 0.0, 1000.0, 1000.0];
        let img_in = Val::Struct(vec![
            Val::U32(vid),
            Val::Vec(vec![Val::F32(center[0]), Val::F32(center[1])]),
            Val::Vec(clip.into_iter().map(Val::F32).collect()),
            Val::Vec(vec![Val::F32(0.0); 4]),
            Val::Vec(vec![Val::F32(tx), Val::F32(ty), Val::F32(tw), Val::F32(th)]),
            Val::F32(rot),
            Val::F32(1.0),
            Val::Vec(vec![Val::F32(0.1), Val::F32(0.2)]),
            Val::Vec(vec![Val::F32(0.5), Val::F32(0.5)]),
            Val::I32(0),
            Val::U32(0),
        ]);
        let img_out = img_eval.call_entry_point("vs_main", vec![img_in]);
        let got_img_pos = img_out.as_struct()[0].as_vec_f32();

        let raw_corners = [
            [tx, ty],
            [tx + tw, ty],
            [tx, ty + th],
            [tx + tw, ty + th],
        ];
        let (cr, sr) = ((-rot).cos(), (-rot).sin());
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for c in raw_corners {
            let dx_c = c[0] - center[0];
            let dy_c = c[1] - center[1];
            let rx_c = dx_c * cr - dy_c * sr + center[0];
            let ry_c = dx_c * sr + dy_c * cr + center[1];
            min_x = min_x.min(rx_c);
            min_y = min_y.min(ry_c);
            max_x = max_x.max(rx_c);
            max_y = max_y.max(ry_c);
        }
        let cmin_x = min_x.max(0.0);
        let cmin_y = min_y.max(0.0);
        let cmax_x = max_x.min(1000.0);
        let cmax_y = max_y.min(1000.0);
        let v_corner = [
            if ((1 + vid) % 6) < 3 { 1.0f32 } else { 0.0 },
            if ((2 + vid) % 6) < 3 { 1.0f32 } else { 0.0 },
        ];
        let exp_vx = cmin_x + v_corner[0] * (cmax_x - cmin_x).max(0.0);
        let exp_vy = cmin_y + v_corner[1] * (cmax_y - cmin_y).max(0.0);
        prop_assert!((got_img_pos[0] - exp_vx).abs() <= 1e-4);
        prop_assert!((got_img_pos[1] - exp_vy).abs() <= 1e-4);

        // 3. document.wgsl
        let doc_src = load_concatenated_wgsl(&["crates/folio-ui/src/document.wgsl"]);
        let doc_mod = parse_and_check_webgl2_mali_glsl("folio_ui::document", &doc_src)
            .expect("document.wgsl must be WebGL2 Mali GLSL ES 3.00 safe");
        let mut doc_eval = NagaEval::new(&doc_mod);
        doc_eval.globals.insert(
            "u".to_string(),
            Val::Struct(vec![
                Val::Vec(vec![Val::F32(800.0), Val::F32(600.0)]),
                Val::U32(0),
                Val::U32(0),
            ]),
        );
        let doc_in = Val::Struct(vec![
            Val::U32(vid),
            Val::Vec(vec![Val::F32(tx), Val::F32(ty), Val::F32(tw), Val::F32(th)]),
            Val::Vec(vec![Val::F32(0.0), Val::F32(0.0), Val::F32(1.0), Val::F32(1.0)]),
            Val::Vec(vec![Val::F32(0.2), Val::F32(0.3), Val::F32(0.4), Val::F32(1.0)]),
            Val::Vec(vec![Val::F32(1.0); 4]),
            Val::U32(0),
        ]);
        let doc_out = doc_eval.call_entry_point("vs_main", vec![doc_in]);
        let got_doc_clip = doc_out.as_struct()[0].as_vec_f32();
        let got_doc_uv = doc_out.as_struct()[1].as_vec_f32();
        let exp_doc_corner = match vid {
            0 => [0.0f32, 0.0],
            1 | 3 => [1.0, 0.0],
            2 | 5 => [0.0, 1.0],
            4 => [1.0, 1.0],
            _ => unreachable!(),
        };
        let exp_px = [tx + exp_doc_corner[0] * tw, ty + exp_doc_corner[1] * th];
        prop_assert!((got_doc_uv[0] - exp_doc_corner[0]).abs() <= 1e-6);
        prop_assert!((got_doc_uv[1] - exp_doc_corner[1]).abs() <= 1e-6);
        prop_assert!((got_doc_clip[0] - ((exp_px[0] / 800.0) * 2.0 - 1.0)).abs() <= 1e-6);
        prop_assert!((got_doc_clip[1] - (1.0 - (exp_px[1] / 600.0) * 2.0)).abs() <= 1e-6);
    }
}
