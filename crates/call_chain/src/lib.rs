#![deny(clippy::redundant_clone)]
#![deny(clippy::pedantic)]
#![deny(clippy::nursery)]
#![deny(clippy::perf)]
#![allow(clippy::missing_errors_doc)]
#![allow(clippy::too_many_lines)]
use std::cmp::{self, max, min};

use ast::range::{AstInRange, GetRange, add_ranges};
use ast::types::{
    AstAnnotated, AstAnnotatedParameter, AstAnnotatedParameterKind, AstBaseExpression, AstBlock,
    AstBlockEntry, AstBlockVariable, AstClassBlock, AstConstructorHeader, AstDoWhile,
    AstExpression, AstExpressionIdentifier, AstExpressionKind, AstExpressionOperator,
    AstExpressionOrAnnotated, AstExpressionOrDefault, AstExtends, AstFile, AstForContent, AstIf,
    AstIfContent, AstImportUnit, AstInterfaceConstant, AstInterfaceMethod, AstJType,
    AstJTypeExpression, AstJTypeKind, AstLambdaRhs, AstMethodHeader, AstMethodParameter,
    AstMethodParameters, AstNewClass, AstNewRhs, AstPoint, AstRange, AstRecordEntries,
    AstRecordEntry, AstSuperClass, AstSwitchCaseArrowContent, AstThing, AstThrowsDeclaration,
    AstTopLevel, AstTypeParameter, AstTypeParameters, AstValueNuget, AstValues,
    AstValuesWithAnnotated, AstWhile, AstWhileContent,
};
use dto::JType;
use dto_extra::ast_jtype_ref_to_jtype;
use my_string::NuVec;

#[derive(Debug, PartialEq, Clone)]
pub enum CallItem {
    MethodCall {
        name: NuVec,
        range: AstRange,
        args: Vec<Vec<Self>>,
    },
    FieldAccess {
        name: NuVec,
        range: AstRange,
    },
    Variable {
        name: NuVec,
        range: AstRange,
    },
    This {
        range: AstRange,
    },
    Class {
        name: NuVec,
        range: AstRange,
    },
    ClassGeneric {
        name: NuVec,
        range: AstRange,
        args: Vec<JType>,
    },
    ClassOrVariable {
        name: NuVec,
        range: AstRange,
    },
    ArgumentList {
        prev: Vec<Self>,
        active_param: Option<usize>,
        filled_params: Vec<Vec<Self>>,
        range: AstRange,
    },
    ArrayAccess {
        range: AstRange,
    },
    Lambda {
        range: AstRange,
    },
}

impl CallItem {
    #[must_use]
    pub const fn get_range(&self) -> &AstRange {
        match self {
            Self::MethodCall { range, .. }
            | Self::FieldAccess { range, .. }
            | Self::Variable { range, .. }
            | Self::This { range }
            | Self::Class { range, .. }
            | Self::ClassGeneric { range, .. }
            | Self::ClassOrVariable { range, .. }
            | Self::ArrayAccess { range }
            | Self::Lambda { range }
            | Self::ArgumentList {
                prev: _,
                active_param: _,
                filled_params: _,
                range,
            } => range,
        }
    }
}

#[allow(unused)]
#[derive(Debug, PartialEq, Clone)]
struct Argument {
    range: Option<AstRange>,
    value: Vec<CallItem>,
}

/// Provides data abuilt the current variable before the cursor
/// ``` java
/// Long other = 1l;
/// other.
///       ^
/// ```
/// Then it would return info about the variable other
#[must_use]
pub fn get_call_chain(ast: &AstFile, point: &AstPoint) -> Vec<CallItem> {
    let mut out = vec![];
    for t in &ast.top {
        match t {
            AstTopLevel::Module(_) | AstTopLevel::Package(_) => (),
            AstTopLevel::Import(ast_import) => {
                if ast_import.range.is_in_range(point) {
                    match &ast_import.unit {
                        AstImportUnit::Class(ast_identifier)
                        | AstImportUnit::StaticClass(ast_identifier) => {
                            let Some((_, name)) = ast_identifier.value.rsplit_once_byte(b'.')
                            else {
                                continue;
                            };
                            out.push(CallItem::Class {
                                name,
                                range: ast_identifier.range,
                            });
                        }
                        AstImportUnit::StaticClassMethod(class, method) => {
                            let Some((_, name)) = class.value.rsplit_once_byte(b'.') else {
                                continue;
                            };
                            out.push(CallItem::Class {
                                name,
                                range: class.range,
                            });
                            out.push(CallItem::MethodCall {
                                name: method.value.clone(),
                                range: method.range,
                                args: vec![],
                            });
                        }
                        AstImportUnit::Prefix(_) | AstImportUnit::StaticPrefix(_) => (),
                    }
                }
            }
            AstTopLevel::Method(m) => {
                if let Some(block) = &m.block
                    && block.range.is_in_range(point)
                {
                    cc_block(block, point, &mut out);
                } else {
                    cc_method_header(&m.header, point, &mut out);
                }
            }
            AstTopLevel::Thing(thing) => cc_thing(thing, point, &mut out),
        }
    }
    out
}

