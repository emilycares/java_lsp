#![deny(clippy::redundant_clone)]
#![deny(clippy::pedantic)]
#![deny(clippy::nursery)]
#![deny(clippy::perf)]
#![allow(clippy::missing_errors_doc)]
#![allow(clippy::too_many_lines)]
#![allow(clippy::implicit_hasher)]
mod parent;

use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

use ast::types::AstPoint;
use call_chain::CallItem;
use dto::{Access, Class, Field, ImportUnit, JType, Method, SourceDestination};
use local_variable::LocalVariable;
use my_string::{NuVec, NuVecBuilder};

use crate::parent::{populate_super_class, populate_super_interfaces};

#[derive(Debug, PartialEq, Clone)]
pub enum TyresError {
    ClassNotFound {
        class_path: NuVec,
    },
    NoClassInOps,
    MethodNotFound(NuVec),
    FieldNotFound(NuVec),
    VariableNotFound(NuVec),
    NotImported(NuVec),
    CallChainInvalid(Vec<CallItem>),
    CallChainEmpty,
    /// Value needs to be checked, type is var
    CheckValue,
    NotAnArray,
}

#[derive(Debug, Clone)]
pub struct ResolveState {
    pub class: Class,
    pub jtype: JType,
}

#[must_use]
pub fn is_imported_class_name(
    jtype: &NuVec,
    imports: &[ImportUnit],
    class_map: &Arc<RwLock<HashMap<NuVec, Class>>>,
) -> bool {
    is_imported(jtype, imports, class_map).is_some()
}

#[derive(Debug)]
pub enum ImportResult {
    Class(NuVec),
    StaticClass(NuVec),
}

#[must_use]
pub fn is_imported<'a>(
    jtype: &'a NuVec,
    imports: &'a [ImportUnit],
    class_map: &Arc<RwLock<HashMap<NuVec, Class>>>,
) -> Option<ImportResult> {
    if jtype.starts_with(b"java.lang") {
        return Some(ImportResult::Class(jtype.clone()));
    }

    imports.iter().find_map(|i| match i {
        ImportUnit::Class(c) => {
            if ImportUnit::class_path_match_class_name(c, jtype) {
                return Some(ImportResult::Class(c.clone()));
            }
            None
        }
        ImportUnit::StaticClass(c) => {
            if ImportUnit::class_path_match_class_name(c, jtype) {
                return Some(ImportResult::StaticClass(c.clone()));
            }
            None
        }
        ImportUnit::Package(p) | ImportUnit::Prefix(p) => {
            if let Some(value) = star_import_subclass(jtype, class_map, p) {
                return Some(value);
            }
            None
        }
        ImportUnit::StaticPrefix(p) => {
            let mut possible_class_path = NuVecBuilder::new();
            possible_class_path.extend(p);
            possible_class_path.push(b'.');
            possible_class_path.extend(jtype);
            let possible_class_path = possible_class_path.finish();
            if let Ok(class_map) = class_map.read()
                && class_map.contains_key(&possible_class_path)
            {
                return Some(ImportResult::StaticClass(possible_class_path));
            }
            None
        }
        ImportUnit::StaticClassMethod(_, _) => None,
    })
}

#[derive(Debug)]
struct ImportedField {
    name: NuVec,
    resolve_state: ResolveState,
}
#[derive(Debug)]
struct ImportedMethod {
    name: NuVec,
    resolve_state: ResolveState,
}

/// Returns methods that are static imported and from parent
fn get_methods_and_fields(
    class: &Class,
    imports: &[ImportUnit],
    class_map: &Arc<RwLock<HashMap<NuVec, Class>>>,
) -> (Vec<ImportedMethod>, Vec<ImportedField>) {
    let mut methods = vec![];
    let mut fields = vec![];

    parent_t(class, class_map, &mut methods, &mut fields);

    for i in imports {
        match i {
            ImportUnit::Package(_)
            | ImportUnit::Class(_)
            | ImportUnit::StaticClass(_)
            | ImportUnit::Prefix(_)
            | ImportUnit::StaticPrefix(_) => (),
            ImportUnit::StaticClassMethod(c, name) => {
                if let Ok(r) = resolve_classpath(c, class_map, &[]) {
                    methods.push(ImportedMethod {
                        name: name.clone(),
                        resolve_state: r,
                    });
                }
            }
        }
    }

    (methods, fields)
}

