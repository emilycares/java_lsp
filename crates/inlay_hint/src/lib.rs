#![deny(clippy::pedantic)]
#![deny(clippy::nursery)]
#![deny(clippy::perf)]
#![deny(clippy::redundant_clone)]
#![deny(clippy::enum_glob_use)]
#![allow(clippy::missing_errors_doc)]
#![allow(clippy::implicit_hasher)]
use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

use document::Document;
use dto::{Class, ImportUnit};
use local_variable::VarFlags;
use lsp_extra::to_lsp_range;
use lsp_types::{InlayHint, InlayHintKind, InlayHintLabel};
use my_string::NuVec;
use variables::VariableContext;

pub fn get_inlay_hint(
    document: &Document,
    class: &Class,
    imports: &[ImportUnit],
    class_map: Arc<RwLock<HashMap<NuVec, Class>>>,
) -> Option<Vec<InlayHint>> {
    let vars = match variables::get_vars(
        &document.ast,
        &VariableContext {
            point: None,
            imports,
            class,
            class_map,
        },
    ) {
        Ok(v) => Some(v),
        Err(e) => {
            eprintln!("Could not get vars: {e:?}");
            None
        }
    }?;
    Some(
        vars.iter()
            .filter(|i| i.flags.intersects(VarFlags::Computed))
            .filter_map(|i| {
                let range = to_lsp_range(&i.range).ok()?;
                let value = i.jtype.to_string();
                Some(InlayHint {
                    position: range.start,
                    label: InlayHintLabel::String(value),
                    kind: Some(InlayHintKind::TYPE),
                    text_edits: None,
                    tooltip: None,
                    padding_left: None,
                    padding_right: None,
                    data: None,
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use std::{path::PathBuf, str::FromStr};

    use document::Document;
    use dto::{Access, JType, Method, SourceDestination};
    use expect_test::expect;

    use super::*;

    #[test]
    fn base() {
        let cont = r#"
package ch.emilycares;
public class Test {
    public String hello() {
        var a = "";

    }
}
        "#;
        let document = Document::setup(cont, PathBuf::from_str("/Test.java").unwrap()).unwrap();
        let class = parser::java::load_java_tree(&document.ast, &SourceDestination::None);
        let imports = imports::imports(&document.ast);
        let out = get_inlay_hint(&document, &class[0], &imports, get_class_map()).unwrap();
        let expected = expect![[r#"
            [
                InlayHint {
                    position: Position {
                        line: 4,
                        character: 8,
                    },
                    label: String(
                        "String",
                    ),
                    kind: Some(
                        Type,
                    ),
                    text_edits: None,
                    tooltip: None,
                    padding_left: None,
                    padding_right: None,
                    data: None,
                },
            ]
        "#]];
        expected.assert_debug_eq(&out);
    }
    #[test]
    fn array_access() {
        let cont = r#"
package ch.emilycares;
public class Test {
    public String hello() {
        String[] a = { "a", "b" };
        var b = a[0];
    }
}
        "#;
        let document = Document::setup(cont, PathBuf::from_str("/Test.java").unwrap()).unwrap();
        let class = parser::java::load_java_tree(&document.ast, &SourceDestination::None);
        let imports = imports::imports(&document.ast);
        let out = get_inlay_hint(&document, &class[0], &imports, get_class_map()).unwrap();
        let expected = expect![[r#"
            [
                InlayHint {
                    position: Position {
                        line: 5,
                        character: 8,
                    },
                    label: String(
                        "String",
                    ),
                    kind: Some(
                        Type,
                    ),
                    text_edits: None,
                    tooltip: None,
                    padding_left: None,
                    padding_right: None,
                    data: None,
                },
            ]
        "#]];
        expected.assert_debug_eq(&out);
    }
    fn get_class_map() -> Arc<RwLock<HashMap<NuVec, Class>>> {
        let mut class_map: HashMap<NuVec, Class> = HashMap::new();

        class_map.insert(
            NuVec::new_static(b"java.lang.String"),
            Class {
                source: SourceDestination::Here(NuVec::new_static(b"String")),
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
        Arc::new(RwLock::new(class_map))
    }
}