fn cc_thing(thing: &AstThing, point: &AstPoint, out: &mut Vec<CallItem>) {
    match &thing {
        AstThing::Class(ast_class) => {
            if !ast_class.range.is_in_range(point) {
                return;
            }
            if (&ast_class.annotated[..]).is_in_range(point) {
                cc_annotated(&ast_class.annotated, point, out);
            }
            ast_class
                .implements
                .iter()
                .filter(|i| i.range.is_in_range(point))
                .for_each(|i| cc_jtype(i, out));
            ast_class
                .permits
                .iter()
                .filter(|i| i.range.is_in_range(point))
                .for_each(|i| cc_jtype(i, out));
            ast_class
                .superclass
                .iter()
                .filter(|i| i.is_in_range(point))
                .for_each(|i| cc_superclass(i, out));
            if let Some(type_parameters) = &ast_class.type_parameters {
                cc_type_parameters(type_parameters, point, out);
            }
            cc_class_block(&ast_class.block, point, out);
        }
        AstThing::Record(ast_record) => {
            if !ast_record.range.is_in_range(point) {
                return;
            }
            if (&ast_record.annotated[..]).is_in_range(point) {
                cc_annotated(&ast_record.annotated, point, out);
            }
            ast_record
                .implements
                .iter()
                .filter(|i| i.range.is_in_range(point))
                .for_each(|i| cc_jtype(i, out));
            ast_record
                .superclass
                .iter()
                .filter(|i| i.is_in_range(point))
                .for_each(|i| cc_superclass(i, out));
            if let Some(type_parameters) = &ast_record.type_parameters {
                cc_type_parameters(type_parameters, point, out);
            }
            cc_record_entries(&ast_record.record_entries, point, out);
            cc_class_block(&ast_record.block, point, out);
        }
        AstThing::Interface(ast_interface) => {
            if !ast_interface.range.is_in_range(point) {
                return;
            }
            cc_annotated(&ast_interface.annotated, point, out);
            if let Some(type_parameters) = &ast_interface.type_parameters {
                cc_type_parameters(type_parameters, point, out);
            }

            if let Some(extends) = &ast_interface.extends {
                cc_extends(extends, point, out);
            }
            for constant in &ast_interface.constants {
                cc_interface_constant(constant, point, out);
            }

            for method in &ast_interface.methods {
                cc_interface_method(method, point, out);
            }
            ast_interface
                .default_methods
                .iter()
                .filter(|i| i.block.range.is_in_range(point))
                .for_each(|i| {
                    cc_block(&i.block, point, out);
                });

            ast_interface
                .inner
                .iter()
                .for_each(|i| cc_thing(i, point, out));

            ast_interface
                .permits
                .iter()
                .filter(|i| i.range.is_in_range(point))
                .for_each(|i| cc_jtype(i, out));
        }
        AstThing::Enumeration(ast_enumeration) => {
            if !ast_enumeration.range.is_in_range(point) {
                return;
            }
            if (&ast_enumeration.annotated[..]).is_in_range(point) {
                cc_annotated(&ast_enumeration.annotated, point, out);
            }
            ast_enumeration
                .implements
                .iter()
                .filter(|i| i.range.is_in_range(point))
                .for_each(|i| cc_jtype(i, out));
            ast_enumeration
                .permits
                .iter()
                .filter(|i| i.range.is_in_range(point))
                .for_each(|i| cc_jtype(i, out));
            ast_enumeration
                .variables
                .iter()
                .filter(|i| i.range.is_in_range(point))
                .for_each(|i| {
                    cc_jtype(&i.jtype, out);
                    if let Some(expr) = &i.expression {
                        cc_expr(expr, point, false, out);
                    }
                });
            ast_enumeration
                .methods
                .iter()
                .filter(|i| i.range.is_in_range(point))
                .for_each(|i| {
                    if let Some(block) = &i.block
                        && block.range.is_in_range(point)
                    {
                        cc_block(block, point, out);
                    } else {
                        cc_method_header(&i.header, point, out);
                    }
                });
            ast_enumeration
                .constructors
                .iter()
                .filter(|i| i.range.is_in_range(point))
                .for_each(|i| {
                    if i.block.range.is_in_range(point) {
                        cc_block(&i.block, point, out);
                    } else {
                        cc_annotated(&i.header.annotated, point, out);
                    }
                });
            ast_enumeration
                .static_blocks
                .iter()
                .filter(|i| i.range.is_in_range(point))
                .for_each(|i| cc_block(&i.block, point, out));
            ast_enumeration
                .blocks
                .iter()
                .filter(|i| i.range.is_in_range(point))
                .for_each(|i| cc_block(i, point, out));
            ast_enumeration
                .inner
                .iter()
                .filter(|i| i.is_in_range(point))
                .for_each(|i| cc_thing(i, point, out));
        }
        AstThing::Annotation(_) => (),
    }
}

fn cc_interface_method(method: &AstInterfaceMethod, point: &AstPoint, out: &mut Vec<CallItem>) {
    if !method.range.is_in_range(point) {
        return;
    }
    cc_method_header(&method.header, point, out);
}
fn cc_method_header(method_header: &AstMethodHeader, point: &AstPoint, out: &mut Vec<CallItem>) {
    if !method_header.range.is_in_range(point) {
        return;
    }
    if method_header.jtype.range.is_in_range(point) {
        cc_jtype(&method_header.jtype, out);
    }
    cc_method_parameters(&method_header.parameters, point, out);
    if let Some(t) = &method_header.throws {
        cc_throws(t, point, out);
    }
    if let Some(tp) = &method_header.type_parameters {
        cc_type_parameters(tp, point, out);
    }
    cc_annotated(&method_header.annotated, point, out);
}
fn cc_constructor_header(
    constructor_header: &AstConstructorHeader,
    point: &AstPoint,
    out: &mut Vec<CallItem>,
) {
    if !constructor_header.range.is_in_range(point) {
        return;
    }
    cc_method_parameters(&constructor_header.parameters, point, out);
    if let Some(t) = &constructor_header.throws {
        cc_throws(t, point, out);
    }
    if let Some(tp) = &constructor_header.type_parameters {
        cc_type_parameters(tp, point, out);
    }
    cc_annotated(&constructor_header.annotated, point, out);
}

fn cc_throws(throws: &AstThrowsDeclaration, point: &AstPoint, out: &mut Vec<CallItem>) {
    if !throws.range.is_in_range(point) {
        return;
    }
    for j in &throws.parameters {
        cc_jtype(j, out);
    }
}

fn cc_method_parameters(
    parameters: &AstMethodParameters,
    point: &AstPoint,
    out: &mut Vec<CallItem>,
) {
    if !parameters.range.is_in_range(point) {
        return;
    }
    for p in &parameters.parameters {
        cc_method_parameter(p, point, out);
    }
}
fn cc_method_parameter(parameter: &AstMethodParameter, point: &AstPoint, out: &mut Vec<CallItem>) {
    if !parameter.range.is_in_range(point) {
        return;
    }
    cc_annotated(&parameter.annotated, point, out);
    cc_jtype(&parameter.jtype, out);
}