fn parent_t(
    class: &Class,
    class_map: &Arc<RwLock<HashMap<NuVec, Class>>>,
    methods: &mut Vec<ImportedMethod>,
    fields: &mut Vec<ImportedField>,
) {
    let mut pclasses = vec![];
    populate_super_class(class, class_map, &mut pclasses);
    populate_super_interfaces(class, class_map, &mut pclasses);

    for c in pclasses {
        for m in &c.methods {
            let Some(name) = &m.name else {
                continue;
            };
            //
            methods.push(ImportedMethod {
                name: name.clone(),
                resolve_state: ResolveState {
                    class: c.clone(),
                    jtype: match c.signature {
                        Some(ref c) => c.ret.clone(),
                        None => JType::Class(c.class_path.clone()),
                    },
                },
            });
        }
        for f in &c.fields {
            fields.push(ImportedField {
                name: f.name.clone(),
                resolve_state: ResolveState {
                    class: c.clone(),
                    jtype: match c.signature {
                        Some(ref c) => c.ret.clone(),
                        None => JType::Class(c.class_path.clone()),
                    },
                },
            });
        }
    }
}

fn star_import_subclass(
    jtype: &NuVec,
    class_map: &Arc<RwLock<HashMap<NuVec, Class>>>,
    p: &NuVec,
) -> Option<ImportResult> {
    let mut possible_class_path = NuVecBuilder::new();
    possible_class_path.extend(p);
    possible_class_path.push(b'.');
    possible_class_path.extend(jtype);
    let possible_class_path = possible_class_path.finish();

    if let Ok(class_map) = class_map.read()
        && class_map.contains_key(&possible_class_path)
    {
        return Some(ImportResult::Class(possible_class_path));
    }
    None
}

pub fn resolve(
    class_name: &NuVec,
    imports: &[ImportUnit],
    class_map: &Arc<RwLock<HashMap<NuVec, Class>>>,
) -> Result<ResolveState, TyresError> {
    if class_name.contains_byte(b'.') {
        return resolve_classpath(class_name, class_map, &[]);
    }

    let mut lang_class_key = NuVecBuilder::new();
    lang_class_key.pusha(b"java.lang.");
    lang_class_key.extend(class_name);
    let lang_class_key = lang_class_key.finish();
    if let Ok(cm) = class_map.read()
        && let Some(ic) = cm.get(&lang_class_key)
    {
        let lang_class = ic.to_owned();
        drop(cm);
        return Ok(ResolveState {
            jtype: JType::Class(lang_class_key),
            class: parent::include_parent(lang_class, class_map, &[]),
        });
    }

    let import_result = is_imported(class_name, imports, class_map);
    match import_result {
        Some(ImportResult::Class(c) | ImportResult::StaticClass(c)) => {
            if let Ok(cm) = class_map.read()
                && let Some(ic) = cm.get(&c)
            {
                let imported_class = ic.to_owned();
                drop(cm);
                return Ok(ResolveState {
                    jtype: JType::Class(c),
                    class: parent::include_parent(imported_class, class_map, &[]),
                });
            }
            Err(TyresError::ClassNotFound { class_path: c })
        }
        None => Err(TyresError::NotImported(class_name.clone())),
    }
}