fn cc_interface_constant(
    constant: &AstInterfaceConstant,
    point: &AstPoint,
    out: &mut Vec<CallItem>,
) {
    if !constant.range.is_in_range(point) {
        return;
    }

    cc_annotated(&constant.annotated, point, out);
    cc_jtype(&constant.jtype, out);
    if let Some(exp) = &constant.expression {
        cc_expr(exp, point, false, out);
    }
}

fn cc_extends(extends: &AstExtends, point: &AstPoint, out: &mut Vec<CallItem>) {
    if !extends.range.is_in_range(point) {
        return;
    }

    for p in &extends.parameters {
        cc_jtype(p, out);
    }
}

fn cc_record_entries(record_entries: &AstRecordEntries, point: &AstPoint, out: &mut Vec<CallItem>) {
    if !record_entries.range.is_in_range(point) {
        return;
    }

    for r in &record_entries.entries {
        cc_record_entry(r, point, out);
    }
}

fn cc_record_entry(record_entry: &AstRecordEntry, point: &AstPoint, out: &mut Vec<CallItem>) {
    if !record_entry.range.is_in_range(point) {
        return;
    }

    cc_annotated(&record_entry.annotated, point, out);
    cc_jtype(&record_entry.jtype, out);
}

fn cc_type_parameters(
    type_parameters: &AstTypeParameters,
    point: &AstPoint,
    out: &mut Vec<CallItem>,
) {
    if !type_parameters.range.is_in_range(point) {
        return;
    }

    for t in &type_parameters.parameters {
        cc_type_parameter(t, point, out);
    }
}

fn cc_type_parameter(type_parameter: &AstTypeParameter, point: &AstPoint, out: &mut Vec<CallItem>) {
    if !type_parameter.range.is_in_range(point) {
        return;
    }

    cc_annotated(&type_parameter.annotated, point, out);
    if let Some(sup) = &type_parameter.supperclass {
        for s in sup {
            cc_superclass(s, out);
        }
    }
}

fn cc_superclass(i: &AstSuperClass, out: &mut Vec<CallItem>) {
    match i {
        AstSuperClass::None => (),
        AstSuperClass::Name(ast_identifier) => {
            out.push(CallItem::Class {
                name: ast_identifier.value.clone(),
                range: ast_identifier.range,
            });
        }
        AstSuperClass::JType(j) => cc_jtype(j, out),
    }
}

fn cc_class_block(block: &AstClassBlock, point: &AstPoint, out: &mut Vec<CallItem>) {
    block
        .variables
        .iter()
        .filter(|i| i.range.is_in_range(point))
        .for_each(|i| {
            if let Some(expr) = &i.expression {
                cc_expr(expr, point, false, out);
            }
        });
    block
        .methods
        .iter()
        .filter(|i| i.range.is_in_range(point))
        .for_each(|i| {
            if let Some(block) = &i.block
                && block.range.is_in_range(point)
            {
                cc_block(block, point, out);
            } else {
                cc_method_header(&i.header, point, out);
            }
        });
    block
        .constructors
        .iter()
        .filter(|i| i.range.is_in_range(point))
        .for_each(|i| {
            if i.block.range.is_in_range(point) {
                cc_block(&i.block, point, out);
            } else {
                cc_constructor_header(&i.header, point, out);
            }
        });

    block.blocks.iter().for_each(|i| cc_block(i, point, out));
    block
        .static_blocks
        .iter()
        .for_each(|i| cc_block(&i.block, point, out));
    block.inner.iter().for_each(|i| cc_thing(i, point, out));
}

fn cc_annotated(annotated: &[AstAnnotated], point: &AstPoint, out: &mut Vec<CallItem>) {
    if let Some(a) = annotated.iter().find(|i| i.range.is_in_range(point)) {
        cc_annotated_single(a, point, out);
    }
}
fn cc_annotated_single(annotated: &AstAnnotated, point: &AstPoint, out: &mut Vec<CallItem>) {
    match &annotated.parameters {
        AstAnnotatedParameterKind::None => (),
        AstAnnotatedParameterKind::Parameter(ast_annotated_parameters) => {
            cc_annotated_parameter(ast_annotated_parameters, point, out);
        }
        AstAnnotatedParameterKind::Array(ast_values) => {
            cc_array_with_annotated(ast_values, point, out);
        }
    }
}

fn cc_annotated_parameter(
    parameters: &[AstAnnotatedParameter],
    point: &AstPoint,
    out: &mut Vec<CallItem>,
) {
    let param = parameters
        .iter()
        .min_by_key(|annotated_parameter| dist(*point, annotated_parameter.get_range()));

    if let Some(p) = param {
        match p {
            AstAnnotatedParameter::Expression(ast_expression) => {
                cc_expr(ast_expression, point, false, out);
            }
            AstAnnotatedParameter::NamedExpression {
                range: _,
                name: _,
                expression,
            } => {
                cc_expr(expression, point, false, out);
            }
            AstAnnotatedParameter::Annotated(annotated)
            | AstAnnotatedParameter::NamedAnnotated { annotated, .. } => {
                cc_annotated_single(annotated, point, out);
            }
            AstAnnotatedParameter::NamedArray {
                range: _,
                name: _,
                values,
            } => {
                cc_array_with_annotated(values, point, out);
            }
        }
    }
}

#[must_use]
pub fn validate(call_chain: &[CallItem], point: &AstPoint) -> (usize, Vec<CallItem>) {
    let item = call_chain
        .iter()
        .enumerate()
        .find(|(_n, ci)| match ci {
            CallItem::MethodCall { range, .. }
            | CallItem::FieldAccess { range, .. }
            | CallItem::Variable { range, .. }
            | CallItem::This { range }
            | CallItem::ClassOrVariable { range, .. }
            | CallItem::ArrayAccess { range }
            | CallItem::ClassGeneric { range, .. }
            | CallItem::Lambda { range, .. }
            | CallItem::Class { range, .. } => range.is_in_range(point),
            CallItem::ArgumentList {
                prev,
                range,
                filled_params: _,
                active_param: _,
            } => {
                if range.is_in_range(point) {
                    return true;
                }
                let mut prevs = None;
                for p in prev {
                    match prevs {
                        None => {
                            prevs = Some(*p.get_range());
                        }
                        Some(pr) => prevs = Some(add_ranges(pr, *p.get_range())),
                    }
                }
                if let Some(r) = prevs
                    && r.is_in_range(point)
                {
                    return true;
                }
                false
            }
        })
        .map_or_default(|i| i.0);

    let relevant = &call_chain[0..cmp::min(item + 1, call_chain.len())];
    (item, relevant.to_vec())
}

fn cc_block(block: &AstBlock, point: &AstPoint, out: &mut Vec<CallItem>) {
    if !block.range.is_in_range(point) {
        return;
    }

    if let Some(entry) = block
        .entries
        .iter()
        .min_by_key(|expression| dist_block_entry(point, expression))
    {
        cc_block_entry(entry, point, out);
    }
}

fn dist_block_entry(point: &AstPoint, entry: &AstBlockEntry) -> usize {
    dist(*point, entry.get_range())
}

fn cc_block_entry(entry: &AstBlockEntry, point: &AstPoint, out: &mut Vec<CallItem>) {
    match entry {
        AstBlockEntry::Return(ast_block_return) => {
            if let Some(ref expression) = ast_block_return.expression {
                cc_expr(expression, point, false, out);
            }
        }
        AstBlockEntry::Yield(ast_block_yield) => {
            if let Some(ref expression) = ast_block_yield.expression {
                cc_expr(expression, point, false, out);
            }
        }
        AstBlockEntry::Variable(ast_block_variable) => {
            for v in ast_block_variable {
                cc_block_variable(v, point, out);
            }
        }
        AstBlockEntry::Expression(ast_block_expression) => {
            cc_expr(&ast_block_expression.value, point, false, out);
        }
        AstBlockEntry::If(ast_if) => cc_if(ast_if, point, out),
        AstBlockEntry::While(AstWhile {
            control, content, ..
        })
        | AstBlockEntry::DoWhile(AstDoWhile {
            control, content, ..
        }) => {
            if control.get_range().is_in_range(point) {
                return cc_expr(control, point, false, out);
            }
            cc_while_content(content, point, out);
        }
        AstBlockEntry::For(ast_for) => {
            for e in &ast_for.vars {
                cc_block_entry(e, point, out);
            }
            for e in &ast_for.check {
                cc_block_entry(e, point, out);
            }
            for e in &ast_for.changes {
                cc_block_entry(e, point, out);
            }
            if (&ast_for.content).is_in_range(point) {
                cc_for_content(&ast_for.content, point, out);
            }
        }
        AstBlockEntry::ForEnhanced(ast_for_enhanced) => {
            for v in &ast_for_enhanced.var {
                if !v.range.is_in_range(point) {
                    continue;
                }
                cc_block_variable(v, point, out);
            }
            if ast_for_enhanced.rhs.is_in_range(point) {
                cc_expr(&ast_for_enhanced.rhs, point, false, out);
            }
            if (&ast_for_enhanced.content).is_in_range(point) {
                cc_for_content(&ast_for_enhanced.content, point, out);
            }
        }
        AstBlockEntry::Break(_ast_block_break) => (),
        AstBlockEntry::Continue(_ast_block_continue) => (),
        AstBlockEntry::Switch(ast_switch) => {
            cc_expr(&ast_switch.check, point, false, out);
            if ast_switch.block.range.is_in_range(point) {
                cc_block(&ast_switch.block, point, out);
            }
        }
        AstBlockEntry::SwitchCase(ast_switch_case) => {
            for ex in &ast_switch_case.expressions {
                if let AstExpressionOrDefault::Expression(ex) = ex {
                    cc_expr(ex, point, false, out);
                }
            }
        }
        AstBlockEntry::SwitchDefault(_ast_switch_default) => (),
        AstBlockEntry::TryCatch(ast_try_catch) => {
            if let Some(res) = &ast_try_catch.resources_block {
                cc_block(res, point, out);
            }

            cc_block(&ast_try_catch.block, point, out);

            if let Some(case) = &ast_try_catch
                .cases
                .iter()
                .find(|i| i.range.is_in_range(point))
            {
                cc_block(&case.block, point, out);
            }

            if let Some(res) = &ast_try_catch.finally_block {
                cc_block(res, point, out);
            }
        }
        AstBlockEntry::Throw(ast_throw) => cc_expr(&ast_throw.expression, point, false, out),
        AstBlockEntry::SynchronizedBlock(ast_synchronized_block) => {
            cc_expr(&ast_synchronized_block.expression, point, false, out);
            cc_block(&ast_synchronized_block.block, point, out);
        }
        AstBlockEntry::SwitchCaseArrowValues(ast_switch_case_arrow) => {
            cc_switch_case_arrow_content(&ast_switch_case_arrow.content, point, out);
        }
        AstBlockEntry::SwitchCaseArrowDefault(ast_switch_case_arrow_default) => {
            cc_switch_case_arrow_content(&ast_switch_case_arrow_default.content, point, out);
        }
        AstBlockEntry::SwitchCaseArrowType(ast_switch_case_arrow_type) => {
            cc_jtype(&ast_switch_case_arrow_type.var.jtype, out);
            cc_switch_case_arrow_content(&ast_switch_case_arrow_type.content, point, out);
        }
        AstBlockEntry::Thing(ast_thing) => cc_thing(ast_thing, point, out),
        AstBlockEntry::InlineBlock(ast_block) => cc_block(&ast_block.block, point, out),
        AstBlockEntry::Semicolon(_) | AstBlockEntry::LineComment(_) => (),
        AstBlockEntry::Assert(ast_block_assert) => {
            cc_expr(&ast_block_assert.expression, point, false, out);
        }
    }
}

fn cc_switch_case_arrow_content(
    content: &AstSwitchCaseArrowContent,
    point: &AstPoint,
    out: &mut Vec<CallItem>,
) {
    match content {
        AstSwitchCaseArrowContent::Block(ast_block) => cc_block(ast_block, point, out),
        AstSwitchCaseArrowContent::Entry(ast_block_entry) => {
            cc_block_entry(ast_block_entry, point, out);
        }
    }
}