pub fn resolve_with_generic(
    class_name: &NuVec,
    args: &[JType],
    imports: &[ImportUnit],
    class_map: &Arc<RwLock<HashMap<NuVec, Class>>>,
) -> Result<ResolveState, TyresError> {
    if class_name.contains_byte(b'.') {
        return resolve_classpath(class_name, class_map, args);
    }

    let mut lang_class_key = NuVecBuilder::new();
    lang_class_key.pusha(b"java.lang.");
    lang_class_key.extend(class_name);
    let lang_class_key = lang_class_key.finish();
    if let Ok(cm) = class_map.read()
        && let Some(ic) = cm.get(&lang_class_key)
    {
        let lang_class = ic.to_owned();
        drop(cm);
        let class = parent::include_parent(lang_class, class_map, args);
        if args.is_empty() {
            return Ok(ResolveState {
                jtype: JType::Class(lang_class_key),
                class,
            });
        }
        return Ok(ResolveState {
            jtype: JType::Generic(lang_class_key, args.to_vec()),
            class,
        });
    }

    let import_result = is_imported(class_name, imports, class_map);
    match import_result {
        Some(ImportResult::Class(c) | ImportResult::StaticClass(c)) => {
            if let Ok(cm) = class_map.read()
                && let Some(ic) = cm.get(&c)
            {
                let imported_class = ic.to_owned();
                drop(cm);
                let class = parent::include_parent(imported_class, class_map, args);
                if args.is_empty() {
                    return Ok(ResolveState {
                        jtype: JType::Class(lang_class_key),
                        class,
                    });
                }
                return Ok(ResolveState {
                    jtype: JType::Generic(c, args.to_vec()),
                    class,
                });
            }
            Err(TyresError::ClassNotFound { class_path: c })
        }
        None => Err(TyresError::NotImported(class_name.clone())),
    }
}
fn resolve_classpath(
    class_path: &NuVec,
    class_map: &Arc<RwLock<HashMap<NuVec, Class>>>,
    args: &[JType],
) -> Result<ResolveState, TyresError> {
    let imported_class;
    if let Ok(cm) = class_map.read()
        && let Some(ic) = cm.get(class_path)
    {
        imported_class = ic.to_owned();
    } else {
        return Err(TyresError::ClassNotFound {
            class_path: class_path.clone(),
        });
    }
    let class = parent::include_parent(imported_class, class_map, args);
    if let Some(sig) = &class.signature
        && sig.args.is_empty()
    {
        return Ok(ResolveState {
            jtype: JType::Class(class_path.clone()),
            class,
        });
    } else if class.signature.is_none() {
        return Ok(ResolveState {
            jtype: JType::Class(class_path.clone()),
            class,
        });
    }
    Ok(ResolveState {
        jtype: JType::Generic(class_path.clone(), args.to_vec()),
        class,
    })
}

#[must_use]
pub fn resolve_import(jtype: &NuVec, class_map: &Arc<RwLock<HashMap<NuVec, Class>>>) -> Vec<NuVec> {
    resolve_class_key(class_map, |class_path| {
        let Some((_, class_name)) = class_path.rsplit_once_byte(b'.') else {
            return false;
        };
        class_name == *jtype
    })
}

pub fn resolve_class_key(
    class_map: &Arc<RwLock<HashMap<NuVec, Class>>>,
    infl: impl Fn(&&NuVec) -> bool,
) -> Vec<NuVec> {
    if let Ok(cm) = class_map.read() {
        return cm
            .keys()
            .filter(infl)
            .map(std::clone::Clone::clone)
            .collect();
    }
    Vec::new()
}

pub fn resolve_var(
    extend: &LocalVariable,
    imports: &[ImportUnit],
    class_map: &Arc<RwLock<HashMap<NuVec, Class>>>,
) -> Result<ResolveState, TyresError> {
    resolve_jtype(&extend.jtype, imports, class_map)
}

#[must_use]
pub fn resolve_params(
    params: &[Vec<CallItem>],
    lo_va: &[LocalVariable],
    imports: &[ImportUnit],
    class: &Class,
    class_map: &Arc<RwLock<HashMap<NuVec, Class>>>,
) -> Vec<Result<ResolveState, TyresError>> {
    params
        .iter()
        .map(|c| resolve_call_chain(c, lo_va, imports, class, class_map))
        .collect()
}