fn cc_block_variable(
    ast_block_variable: &AstBlockVariable,
    point: &AstPoint,
    out: &mut Vec<CallItem>,
) {
    if ast_block_variable.jtype.range.is_in_range(point) {
        cc_jtype(&ast_block_variable.jtype, out);
    }
    if let Some(ref expression) = ast_block_variable.value {
        cc_expr(expression, point, false, out);
    }
}

fn cc_if(ast_if: &AstIf, point: &AstPoint, out: &mut Vec<CallItem>) {
    match ast_if {
        AstIf::ElseIf {
            range,
            control,
            control_range,
            content,
        }
        | AstIf::If {
            range,
            control,
            control_range,
            content,
        } => {
            if !range.is_in_range(point) {
                return;
            }
            if control_range.is_in_range(point) {
                return cc_expr(control, point, false, out);
            }
            if content.is_in_range(point) {
                cc_if_content(content, point, out);
            }
        }
        AstIf::Else { range, content } => {
            if !range.is_in_range(point) {
                return;
            }
            cc_if_content(content, point, out);
        }
    }
}

fn cc_if_content(content: &AstIfContent, point: &AstPoint, out: &mut Vec<CallItem>) {
    match content {
        AstIfContent::Block(ast_block) => cc_block(ast_block, point, out),
        AstIfContent::BlockEntry(ast_block_entry) => cc_block_entry(ast_block_entry, point, out),
    }
}
fn cc_for_content(content: &AstForContent, point: &AstPoint, out: &mut Vec<CallItem>) {
    match content {
        AstForContent::Block(ast_block) => cc_block(ast_block, point, out),
        AstForContent::BlockEntry(ast_block_entry) => cc_block_entry(ast_block_entry, point, out),
        AstForContent::None => (),
    }
}
fn cc_while_content(content: &AstWhileContent, point: &AstPoint, out: &mut Vec<CallItem>) {
    match content {
        AstWhileContent::Block(ast_block) => cc_block(ast_block, point, out),
        AstWhileContent::BlockEntry(ast_block_entry) => cc_block_entry(ast_block_entry, point, out),
        AstWhileContent::None => (),
    }
}

fn cc_new_class(ast_new_class: &AstNewClass, point: &AstPoint, out: &mut Vec<CallItem>) {
    if let AstJTypeKind::Class(c) = &ast_new_class.jtype.value {
        out.push(CallItem::Class {
            name: c.value.clone(),
            range: ast_new_class.range,
        });
    } else if let AstJTypeKind::Generic(c, args) = &ast_new_class.jtype.value {
        out.push(CallItem::ClassGeneric {
            name: c.value.clone(),
            range: ast_new_class.range,
            args: args.iter().map(ast_jtype_ref_to_jtype).collect(),
        });
    }
    match ast_new_class.rhs.as_ref() {
        AstNewRhs::None => (),
        AstNewRhs::ArrayParameters(ast_expressions) => ast_expressions
            .iter()
            .flatten()
            .for_each(|i| cc_expr(i, point, false, out)),
        AstNewRhs::Parameters(range, ast_expressions) => {
            cc_arguments_base(point, out, ast_expressions, range);
        }
        AstNewRhs::Block(ast_class_block) => {
            cc_class_block(ast_class_block, point, out);
        }
        AstNewRhs::ParametersAndBlock(parameter_range, ast_expressions, ast_class_block) => {
            if parameter_range.is_in_range(point) {
                cc_arguments_base(point, out, ast_expressions, parameter_range);
            } else {
                cc_class_block(ast_class_block, point, out);
            }
        }
        AstNewRhs::Array(ast_values) => cc_array(ast_values, point, out),
    }
}

fn cc_array(ast_values: &AstValues, point: &AstPoint, out: &mut Vec<CallItem>) {
    if !ast_values.range.is_in_range(point) {
        return;
    }

    ast_values
        .values
        .iter()
        .for_each(|i| cc_expr(i, point, false, out));
}
fn cc_array_with_annotated(
    ast_values: &AstValuesWithAnnotated,
    point: &AstPoint,
    out: &mut Vec<CallItem>,
) {
    if !ast_values.range.is_in_range(point) {
        return;
    }

    ast_values
        .values
        .iter()
        .filter_map(|i| match i {
            AstExpressionOrAnnotated::Expression(ast_expression) => Some(ast_expression),
            AstExpressionOrAnnotated::Annotated(_) => None,
        })
        .for_each(|i| cc_expr(i, point, false, out));
}
fn cc_value_nuget(ast_nuget: &AstValueNuget, out: &mut Vec<CallItem>) {
    match ast_nuget {
        AstValueNuget::Int(ast_number) => out.push(CallItem::Class {
            name: NuVec::new_static(b"Integer"),
            range: ast_number.range,
        }),
        AstValueNuget::Long(ast_number) => out.push(CallItem::Class {
            name: NuVec::new_static(b"Long"),
            range: ast_number.range,
        }),
        AstValueNuget::HexLiteral(hex) => out.push(CallItem::Class {
            name: NuVec::new_static(b"Integer"),
            range: hex.range,
        }),
        AstValueNuget::BinaryLiteral(hex) => out.push(CallItem::Class {
            name: NuVec::new_static(b"Integer"),
            range: hex.range,
        }),
        AstValueNuget::Double(ast_double) | AstValueNuget::DoubleImplicit(ast_double) => {
            out.push(CallItem::Class {
                name: NuVec::new_static(b"Double"),
                range: ast_double.range,
            });
        }
        AstValueNuget::Float(float) => out.push(CallItem::Class {
            name: NuVec::new_static(b"Float"),
            range: float.range,
        }),
        AstValueNuget::StringLiteral { range, .. }
        | AstValueNuget::StringLiteralMulti { range, .. } => out.push(CallItem::Class {
            name: NuVec::new_static(b"String"),
            range: *range,
        }),
        AstValueNuget::CharLiteral { range, .. } => out.push(CallItem::Class {
            name: NuVec::new_static(b"Char"),
            range: *range,
        }),
        AstValueNuget::BooleanLiteral(ast_boolean) => out.push(CallItem::Class {
            name: NuVec::new_static(b"Boolean"),
            range: ast_boolean.range,
        }),
    }
}

pub fn cc_expr(
    ast_expression: &[AstExpressionKind],
    point: &AstPoint,
    has_parent: bool,
    out: &mut Vec<CallItem>,
) {
    let ast_expression = cut_expression(ast_expression, point);

    let Some(ex) = ast_expression.first() else {
        return;
    };
    if let AstExpressionKind::Base(current) = ex {
        cc_expr_base(&ast_expression[0..], current, point, has_parent, out);
        return;
    }
    match ex {
        AstExpressionKind::Base(_) => {}
        AstExpressionKind::Lambda(ast_lambda) => {
            if ast_lambda.parameters.range.is_in_range(point) {
                out.push(CallItem::Lambda {
                    range: ast_lambda.parameters.range,
                });
            }
            if ast_lambda.range.is_in_range(point) {
                out.clear();
                match &ast_lambda.rhs {
                    AstLambdaRhs::None => (),
                    AstLambdaRhs::Block(ast_block) => cc_block(ast_block, point, out),
                    AstLambdaRhs::Expr(ast_base_expression) => {
                        cc_expr(ast_base_expression, point, has_parent, out);
                    }
                }
                return;
            }
        }
        AstExpressionKind::InlineSwitch(_ast_switch) => (),
        AstExpressionKind::NewClass(ast_new_class) => cc_new_class(ast_new_class, point, out),
        AstExpressionKind::Array(ast_values) => cc_array(ast_values, point, out),
        AstExpressionKind::Generics(ast_generics) => {
            for j in &ast_generics.jtypes {
                cc_jtype(j, out);
            }
        }
        AstExpressionKind::JType(c) => cc_jtype_expression(c, point, out),
        AstExpressionKind::InstanceOf(ast_instance_of) => cc_jtype(&ast_instance_of.jtype, out),
    }
    cc_expr(&ast_expression[1..], point, has_parent, out);
}

/// a.thing && b.thing && c.thing
///               ^
/// will return expression b.thing
fn cut_expression<'a>(
    ast_expression: &'a [AstExpressionKind],
    point: &'a AstPoint,
) -> Vec<AstExpressionKind> {
    let mut all = vec![];
    let mut current = vec![];
    for ex in ast_expression {
        match ex {
            AstExpressionKind::Base(exp) => match exp.operator {
                AstExpressionOperator::None
                | AstExpressionOperator::PlusPlus(_)
                | AstExpressionOperator::MinusMinus(_)
                | AstExpressionOperator::Equal(_)
                | AstExpressionOperator::NotEqual(_)
                | AstExpressionOperator::Multiply(_)
                | AstExpressionOperator::Divide(_)
                | AstExpressionOperator::Modulo(_)
                | AstExpressionOperator::Le(_)
                | AstExpressionOperator::Lt(_)
                | AstExpressionOperator::LtLt(_)
                | AstExpressionOperator::LtLtEq(_)
                | AstExpressionOperator::LtLtLt(_)
                | AstExpressionOperator::LtLtLtEq(_)
                | AstExpressionOperator::Ge(_)
                | AstExpressionOperator::Gt(_)
                | AstExpressionOperator::GtGt(_)
                | AstExpressionOperator::GtGtEq(_)
                | AstExpressionOperator::GtGtGt(_)
                | AstExpressionOperator::GtGtGtEq(_)
                | AstExpressionOperator::Dot(_)
                | AstExpressionOperator::ExclamationMark(_)
                | AstExpressionOperator::QuestionMark(_)
                | AstExpressionOperator::Colon(_)
                | AstExpressionOperator::ColonColon(_)
                | AstExpressionOperator::Assign(_)
                | AstExpressionOperator::Tilde(_)
                | AstExpressionOperator::Caret(_) => current.push(ex.clone()),
                AstExpressionOperator::Ampersand(_)
                | AstExpressionOperator::AmpersandAmpersand(_)
                | AstExpressionOperator::AmpersandEqual(_)
                | AstExpressionOperator::Plus(_)
                | AstExpressionOperator::PlusEqual(_)
                | AstExpressionOperator::Minus(_)
                | AstExpressionOperator::MinusEqual(_)
                | AstExpressionOperator::MultiplyEqual(_)
                | AstExpressionOperator::DivideEqual(_)
                | AstExpressionOperator::ModuloEqual(_)
                | AstExpressionOperator::VerticalBar(_)
                | AstExpressionOperator::VerticalBarEqual(_)
                | AstExpressionOperator::VerticalBarVerticalBar(_) => {
                    current.push(ex.clone());
                    all.push(current.clone());
                    current.clear();
                }
            },
            AstExpressionKind::Lambda(_)
            | AstExpressionKind::InlineSwitch(_)
            | AstExpressionKind::NewClass(_)
            | AstExpressionKind::Generics(_)
            | AstExpressionKind::Array(_)
            | AstExpressionKind::JType(_)
            | AstExpressionKind::InstanceOf(_) => current.push(ex.clone()),
        }
    }
    all.push(current.clone());
    for current in all {
        if current.is_in_range(point) {
            return current;
        }
    }
    ast_expression.to_vec()
}