pub fn resolve_call_chain(
    call_chain: &[CallItem],
    lo_va: &[LocalVariable],
    imports: &[ImportUnit],
    class: &Class,
    class_map: &Arc<RwLock<HashMap<NuVec, Class>>>,
) -> Result<ResolveState, TyresError> {
    if call_chain.is_empty() {
        return Err(TyresError::CallChainEmpty);
    }
    let mut ops: Vec<ResolveState> = vec![ResolveState {
        class: class.clone(),
        jtype: JType::Class(class.class_path.clone()),
    }];
    let (methods, fields) = get_methods_and_fields(class, imports, class_map);
    let mut cc = call_chain.iter().peekable();
    for index in 0..call_chain.len() {
        let Some(item) = call_chain.get(index) else {
            break;
        };
        let op = if cc.peek().is_some() {
            call_chain_op(
                item, call_chain, index, &ops, lo_va, imports, &methods, &fields, class, class_map,
                true, false,
            )?
        } else {
            call_chain_op_self(
                item, &ops, lo_va, imports, &methods, &fields, class, class_map, true,
            )?
        };

        ops.push(op);
    }
    ops.last().map_or_else(
        || Err(TyresError::CallChainInvalid(call_chain.to_vec())),
        |last| Ok(last.clone()),
    )
}
pub fn resolve_call_chain_value(
    call_chain: &[CallItem],
    lo_va: &[LocalVariable],
    imports: &[ImportUnit],
    class: &Class,
    class_map: &Arc<RwLock<HashMap<NuVec, Class>>>,
) -> Result<ResolveState, TyresError> {
    if call_chain.is_empty() {
        return Err(TyresError::CallChainEmpty);
    }
    let mut ops: Vec<ResolveState> = vec![ResolveState {
        class: class.clone(),
        jtype: JType::Class(class.class_path.clone()),
    }];
    let (methods, fields) = get_methods_and_fields(class, imports, class_map);
    for index in 0..call_chain.len() {
        let Some(item) = call_chain.get(index) else {
            break;
        };
        let op = call_chain_op(
            item, call_chain, index, &ops, lo_va, imports, &methods, &fields, class, class_map,
            false, true,
        )?;
        ops.push(op);
    }
    ops.last().map_or_else(
        || Err(TyresError::CallChainInvalid(call_chain.to_vec())),
        |last| Ok(last.clone()),
    )
}
pub fn resolve_call_chain_to_point(
    call_chain: &[CallItem],
    lo_va: &[LocalVariable],
    imports: &[ImportUnit],
    class: &Class,
    class_map: &Arc<RwLock<HashMap<NuVec, Class>>>,
    point: &AstPoint,
) -> Result<ResolveState, TyresError> {
    if call_chain.is_empty() {
        return Err(TyresError::CallChainEmpty);
    }
    let mut ops: Vec<ResolveState> = vec![ResolveState {
        class: class.clone(),
        jtype: JType::Class(class.class_path.clone()),
    }];
    let (methods, fields) = get_methods_and_fields(class, imports, class_map);

    for index in 0..call_chain.len() {
        let Some(item) = call_chain.get(index) else {
            break;
        };
        if item.get_range().is_after_range(point) {
            break;
        }
        let op = if call_chain.get(index.saturating_add(1)).is_some() {
            call_chain_op(
                item, call_chain, index, &ops, lo_va, imports, &methods, &fields, class, class_map,
                true, false,
            )
        } else {
            call_chain_op_self(
                item, &ops, lo_va, imports, &methods, &fields, class, class_map, true,
            )
        };

        if let Ok(op) = op {
            ops.push(op);
        }
    }
    ops.last().map_or_else(
        || Err(TyresError::CallChainInvalid(call_chain.to_vec())),
        |last| Ok(last.clone()),
    )
}

#[allow(clippy::too_many_arguments)]
fn call_chain_op(
    item: &CallItem,
    call_chain: &[CallItem],
    index: usize,
    ops: &[ResolveState],
    lo_va: &[LocalVariable],
    imports: &[ImportUnit],
    methods: &[ImportedMethod],
    fields: &[ImportedField],
    class: &Class,
    class_map: &Arc<RwLock<HashMap<NuVec, Class>>>,
    resolve_argument: bool,
    return_value: bool,
) -> Result<ResolveState, TyresError> {
    match item {
        CallItem::Lambda { .. } => Ok(ResolveState {
            class: Class::default(),
            jtype: JType::Lambda,
        }),
        CallItem::MethodCall {
            name,
            args,
            range: _,
        } => {
            let Some(ResolveState {
                class: last,
                jtype: _,
            }) = ops.last()
            else {
                return Err(TyresError::NoClassInOps);
            };
            let args_len = args.len();
            if let Some(method) = last
                .methods
                .iter()
                .filter(|m| m.name == Some(name.clone()))
                .find(|i| i.parameters.len() == args_len)
            {
                let mut oargs = Vec::with_capacity(args.len());

                for c in args {
                    let n = resolve_call_chain_value(c, lo_va, imports, class, class_map)?;
                    oargs.push(n.jtype);
                }

                return resolve_jtype_with_generic(&method.ret, &oargs, imports, class_map);
            }
            if let Some(m) = methods.iter().find(|i| i.name == *name) {
                return Ok(m.resolve_state.clone());
            }
            if let Some(method) = class
                .methods
                .iter()
                .filter(|m| m.name == Some(name.clone()))
                .find(|i| i.parameters.len() == args_len)
            {
                let mut oargs = Vec::with_capacity(args.len());

                for c in args {
                    let n = resolve_call_chain_value(c, lo_va, imports, class, class_map)?;
                    oargs.push(n.jtype);
                }

                return resolve_jtype_with_generic(&method.ret, &oargs, imports, class_map);
            }
            Err(TyresError::MethodNotFound(name.clone()))
        }
        CallItem::FieldAccess { name, range: _ } => {
            let Some(ResolveState {
                class: last,
                jtype: _,
            }) = ops.last()
            else {
                return Err(TyresError::NoClassInOps);
            };
            if let Some(field) = last.fields.iter().find(|m| m.name == *name) {
                return resolve_jtype(&field.jtype, imports, class_map);
            }
            if let Some(m) = fields.iter().find(|m| &m.name == name) {
                return Ok(m.resolve_state.clone());
            }
            if let Some(field) = class.fields.iter().find(|m| m.name == *name) {
                return resolve_jtype(&field.jtype, imports, class_map);
            }
            Err(TyresError::FieldNotFound(name.clone()))
        }
        CallItem::Variable { name, range: _ } => {
            if let Some(lo) = lo_va.iter().find(|va| va.name == *name) {
                return resolve_var(lo, imports, class_map);
            }
            Err(TyresError::VariableNotFound(name.clone()))
        }
        CallItem::This { range: _ } => Ok(ResolveState {
            class: class.clone(),
            jtype: JType::Class(class.class_path.clone()),
        }),
        CallItem::Class { name, range: _ } => {
            if let Ok(o) = resolve(name, imports, class_map) {
                return Ok(o);
            }

            // Look forward for explicit classpath
            // java.util.List<Integer>
            let mut class_path = NuVecBuilder::new();
            class_path.pusha(name.as_bytes());
            class_path.push(b'.');

            for i in index.saturating_add(1)..call_chain.len() {
                match call_chain.get(i) {
                    Some(
                        CallItem::Class { name, range: _ }
                        | CallItem::ClassOrVariable { name, range: _ }
                        | CallItem::ClassGeneric {
                            name,
                            range: _,
                            args: _,
                        },
                    ) => {
                        class_path.pusha(name.as_bytes());
                        class_path.push(b'.');
                    }
                    Some(_) | None => break,
                }
            }
            let cp = class_path.finish();
            let cp = cp.trim_end_matches(b".");
            resolve_classpath(&cp, class_map, &[])
        }
        CallItem::ClassGeneric {
            name,
            range: _,
            args,
        } => resolve_with_generic(name, args, imports, class_map),
        CallItem::ClassOrVariable { name, range: _ } => {
            if let Some(lo) = lo_va.iter().find(|va| va.name == *name) {
                return resolve_var(lo, imports, class_map);
            }
            resolve(name, imports, class_map)
        }
        CallItem::ArgumentList {
            prev,
            range: _,
            active_param,
            filled_params,
        } => {
            if resolve_argument {
                if let Some(active_param) = active_param
                    && let Some(current_param) = filled_params.get(*active_param)
                    && !current_param.is_empty()
                {
                    return resolve_call_chain(current_param, lo_va, imports, class, class_map);
                }
                return resolve_call_chain(prev, lo_va, imports, class, class_map);
            }
            if return_value {
                resolve_call_chain_value(prev, lo_va, imports, class, class_map)
            } else {
                resolve_call_chain(prev, lo_va, imports, class, class_map)
            }
        }
        CallItem::ArrayAccess { .. } => {
            if let Some(last) = ops.last()
                && let JType::Array(i) = &last.jtype
            {
                return resolve_jtype(i, imports, class_map);
            }
            Err(TyresError::NotAnArray)
        }
    }
}
#[allow(clippy::too_many_arguments)]
fn call_chain_op_self(
    item: &CallItem,
    ops: &[ResolveState],
    lo_va: &[LocalVariable],
    imports: &[ImportUnit],
    methods: &[ImportedMethod],
    fields: &[ImportedField],
    class: &Class,
    class_map: &Arc<RwLock<HashMap<NuVec, Class>>>,
    resolve_argument: bool,
) -> Result<ResolveState, TyresError> {
    match item {
        CallItem::Lambda { .. } => Ok(ResolveState {
            class: Class::default(),
            jtype: JType::Lambda,
        }),
        CallItem::MethodCall {
            name,
            args,
            range: _,
        } => {
            let Some(last) = ops.last() else {
                return Err(TyresError::NoClassInOps);
            };
            let args_len = args.len();
            if let Some(method) = last
                .class
                .methods
                .iter()
                .find(|m| m.name == Some(name.clone()))
            {
                let mut out = last.clone();
                if let Some(s) = &method.source {
                    out.class.source = SourceDestination::Here(s.clone());
                }

                return Ok(out);
            }
            if let Some(m) = methods.iter().find(|m| &m.name == name) {
                return Ok(m.resolve_state.clone());
            }
            if let Some(method) = class
                .methods
                .iter()
                .filter(|m| m.name == Some(name.clone()))
                .find(|i| i.parameters.len() == args_len)
            {
                let mut out = class.clone();
                if let Some(s) = &method.source {
                    out.source = SourceDestination::Here(s.clone());
                }
                return Ok(ResolveState {
                    class: out,
                    jtype: JType::Class(class.class_path.clone()),
                });
            }
            Err(TyresError::MethodNotFound(name.clone()))
        }
        CallItem::FieldAccess { name, range: _ } => {
            let Some(last) = ops.last() else {
                return Err(TyresError::NoClassInOps);
            };
            if let Some(field) = last.class.fields.iter().find(|m| &m.name == name) {
                let mut out = last.clone();
                if let Some(s) = &field.source {
                    out.class.source = SourceDestination::Here(s.clone());
                }
                return Ok(out);
            }
            if let Some(m) = fields.iter().find(|m| &m.name == name) {
                return Ok(m.resolve_state.clone());
            }
            Err(TyresError::FieldNotFound(name.clone()))
        }
        CallItem::Variable { name, range: _ } => {
            let Some(last) = ops.last() else {
                return Err(TyresError::NoClassInOps);
            };
            if lo_va.iter().any(|va| va.name == *name) {
                return Ok(last.clone());
            }
            Err(TyresError::VariableNotFound(name.clone()))
        }
        CallItem::This { range: _ } => Ok(ResolveState {
            class: class.clone(),
            jtype: JType::Class(class.class_path.clone()),
        }),
        CallItem::Class { name, range: _ } => resolve(name, imports, class_map),
        CallItem::ClassGeneric {
            name,
            range: _,
            args,
        } => resolve_with_generic(name, args, imports, class_map),
        CallItem::ClassOrVariable { name, range: _ } => {
            if let Some(lo) = lo_va.iter().find(|va| va.name == *name) {
                return resolve_var(lo, imports, class_map);
            }
            resolve(name, imports, class_map)
        }
        CallItem::ArgumentList {
            prev,
            range: _,
            active_param,
            filled_params,
        } => {
            if resolve_argument {
                if let Some(active_param) = active_param
                    && let Some(current_param) = filled_params.get(*active_param)
                    && !current_param.is_empty()
                {
                    return resolve_call_chain(current_param, lo_va, imports, class, class_map);
                }
                return resolve_call_chain(prev, lo_va, imports, class, class_map);
            }
            resolve_call_chain(prev, lo_va, imports, class, class_map)
        }
        CallItem::ArrayAccess { .. } => {
            if let Some(last) = ops.last()
                && let JType::Array(i) = &last.jtype
            {
                return resolve_jtype(i, imports, class_map);
            }
            Err(TyresError::NotAnArray)
        }
    }
}
pub fn resolve_jtype(
    jtype: &JType,
    imports: &[ImportUnit],
    class_map: &Arc<RwLock<HashMap<NuVec, Class>>>,
) -> Result<ResolveState, TyresError> {
    resolve_jtype_with_generic(jtype, &[], imports, class_map)
}