fn cc_jtype(jtype: &AstJType, out: &mut Vec<CallItem>) {
    match &jtype.value {
        AstJTypeKind::Byte
        | AstJTypeKind::Char
        | AstJTypeKind::Double
        | AstJTypeKind::Float
        | AstJTypeKind::Int
        | AstJTypeKind::Long
        | AstJTypeKind::Short
        | AstJTypeKind::Boolean
        | AstJTypeKind::Var
        | AstJTypeKind::Wildcard
        | AstJTypeKind::Void => out.push(CallItem::Class {
            name: jtype.value.to_nuvec(),
            range: jtype.range,
        }),
        AstJTypeKind::Class(ast_identifier) | AstJTypeKind::ClassOrPackage(ast_identifier) => out
            .push(CallItem::Class {
                name: ast_identifier.value.clone(),
                range: jtype.range,
            }),
        AstJTypeKind::Array(ast_jtype)
        | AstJTypeKind::WildcardImplements(ast_jtype)
        | AstJTypeKind::WildcardExtends(ast_jtype)
        | AstJTypeKind::WildcardSuper(ast_jtype) => cc_jtype(ast_jtype, out),
        AstJTypeKind::Generic(ast_identifier, _ast_jtypes) => out.push(CallItem::Class {
            name: ast_identifier.value.clone(),
            range: jtype.range,
        }),
        AstJTypeKind::Access { base, inner } => {
            cc_jtype(base, out);
            cc_jtype(inner, out);
        }
    }
}
/// Only used in casted expression
fn cc_jtype_not_sure_class(jtype: &AstJType, out: &mut Vec<CallItem>) {
    match &jtype.value {
        AstJTypeKind::Byte
        | AstJTypeKind::Char
        | AstJTypeKind::Double
        | AstJTypeKind::Float
        | AstJTypeKind::Int
        | AstJTypeKind::Long
        | AstJTypeKind::Short
        | AstJTypeKind::Boolean
        | AstJTypeKind::Var
        | AstJTypeKind::Wildcard
        | AstJTypeKind::Void => out.push(CallItem::Class {
            name: jtype.value.to_nuvec(),
            range: jtype.range,
        }),
        AstJTypeKind::Class(ast_identifier) | AstJTypeKind::ClassOrPackage(ast_identifier) => out
            .push(CallItem::ClassOrVariable {
                name: ast_identifier.value.clone(),
                range: jtype.range,
            }),
        AstJTypeKind::Array(ast_jtype) => cc_jtype(ast_jtype, out),
        AstJTypeKind::Generic(ast_identifier, _ast_jtypes) => out.push(CallItem::ClassOrVariable {
            name: ast_identifier.value.clone(),
            range: jtype.range,
        }),
        AstJTypeKind::Access { base, inner } => {
            cc_jtype_not_sure_class(base, out);
            cc_jtype_not_sure_class(inner, out);
        }
        AstJTypeKind::WildcardImplements(ast_jtype)
        | AstJTypeKind::WildcardExtends(ast_jtype)
        | AstJTypeKind::WildcardSuper(ast_jtype) => cc_jtype_not_sure_class(ast_jtype, out),
    }
}

fn cc_expr_base(
    ast_expression: &[AstExpressionKind],
    current: &AstBaseExpression,
    point: &AstPoint,
    has_parent: bool,
    out: &mut Vec<CallItem>,
) {
    if let Some(next) = &ast_expression.get(1) {
        if let AstExpressionKind::Base(next) = next {
            cc_base_next_oprerator(ast_expression, current, point, has_parent, out, next);
        } else {
            let has_values = match next {
                AstExpressionKind::Base(r) => r.values.is_some(),
                AstExpressionKind::Lambda(_)
                | AstExpressionKind::InlineSwitch(_)
                | AstExpressionKind::NewClass(_)
                | AstExpressionKind::Generics(_)
                | AstExpressionKind::Array(_)
                | AstExpressionKind::InstanceOf(_)
                | AstExpressionKind::JType(_) => false,
            };
            cc_base_no_next(current, point, has_parent, has_values, out);
            cc_expr(&ast_expression[1..], point, has_parent, out);
        }
    } else {
        cc_base_no_next(current, point, has_parent, false, out);
        cc_expr(&ast_expression[1..], point, has_parent, out);
    }
}

fn cc_base_next_oprerator(
    ast_expression: &[AstExpressionKind],
    current: &AstBaseExpression,
    point: &AstPoint,
    has_parent: bool,
    out: &mut Vec<CallItem>,
    next: &AstBaseExpression,
) {
    match &next.operator {
        AstExpressionOperator::Plus(_)
        | AstExpressionOperator::PlusEqual(_)
        | AstExpressionOperator::PlusPlus(_)
        | AstExpressionOperator::Minus(_)
        | AstExpressionOperator::MinusEqual(_)
        | AstExpressionOperator::MinusMinus(_)
        | AstExpressionOperator::Equal(_)
        | AstExpressionOperator::NotEqual(_)
        | AstExpressionOperator::Multiply(_)
        | AstExpressionOperator::Divide(_)
        | AstExpressionOperator::Modulo(_)
        | AstExpressionOperator::MultiplyEqual(_)
        | AstExpressionOperator::DivideEqual(_)
        | AstExpressionOperator::ModuloEqual(_)
        | AstExpressionOperator::Le(_)
        | AstExpressionOperator::Lt(_)
        | AstExpressionOperator::LtLt(_)
        | AstExpressionOperator::LtLtEq(_)
        | AstExpressionOperator::LtLtLt(_)
        | AstExpressionOperator::LtLtLtEq(_)
        | AstExpressionOperator::Ge(_)
        | AstExpressionOperator::Gt(_)
        | AstExpressionOperator::GtGt(_)
        | AstExpressionOperator::GtGtEq(_)
        | AstExpressionOperator::GtGtGt(_)
        | AstExpressionOperator::GtGtGtEq(_)
        | AstExpressionOperator::Tilde(_)
        | AstExpressionOperator::Caret(_)
        | AstExpressionOperator::Ampersand(_)
        | AstExpressionOperator::AmpersandAmpersand(_)
        | AstExpressionOperator::AmpersandEqual(_)
        | AstExpressionOperator::ColonColon(_)
        | AstExpressionOperator::VerticalBar(_)
        | AstExpressionOperator::VerticalBarEqual(_)
        | AstExpressionOperator::VerticalBarVerticalBar(_) => {
            if let Some(ident) = &current.ident {
                let a = dist(*point, ident.get_range());
                let b = dist(*point, next.range);

                if a < b {
                    cc_expr_ident(ident, next.values.clone(), false, out);
                } else {
                    cc_expr(&ast_expression[1..], point, false, out);
                }
            }
        }
        AstExpressionOperator::None
        | AstExpressionOperator::QuestionMark(_)
        | AstExpressionOperator::Colon(_)
        | AstExpressionOperator::Dot(_)
        | AstExpressionOperator::ExclamationMark(_) => {
            if let Some(ident) = &current.ident {
                cc_expr_ident(ident, next.values.clone(), has_parent, out);
            }
            cc_expr(&ast_expression[1..], point, true, out);
            if let Some(values) = &current.values {
                cc_arguments(point, out, values);
            }
        }
        AstExpressionOperator::Assign(_) => {
            if let Some(ident) = &current.ident {
                let a = dist(*point, ident.get_range());
                let b = dist(*point, next.range);

                if a <= b {
                    cc_expr_ident(ident, next.values.clone(), true, out);
                } else {
                    cc_expr(&ast_expression[1..], point, true, out);
                }
            }
        }
    }
}

fn cc_base_no_next(
    current: &AstBaseExpression,
    point: &AstPoint,
    has_parent: bool,
    has_values: bool,
    out: &mut Vec<CallItem>,
) {
    match (&current.ident, &current.values) {
        (None, None) => (),
        (None, Some(values)) => {
            cc_arguments(point, out, values);
        }
        (Some(ident), None) if has_values => {
            cc_expr_ident(
                ident,
                Some(AstValues {
                    range: AstRange::default(),
                    values: Vec::new(),
                }),
                has_parent,
                out,
            );
        }
        (Some(ident), None) => {
            cc_expr_ident(ident, None, has_parent, out);
        }
        (Some(ident), Some(values)) => {
            if ident.get_range().is_contained_in(&values.get_range()) {
                cc_expr_ident(ident, Some(values.clone()), has_parent, out);
            }
            cc_arguments(point, out, values);
        }
    }
}
fn cc_jtype_expression(je: &AstJTypeExpression, point: &AstPoint, out: &mut Vec<CallItem>) {
    if !je.range.is_in_range(point) {
        return;
    }
    let mut inner = vec![];

    cc_jtype_not_sure_class(&je.jtype, &mut inner);
    let args = CallItem::ArgumentList {
        prev: out.clone(),
        active_param: Some(0),
        filled_params: vec![inner.clone()],
        range: je.range,
    };
    out.clear();

    out.push(args);
    out.extend(inner);
}
fn cc_arguments(point: &AstPoint, out: &mut Vec<CallItem>, values: &AstValues) {
    cc_arguments_base(point, out, &values.values, &values.range);
}

fn cc_arguments_base(
    point: &AstPoint,
    out: &mut Vec<CallItem>,
    expressions: &[AstExpression],
    expressions_range: &AstRange,
) {
    if !expressions_range.is_in_range(point) {
        return;
    }
    let active_param = get_active_param(expressions, point);
    if let Some(expr) = expressions.get(active_param)
        && let Some(AstExpressionKind::Lambda(l)) = expr.first()
        && l.range.is_in_range(point)
    {
        cc_expr(expr, point, false, out);
        return;
    }
    let mut filled_params: Vec<Vec<CallItem>> = expressions
        .iter()
        .map(|i| {
            let mut out = vec![];
            cc_expr(i, point, false, &mut out);
            out
        })
        .collect();

    if filled_params.is_empty() {
        filled_params.push(vec![]);
    }
    let selected_arg = filled_params.get(active_param).cloned();
    let args = CallItem::ArgumentList {
        prev: out.clone(),
        active_param: Some(active_param),
        filled_params,
        range: *expressions_range,
    };
    out.clear();

    out.push(args);
    if let Some(sel) = selected_arg {
        out.extend(sel);
    }
}

fn cc_arguments_for_method_call(args: AstValues) -> Vec<Vec<CallItem>> {
    let mut out = Vec::new();

    for arg in args.values {
        let mut v = Vec::new();

        let mut point = arg.get_range().end;
        point.col += 1;
        cc_expr(&arg, &point, false, &mut v);

        out.push(v);
    }

    out
}

fn get_active_param(expressions: &[AstExpression], point: &AstPoint) -> usize {
    expressions
        .iter()
        .enumerate()
        .min_by_key(|(_, expression)| dist(*point, expression.get_range()))
        .map_or_default(|i| i.0)
}

fn dist(point: AstPoint, range: AstRange) -> usize {
    if point < range.start {
        line_col_diff(&point, &range.start)
    } else if point > range.end {
        line_col_diff(&point, &range.end)
    } else {
        0
    }
}

fn line_col_diff(a: &AstPoint, b: &AstPoint) -> usize {
    let line_diff = max(a.line, b.line) - min(a.line, b.line);
    let col_diff = max(a.col, b.col) - min(a.col, b.col);
    line_diff * 1000 + col_diff
}

fn cc_expr_ident(
    ident: &AstExpressionIdentifier,
    args: Option<AstValues>,
    has_parent: bool,
    out: &mut Vec<CallItem>,
) {
    match ident {
        AstExpressionIdentifier::Identifier(ast_identifier) => {
            let is_empty = out.is_empty();
            if let Some(args) = args {
                out.push(CallItem::MethodCall {
                    name: ast_identifier.value.clone(),
                    range: ast_identifier.range,
                    args: cc_arguments_for_method_call(args),
                });
            } else if has_parent && !is_empty {
                out.push(CallItem::FieldAccess {
                    name: ast_identifier.value.clone(),
                    range: ast_identifier.range,
                });
            } else {
                let val = match ast_identifier.value.as_bytes() {
                    b"this" => CallItem::This {
                        range: ast_identifier.range,
                    },
                    _ => CallItem::ClassOrVariable {
                        name: ast_identifier.value.clone(),
                        range: ast_identifier.range,
                    },
                };
                out.push(val);
            }
        }
        AstExpressionIdentifier::Nuget(ast_value_nuget) => cc_value_nuget(ast_value_nuget, out),
        AstExpressionIdentifier::ArrayAccess { range, .. } => {
            out.push(CallItem::ArrayAccess { range: *range });
            // cc_expr(arrayaccess, point, has_parent, out);
        }
        AstExpressionIdentifier::EmptyArrayAccess { .. } => (),
    }
}

pub fn flatten_argument_lists(call_chain: &[CallItem]) -> Vec<CallItem> {
    let mut out = vec![];
    for ci in call_chain {
        if let CallItem::ArgumentList {
            prev,
            active_param,
            filled_params: _,
            range: _,
        } = ci
        {
            if active_param.is_none() {
                out.extend(prev.iter().map(Clone::clone));
            }
        } else {
            out.push(ci.clone());
        }
    }
    out
}