pub fn resolve_jtype_with_generic(
    jtype: &JType,
    args: &[JType],
    imports: &[ImportUnit],
    class_map: &Arc<RwLock<HashMap<NuVec, Class>>>,
) -> Result<ResolveState, TyresError> {
    match jtype {
        JType::Lambda => Ok(ResolveState {
            class: Class::default(),
            jtype: JType::Lambda,
        }),
        JType::Void => Ok(ResolveState {
            jtype: jtype.clone(),
            class: Class {
                name: NuVec::new_static(b"void"),
                ..Default::default()
            },
        }),
        JType::Byte => Ok(ResolveState {
            jtype: jtype.clone(),
            class: Class {
                name: NuVec::new_static(b"byte"),
                ..Default::default()
            },
        }),
        JType::Char => Ok(ResolveState {
            jtype: jtype.clone(),
            class: Class {
                name: NuVec::new_static(b"char"),
                ..Default::default()
            },
        }),
        JType::Double => Ok(ResolveState {
            jtype: jtype.clone(),
            class: Class {
                name: NuVec::new_static(b"double"),
                ..Default::default()
            },
        }),
        JType::Float => Ok(ResolveState {
            jtype: jtype.clone(),
            class: Class {
                name: NuVec::new_static(b"float"),
                ..Default::default()
            },
        }),
        JType::Int => Ok(ResolveState {
            jtype: jtype.clone(),
            class: Class {
                name: NuVec::new_static(b"int"),
                ..Default::default()
            },
        }),
        JType::Long => Ok(ResolveState {
            jtype: jtype.clone(),
            class: Class {
                name: NuVec::new_static(b"long"),
                ..Default::default()
            },
        }),
        JType::Short => Ok(ResolveState {
            jtype: jtype.clone(),
            class: Class {
                name: NuVec::new_static(b"short"),
                ..Default::default()
            },
        }),
        JType::Boolean => Ok(ResolveState {
            jtype: jtype.clone(),
            class: Class {
                name: NuVec::new_static(b"boolean"),
                ..Default::default()
            },
        }),
        JType::Wildcard => Ok(ResolveState {
            jtype: jtype.clone(),
            class: Class {
                name: NuVec::new_static(b"Wildcard"),
                ..Default::default()
            },
        }),
        JType::Array(i) => Ok(ResolveState {
            jtype: jtype.clone(),
            class: Class {
                name: NuVec::new_static(b"array"),
                methods: vec![Method {
                    name: Some(NuVec::new_static(b"clone")),
                    ret: JType::Array(i.clone()),
                    ..Default::default()
                }],
                fields: vec![Field {
                    access: Access::empty(),
                    name: NuVec::new_static(b"length"),
                    jtype: JType::Int,
                    source: None,
                }],
                ..Default::default()
            },
        }),
        JType::Class(c) | JType::Generic(c, _) | JType::ClassOrPackage(c) => {
            // TODO: Genireics not used
            resolve_with_generic(c, args, imports, class_map)
        }
        JType::Parameter(p) => {
            let mut name = NuVecBuilder::new();
            name.push(b'<');
            name.extend(p);
            name.push(b'>');
            let name = name.finish();
            Ok(ResolveState {
                jtype: jtype.clone(),
                class: Class {
                    name,
                    ..Default::default()
                },
            })
        }
        JType::Var => Err(TyresError::CheckValue),
        JType::Access { base, inner } => {
            let mut b = NuVecBuilder::new();
            b.extend(&base.to_nuvec());
            b.push(b'$');
            b.extend(&inner.to_nuvec());

            let query = b.finish();
            eprintln!("Resolve JType::Access: {query}");
            if let Ok(cm) = class_map.read()
                && let Some(out) = cm.get(&query)
            {
                Ok(ResolveState {
                    class: out.to_owned(),
                    jtype: JType::Access {
                        base: base.clone(),
                        inner: inner.clone(),
                    },
                })
            } else {
                Err(TyresError::ClassNotFound { class_path: query })
            }
        }
        JType::Extends { base, .. } => resolve_jtype_with_generic(base, args, imports, class_map),
    }
}

#[cfg(test)]
mod tests {
    use dto::ClassSignature;
    use expect_test::expect;

    use super::*;

    #[test]
    fn resolve_generic() {
        let out = resolve_with_generic(
            &NuVec::new_static(b"java.util.List"),
            &[JType::Class(NuVec::new_static(b"java.lang.String"))],
            &[],
            &get_class_map(),
        );
        let out = out.unwrap();
        let expected_class_type = expect![[r#"
            Generic(
                "java.util.List",
                [
                    Class(
                        "java.lang.String",
                    ),
                ],
            )
        "#]];
        expected_class_type.assert_debug_eq(&out.jtype);

        let expected_method = expect![[r#"
            Some(
                Method {
                    access: Access(
                        0x0,
                    ),
                    name: Some(
                        "first",
                    ),
                    parameters: [],
                    throws: [],
                    ret: Class(
                        "java.lang.String",
                    ),
                    source: None,
                },
            )
        "#]];
        expected_method.assert_debug_eq(&out.class.methods.first());
    }

    fn get_class_map() -> Arc<RwLock<HashMap<NuVec, Class>>> {
        let mut class_map: HashMap<NuVec, Class> = HashMap::new();
        class_map.insert(
            NuVec::new_static(b"java.util.List"),
            Class {
                signature: Some(ClassSignature {
                    args: vec![NuVec::new_static(b"A")],
                    ret: JType::Var,
                }),
                methods: vec![Method {
                    name: Some(NuVec::new_static(b"first")),
                    ret: JType::Parameter(NuVec::new_static(b"A")),
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
        class_map.insert(
            NuVec::new_static(b"java.lang.String"),
            Class {
                access: Access::Public,
                name: NuVec::new_static(b"String"),
                methods: vec![Method {
                    access: Access::Public,
                    name: Some(NuVec::new_static(b"length")),
                    ret: JType::Int,
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
        class_map.insert(
            NuVec::new_static(b"java.io.FileInputStream"),
            Class {
                access: Access::Public,
                name: NuVec::new_static(b"FileInputStream"),
                methods: vec![],
                ..Default::default()
            },
        );
        class_map.insert(
            NuVec::new_static(b"java.io.File"),
            Class {
                access: Access::Public,
                name: NuVec::new_static(b"FileInputStream"),
                methods: vec![],
                ..Default::default()
            },
        );
        Arc::new(RwLock::new(class_map))
    }
}
