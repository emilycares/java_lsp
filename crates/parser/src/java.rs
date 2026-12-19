use ast::{
    lexer,
    types::{
        AstAnnotated, AstAnnotationField, AstClassConstructor, AstClassMethod, AstClassVariable,
        AstEnumerationVariant, AstExtends, AstFile, AstInterfaceConstant, AstInterfaceMethod,
        AstInterfaceMethodDefault, AstJTypeKind, AstSuperClass, AstThing, AstTopLevel,
        AstTypeParameter, AstTypeParameters,
    },
};

use dto::{
    Access, Class, Field, ImportUnit, JType, Method, Parameter, SourceDestination, SuperClass,
};
use dto_extra::{access_from_availability, ast_import_ref_to_import_unit, ast_jtype_ref_to_jtype};
use my_string::{NuVec, NuVecBuilder};

#[derive(Debug)]
pub enum ParseJavaError {
    Ast(ast::error::AstError),
    Lexer(ast::lexer::LexerError),
}
pub fn load_java(text: &[u8], source: &SourceDestination) -> Result<Vec<Class>, ParseJavaError> {
    let tokens = lexer::lex(text).map_err(ParseJavaError::Lexer)?;
    let parsed = ast::parse_file(&tokens).map_err(ParseJavaError::Ast)?;
    let preprocessed = preprocessor(parsed);

    Ok(load_java_tree(&preprocessed, source))
}

fn preprocessor(ast: AstFile) -> AstFile {
    lombok::preprocessor(ast)
}

#[must_use]
pub fn load_java_tree(ast: &AstFile, source: &SourceDestination) -> Vec<Class> {
    let mut classes = Vec::new();
    let mut imports: Vec<ImportUnit> = Vec::new();
    let mut methods: Vec<Method> = vec![];
    let mut class_path_base: NuVec = NuVec::new_static(b"");
    for t in &ast.top {
        match t {
            AstTopLevel::Package(ast_package) => {
                class_path_base = ast_package.name.value.clone();
                imports.push(ImportUnit::Package(ast_package.name.value.clone()));
            }
            AstTopLevel::Import(ast_import) => {
                imports.push(ast_import_ref_to_import_unit(ast_import));
            }
            AstTopLevel::Method(m) => {
                methods.push(convert_class_method(m, None));
            }
            AstTopLevel::Thing(ast_thing) => {
                classes.extend(thing(source, ast_thing, &class_path_base, &imports, false));
            }
            AstTopLevel::Module(_) => (),
        }
    }
    if let Some(first) = classes.first_mut() {
        first.methods.extend(methods);
        first.imports.extend(imports);
    }
    classes
}

fn thing(
    source: &SourceDestination,
    ast_thing: &AstThing,
    class_path_base: &NuVec,
    imports: &[ImportUnit],
    inner: bool,
) -> Vec<Class> {
    let mut methods: Vec<Method> = vec![];
    let mut fields: Vec<Field> = vec![];
    let mut name = NuVec::new_static(b"");
    let mut super_class = SuperClass::None;
    let mut super_interfaces = vec![];
    let mut access;
    let mut classes = Vec::new();
    match &ast_thing {
        AstThing::Class(class) => {
            access = access_from_availability(&class.availability, Access::Public);
            load_deprecated(&mut access, &class.annotated);
            name.clone_from(&class.name.value);
            methods.extend(
                class
                    .block
                    .constructors
                    .iter()
                    .map(|i| convert_class_constructor(i, class.type_parameters.as_ref())),
            );
            methods.extend(
                class
                    .block
                    .methods
                    .iter()
                    .map(|i| convert_class_method(i, class.type_parameters.as_ref())),
            );
            fields.extend(class.block.variables.iter().map(convert_class_field));
            super_class = match &class.superclass.first() {
                None | Some(AstSuperClass::None | AstSuperClass::JType(_)) => SuperClass::None,
                Some(AstSuperClass::Name(ast_identifier)) => {
                    SuperClass::Name(ast_identifier.value.clone())
                }
            };
            for i in &class.block.inner {
                classes.extend(thing(source, i, class_path_base, imports, true));
            }
        }
        AstThing::Record(record) => {
            access = access_from_availability(&record.availability, Access::Public);
            load_deprecated(&mut access, &record.annotated);
            methods.extend(
                record
                    .block
                    .methods
                    .iter()
                    .map(|i| convert_class_method(i, record.type_parameters.as_ref())),
            );
            fields.extend(record.block.variables.iter().map(convert_class_field));
            super_class = match &record.superclass.first() {
                None | Some(AstSuperClass::None | AstSuperClass::JType(_)) => SuperClass::None,
                Some(AstSuperClass::Name(ast_identifier)) => {
                    SuperClass::Name(ast_identifier.value.clone())
                }
            };
            fields.extend(record.record_entries.entries.iter().map(|i| Field {
                access: Access::empty(),
                name: i.name.value.clone(),
                jtype: ast_jtype_ref_to_jtype(&i.jtype),
                source: None,
            }));
        }
        AstThing::Enumeration(enumeration) => {
            access = access_from_availability(&enumeration.availability, Access::Public);
            access |= Access::Enum;
            load_deprecated(&mut access, &enumeration.annotated);
            name = enumeration.name.value.clone();
            methods.extend(
                enumeration
                    .methods
                    .iter()
                    .map(|i| convert_class_method(i, None)),
            );
            let jtype = JType::Class(enumeration.name.value.clone());
            fields.extend(
                enumeration
                    .variants
                    .iter()
                    .map(|i| convert_enum_variant(i, &jtype)),
            );
            fields.extend(enumeration.variables.iter().map(convert_class_field));
        }
        AstThing::Interface(interface) => {
            access = access_from_availability(&interface.availability, Access::Public);
            load_deprecated(&mut access, &interface.annotated);
            name = interface.name.value.clone();
            if let Some(ext) = &interface.extends {
                super_interfaces.extend(superclass_iter(ext, imports));
            }
            methods.extend(
                interface
                    .methods
                    .iter()
                    .map(|i| convert_interface_method(i, interface.type_parameters.as_ref())),
            );
            methods.extend(
                interface.default_methods.iter().map(|i| {
                    convert_interface_default_method(i, interface.type_parameters.as_ref())
                }),
            );
            fields.extend(interface.constants.iter().map(convert_interface_constant));
        }
        AstThing::Annotation(annotation) => {
            access = access_from_availability(&annotation.availability, Access::Public);
            load_deprecated(&mut access, &annotation.annotated);
            name = annotation.name.value.clone();
            fields.extend(annotation.fields.iter().map(convert_annotation_field));
        }
    }
    let mut class_path = NuVecBuilder::new();
    class_path.extend(class_path_base);
    if inner {
        class_path.push(b'&');
    } else {
        class_path.push(b'.');
    }
    class_path.extend(&name);
    let class_path = class_path.finish();

    classes.push(Class {
        source: source.clone(),
        class_path,
        access,
        super_class,
        super_interfaces,
        imports: imports.to_owned(),
        signature: None,
        name,
        methods,
        fields,
    });
    classes
}

fn load_deprecated(access: &mut Access, annotated: &[AstAnnotated]) {
    if annotated
        .iter()
        .any(|i| i.name.value == "Deprecated" || i.name.value == "java.lang.Deprecated")
    {
        access.insert(Access::Deprecated);
    }
}

fn superclass_iter(ext: &AstExtends, imports: &[ImportUnit]) -> impl Iterator<Item = SuperClass> {
    ext.parameters.iter().filter_map(|i| {
        if let AstJTypeKind::Class(c) = &i.value {
            return imports
                .iter()
                .find_map(|i: &ImportUnit| i.get_imported_class_package(&c.value))
                .map_or_else(
                    || Some(SuperClass::Name(c.value.clone())),
                    |class_path| Some(SuperClass::ClassPath(class_path)),
                );
        }
        None
    })
}

fn convert_class_method(
    m: &AstClassMethod,
    class_type_parameters: Option<&AstTypeParameters>,
) -> Method {
    let mut access = access_from_availability(&m.header.availability, Access::Public);
    load_deprecated(&mut access, &m.header.annotated);
    let type_parameters =
        merge_type_parameters(class_type_parameters, m.header.type_parameters.as_ref());
    let parameters = m
        .header
        .parameters
        .parameters
        .iter()
        .map(|p| Parameter {
            name: Some(p.name.value.clone()),
            jtype: check_type_parameters(&p.jtype, &type_parameters),
        })
        .collect();
    let throws = m.header.throws.as_ref().map_or_else(Vec::new, |t| {
        t.parameters.iter().map(ast_jtype_ref_to_jtype).collect()
    });
    Method {
        access,
        name: Some(m.header.name.value.clone()),
        parameters,
        throws,
        ret: check_type_parameters(&m.header.jtype, &type_parameters),
        source: None,
    }
}

fn merge_type_parameters(
    class_type_parameters: Option<&AstTypeParameters>,
    type_parameters: Option<&AstTypeParameters>,
) -> Vec<AstTypeParameter> {
    let mut out = Vec::new();
    if let Some(t) = class_type_parameters {
        out.extend(t.parameters.clone());
    }
    if let Some(t) = type_parameters {
        out.extend(t.parameters.clone());
    }
    out
}
fn convert_class_constructor(
    m: &AstClassConstructor,
    class_type_parameters: Option<&AstTypeParameters>,
) -> Method {
    let access = access_from_availability(&m.header.availability, Access::Public);
    let type_parameters =
        merge_type_parameters(class_type_parameters, m.header.type_parameters.as_ref());
    let parameters = m
        .header
        .parameters
        .parameters
        .iter()
        .map(|p| Parameter {
            name: Some(p.name.value.clone()),
            jtype: check_type_parameters(&p.jtype, &type_parameters),
        })
        .collect();
    let throws = m.header.throws.as_ref().map_or_else(Vec::new, |t| {
        t.parameters.iter().map(ast_jtype_ref_to_jtype).collect()
    });
    Method {
        access,
        name: None,
        parameters,
        throws,
        ret: JType::Void,
        source: None,
    }
}
fn convert_interface_method(
    m: &AstInterfaceMethod,
    interface_type_parameters: Option<&AstTypeParameters>,
) -> Method {
    let access = access_from_availability(&m.header.availability, Access::Public);
    let type_parameters =
        merge_type_parameters(interface_type_parameters, m.header.type_parameters.as_ref());
    let parameters = m
        .header
        .parameters
        .parameters
        .iter()
        .map(|p| Parameter {
            name: Some(p.name.value.clone()),
            jtype: check_type_parameters(&p.jtype, &type_parameters),
        })
        .collect();
    let throws = m.header.throws.as_ref().map_or_else(Vec::new, |t| {
        t.parameters
            .iter()
            .map(|i| check_type_parameters(i, &type_parameters))
            .collect()
    });
    Method {
        access,
        name: Some(m.header.name.value.clone()),
        parameters,
        throws,
        ret: check_type_parameters(&m.header.jtype, &type_parameters),
        source: None,
    }
}
fn convert_interface_default_method(
    m: &AstInterfaceMethodDefault,
    interface_type_parameters: Option<&AstTypeParameters>,
) -> Method {
    let access = access_from_availability(&m.header.availability, Access::Public);
    let type_parameters =
        merge_type_parameters(interface_type_parameters, m.header.type_parameters.as_ref());
    let parameters = m
        .header
        .parameters
        .parameters
        .iter()
        .map(|p| Parameter {
            name: Some(p.name.value.clone()),
            jtype: check_type_parameters(&p.jtype, &type_parameters),
        })
        .collect();
    let throws = m.header.throws.as_ref().map_or_else(Vec::new, |t| {
        t.parameters
            .iter()
            .map(|i| check_type_parameters(i, &type_parameters))
            .collect()
    });
    Method {
        access,
        name: Some(m.header.name.value.clone()),
        parameters,
        throws,
        ret: check_type_parameters(&m.header.jtype, &type_parameters),
        source: None,
    }
}

fn convert_interface_constant(c: &AstInterfaceConstant) -> Field {
    let mut access = access_from_availability(&c.availability, Access::Public);
    load_deprecated(&mut access, &c.annotated);
    Field {
        access,
        name: c.name.value.clone(),
        jtype: ast_jtype_ref_to_jtype(&c.jtype),
        source: None,
    }
}
fn convert_annotation_field(c: &AstAnnotationField) -> Field {
    let mut access = access_from_availability(&c.availability, Access::Public);
    load_deprecated(&mut access, &c.annotated);
    Field {
        access,
        name: c.name.value.clone(),
        jtype: ast_jtype_ref_to_jtype(&c.jtype),
        source: None,
    }
}
fn convert_class_field(c: &AstClassVariable) -> Field {
    let mut access = access_from_availability(&c.availability, Access::Public);
    load_deprecated(&mut access, &c.annotated);
    let jtype: JType = ast_jtype_ref_to_jtype(&c.jtype);

    Field {
        access,
        jtype,
        name: c.name.value.clone(),
        source: None,
    }
}

fn convert_enum_variant(c: &AstEnumerationVariant, jtype: &JType) -> Field {
    Field {
        access: Access::Public | Access::Enum,
        jtype: jtype.clone(),
        name: c.name.value.clone(),
        source: None,
    }
}

fn check_type_parameters(
    jtype: &ast::types::AstJType,
    type_parameters: &[AstTypeParameter],
) -> JType {
    let jtype: JType = ast_jtype_ref_to_jtype(jtype);

    if let JType::Class(ref p) = jtype
        && type_parameters.iter().any(|i| i.name.value == *p)
    {
        return JType::Parameter(p.to_owned());
    }
    if let JType::Generic(name, params) = jtype {
        let params = params
            .iter()
            .map(|i: &JType| {
                if let JType::Class(p) = i
                    && type_parameters.iter().any(|i| i.name.value == *p)
                {
                    return JType::Parameter(p.to_owned());
                }
                i.clone()
            })
            .collect();
        return JType::Generic(name, params);
    }

    jtype
}

#[cfg(test)]
pub mod tests {
    use dto::SourceDestination;
    use expect_test::expect;

    use super::load_java;

    #[test]
    fn jtype_recognition() {
        let result = load_java(
            include_bytes!("../test/Types.java"),
            &SourceDestination::None,
        );
        let expected = expect![[r#"
            [
                Class {
                    class_path: "a.test.Types",
                    source: None,
                    access: Access(
                        Public,
                    ),
                    imports: [
                        Package(
                            "a.test",
                        ),
                        Class(
                            "java.util.logging.Logger",
                        ),
                        Class(
                            "java.util.List",
                        ),
                        Class(
                            "java.util.Map",
                        ),
                        Class(
                            "java.util.HashMap",
                        ),
                        Package(
                            "a.test",
                        ),
                        Class(
                            "java.util.logging.Logger",
                        ),
                        Class(
                            "java.util.List",
                        ),
                        Class(
                            "java.util.Map",
                        ),
                        Class(
                            "java.util.HashMap",
                        ),
                    ],
                    signature: None,
                    name: "Types",
                    methods: [
                        Method {
                            access: Access(
                                Public | Static,
                            ),
                            name: Some(
                                "main",
                            ),
                            parameters: [
                                Parameter {
                                    name: Some(
                                        "args",
                                    ),
                                    jtype: Array(
                                        Class(
                                            "String",
                                        ),
                                    ),
                                },
                            ],
                            throws: [],
                            ret: Void,
                            source: None,
                        },
                    ],
                    fields: [
                        Field {
                            access: Access(
                                Public,
                            ),
                            name: "LOG",
                            jtype: Class(
                                "Logger",
                            ),
                            source: None,
                        },
                        Field {
                            access: Access(
                                Public,
                            ),
                            name: "IS_ACTIVE",
                            jtype: Boolean,
                            source: None,
                        },
                        Field {
                            access: Access(
                                Public,
                            ),
                            name: "one_byte",
                            jtype: Byte,
                            source: None,
                        },
                        Field {
                            access: Access(
                                Public,
                            ),
                            name: "one_int",
                            jtype: Int,
                            source: None,
                        },
                        Field {
                            access: Access(
                                Public,
                            ),
                            name: "one_short",
                            jtype: Short,
                            source: None,
                        },
                        Field {
                            access: Access(
                                Public,
                            ),
                            name: "one_long",
                            jtype: Long,
                            source: None,
                        },
                        Field {
                            access: Access(
                                Public,
                            ),
                            name: "one_double",
                            jtype: Double,
                            source: None,
                        },
                        Field {
                            access: Access(
                                Public,
                            ),
                            name: "one_float",
                            jtype: Float,
                            source: None,
                        },
                        Field {
                            access: Access(
                                Public,
                            ),
                            name: "one_char",
                            jtype: Char,
                            source: None,
                        },
                        Field {
                            access: Access(
                                Public,
                            ),
                            name: "one_string",
                            jtype: Class(
                                "String",
                            ),
                            source: None,
                        },
                        Field {
                            access: Access(
                                Public,
                            ),
                            name: "one_list",
                            jtype: Generic(
                                "List",
                                [
                                    Class(
                                        "String",
                                    ),
                                ],
                            ),
                            source: None,
                        },
                        Field {
                            access: Access(
                                Public,
                            ),
                            name: "one_map",
                            jtype: Generic(
                                "Map",
                                [
                                    Class(
                                        "Integer",
                                    ),
                                    Class(
                                        "String",
                                    ),
                                ],
                            ),
                            source: None,
                        },
                    ],
                    super_class: None,
                    super_interfaces: [],
                },
            ]
        "#]];
        expected.assert_debug_eq(&result.unwrap());
    }

    #[test]
    fn super_class() {
        let content = b"
package a.test;
public class Test extends AThing { }
        ";
        let result = load_java(content, &SourceDestination::None);
        let expected = expect![[r#"
            [
                Class {
                    class_path: "a.test.Test",
                    source: None,
                    access: Access(
                        Public,
                    ),
                    imports: [
                        Package(
                            "a.test",
                        ),
                        Package(
                            "a.test",
                        ),
                    ],
                    signature: None,
                    name: "Test",
                    methods: [],
                    fields: [],
                    super_class: Name(
                        "AThing",
                    ),
                    super_interfaces: [],
                },
            ]
        "#]];
        expected.assert_debug_eq(&result.unwrap());
    }

    #[test]
    fn generic_type_declare() {
        let content = b"
package a.test;
public class Test {
  public static <T> int add(Collection<T> list, T item){}
}
        ";
        let result = load_java(content, &SourceDestination::None);
        let expected = expect![[r#"
            [
                Class {
                    class_path: "a.test.Test",
                    source: None,
                    access: Access(
                        Public,
                    ),
                    imports: [
                        Package(
                            "a.test",
                        ),
                        Package(
                            "a.test",
                        ),
                    ],
                    signature: None,
                    name: "Test",
                    methods: [
                        Method {
                            access: Access(
                                Public | Static,
                            ),
                            name: Some(
                                "add",
                            ),
                            parameters: [
                                Parameter {
                                    name: Some(
                                        "list",
                                    ),
                                    jtype: Generic(
                                        "Collection",
                                        [
                                            Parameter(
                                                "T",
                                            ),
                                        ],
                                    ),
                                },
                                Parameter {
                                    name: Some(
                                        "item",
                                    ),
                                    jtype: Parameter(
                                        "T",
                                    ),
                                },
                            ],
                            throws: [],
                            ret: Int,
                            source: None,
                        },
                    ],
                    fields: [],
                    super_class: None,
                    super_interfaces: [],
                },
            ]
        "#]];
        expected.assert_debug_eq(&result.unwrap());
    }

    #[test]
    fn thrower() {
        let content = include_bytes!("../test/Thrower.java");
        let result = load_java(content, &SourceDestination::None);
        let expected = expect![[r#"
            [
                Class {
                    class_path: "ch.emilycares.Thrower",
                    source: None,
                    access: Access(
                        Public,
                    ),
                    imports: [
                        Package(
                            "ch.emilycares",
                        ),
                        Class(
                            "java.io.IOException",
                        ),
                        Package(
                            "ch.emilycares",
                        ),
                        Class(
                            "java.io.IOException",
                        ),
                    ],
                    signature: None,
                    name: "Thrower",
                    methods: [
                        Method {
                            access: Access(
                                Public,
                            ),
                            name: Some(
                                "ioThrower",
                            ),
                            parameters: [],
                            throws: [
                                Class(
                                    "IOException",
                                ),
                            ],
                            ret: Void,
                            source: None,
                        },
                        Method {
                            access: Access(
                                Public,
                            ),
                            name: Some(
                                "ioThrower",
                            ),
                            parameters: [
                                Parameter {
                                    name: Some(
                                        "a",
                                    ),
                                    jtype: Int,
                                },
                            ],
                            throws: [
                                Class(
                                    "IOException",
                                ),
                                Class(
                                    "IOException",
                                ),
                            ],
                            ret: Void,
                            source: None,
                        },
                    ],
                    fields: [],
                    super_class: None,
                    super_interfaces: [],
                },
            ]
        "#]];
        expected.assert_debug_eq(&result.unwrap());
    }

    #[test]
    fn interface_constants() {
        let result = load_java(
            include_bytes!("../test/Constants.java"),
            &SourceDestination::None,
        );

        let expected = expect![[r#"
            [
                Class {
                    class_path: "ch.emilycares.Constants",
                    source: None,
                    access: Access(
                        Public,
                    ),
                    imports: [
                        Package(
                            "ch.emilycares",
                        ),
                        Class(
                            "jdk.net.Sockets",
                        ),
                        Class(
                            "java.io.IOException",
                        ),
                        Class(
                            "java.net.Socket",
                        ),
                        Package(
                            "ch.emilycares",
                        ),
                        Class(
                            "jdk.net.Sockets",
                        ),
                        Class(
                            "java.io.IOException",
                        ),
                        Class(
                            "java.net.Socket",
                        ),
                    ],
                    signature: None,
                    name: "Constants",
                    methods: [
                        Method {
                            access: Access(
                                Public,
                            ),
                            name: Some(
                                "display",
                            ),
                            parameters: [],
                            throws: [],
                            ret: Void,
                            source: None,
                        },
                        Method {
                            access: Access(
                                Public,
                            ),
                            name: Some(
                                "createSocket",
                            ),
                            parameters: [
                                Parameter {
                                    name: Some(
                                        "hostname",
                                    ),
                                    jtype: Class(
                                        "String",
                                    ),
                                },
                                Parameter {
                                    name: Some(
                                        "port",
                                    ),
                                    jtype: Int,
                                },
                            ],
                            throws: [
                                Class(
                                    "IOException",
                                ),
                            ],
                            ret: Class(
                                "Socket",
                            ),
                            source: None,
                        },
                    ],
                    fields: [
                        Field {
                            access: Access(
                                Public,
                            ),
                            name: "CONSTANT_A",
                            jtype: Class(
                                "String",
                            ),
                            source: None,
                        },
                        Field {
                            access: Access(
                                Public,
                            ),
                            name: "CONSTANT_B",
                            jtype: Class(
                                "String",
                            ),
                            source: None,
                        },
                        Field {
                            access: Access(
                                Public,
                            ),
                            name: "CONSTANT_C",
                            jtype: Class(
                                "String",
                            ),
                            source: None,
                        },
                    ],
                    super_class: None,
                    super_interfaces: [],
                },
            ]
        "#]];
        expected.assert_debug_eq(&result.unwrap());
    }

    #[test]
    fn interface_base() {
        let result = load_java(
            include_bytes!("../test/InterfaceBase.java"),
            &SourceDestination::None,
        );

        let expected = expect![[r#"
            [
                Class {
                    class_path: "ch.emilycares.InterfaceBase",
                    source: None,
                    access: Access(
                        Public,
                    ),
                    imports: [
                        Package(
                            "ch.emilycares",
                        ),
                        Class(
                            "java.util.function.IntFunction",
                        ),
                        Class(
                            "java.util.stream.Stream",
                        ),
                        Package(
                            "ch.emilycares",
                        ),
                        Class(
                            "java.util.function.IntFunction",
                        ),
                        Class(
                            "java.util.stream.Stream",
                        ),
                    ],
                    signature: None,
                    name: "InterfaceBase",
                    methods: [
                        Method {
                            access: Access(
                                Public,
                            ),
                            name: Some(
                                "mapToObj",
                            ),
                            parameters: [
                                Parameter {
                                    name: Some(
                                        "mapper",
                                    ),
                                    jtype: Generic(
                                        "IntFunction",
                                        [
                                            Parameter(
                                                "U",
                                            ),
                                        ],
                                    ),
                                },
                            ],
                            throws: [],
                            ret: Generic(
                                "Stream",
                                [
                                    Parameter(
                                        "U",
                                    ),
                                ],
                            ),
                            source: None,
                        },
                        Method {
                            access: Access(
                                Public | Static,
                            ),
                            name: Some(
                                "a",
                            ),
                            parameters: [
                                Parameter {
                                    name: Some(
                                        "arg",
                                    ),
                                    jtype: Parameter(
                                        "A",
                                    ),
                                },
                            ],
                            throws: [],
                            ret: Parameter(
                                "A",
                            ),
                            source: None,
                        },
                    ],
                    fields: [],
                    super_class: None,
                    super_interfaces: [],
                },
            ]
        "#]];
        expected.assert_debug_eq(&result.unwrap());
    }

    #[test]
    fn jenum() {
        let result = load_java(
            include_bytes!("../test/Variants.java"),
            &SourceDestination::None,
        );
        let expected = expect![[r#"
            [
                Class {
                    class_path: "ch.emilycares.Variants",
                    source: None,
                    access: Access(
                        Public | Enum,
                    ),
                    imports: [
                        Package(
                            "ch.emilycares",
                        ),
                        Package(
                            "ch.emilycares",
                        ),
                    ],
                    signature: None,
                    name: "Variants",
                    methods: [
                        Method {
                            access: Access(
                                Public,
                            ),
                            name: Some(
                                "getTag",
                            ),
                            parameters: [],
                            throws: [],
                            ret: Class(
                                "String",
                            ),
                            source: None,
                        },
                    ],
                    fields: [
                        Field {
                            access: Access(
                                Public | Enum,
                            ),
                            name: "A",
                            jtype: Class(
                                "Variants",
                            ),
                            source: None,
                        },
                        Field {
                            access: Access(
                                Public | Enum,
                            ),
                            name: "B",
                            jtype: Class(
                                "Variants",
                            ),
                            source: None,
                        },
                        Field {
                            access: Access(
                                Public | Enum,
                            ),
                            name: "C",
                            jtype: Class(
                                "Variants",
                            ),
                            source: None,
                        },
                        Field {
                            access: Access(
                                Private | Final,
                            ),
                            name: "tag",
                            jtype: Class(
                                "String",
                            ),
                            source: None,
                        },
                    ],
                    super_class: None,
                    super_interfaces: [],
                },
            ]
        "#]];
        expected.assert_debug_eq(&result.unwrap());
    }

    #[test]
    fn jannotation() {
        let result = load_java(
            include_bytes!("../test/Annotation.java"),
            &SourceDestination::None,
        );
        let expected = expect![[r#"
            [
                Class {
                    class_path: "ch.emilycares.Annotation",
                    source: None,
                    access: Access(
                        Public,
                    ),
                    imports: [
                        Package(
                            "ch.emilycares",
                        ),
                        Package(
                            "ch.emilycares",
                        ),
                    ],
                    signature: None,
                    name: "Annotation",
                    methods: [],
                    fields: [
                        Field {
                            access: Access(
                                Public,
                            ),
                            name: "value",
                            jtype: Int,
                            source: None,
                        },
                        Field {
                            access: Access(
                                Public,
                            ),
                            name: "text",
                            jtype: Class(
                                "String",
                            ),
                            source: None,
                        },
                    ],
                    super_class: None,
                    super_interfaces: [],
                },
            ]
        "#]];
        expected.assert_debug_eq(&result.unwrap());
    }

    #[test]
    fn everything() {
        let result = load_java(
            include_bytes!("../test/Everything.java"),
            &SourceDestination::None,
        );
        let expected = expect![[r#"
            [
                Class {
                    class_path: "ch.emilycares.Everything",
                    source: None,
                    access: Access(
                        Public,
                    ),
                    imports: [
                        Package(
                            "ch.emilycares",
                        ),
                        Package(
                            "ch.emilycares",
                        ),
                    ],
                    signature: None,
                    name: "Everything",
                    methods: [
                        Method {
                            access: Access(
                                Public,
                            ),
                            name: None,
                            parameters: [],
                            throws: [],
                            ret: Void,
                            source: None,
                        },
                        Method {
                            access: Access(
                                Public,
                            ),
                            name: Some(
                                "method",
                            ),
                            parameters: [],
                            throws: [],
                            ret: Void,
                            source: None,
                        },
                        Method {
                            access: Access(
                                Public,
                            ),
                            name: Some(
                                "public_method",
                            ),
                            parameters: [],
                            throws: [],
                            ret: Void,
                            source: None,
                        },
                        Method {
                            access: Access(
                                Private,
                            ),
                            name: Some(
                                "private_method",
                            ),
                            parameters: [],
                            throws: [],
                            ret: Void,
                            source: None,
                        },
                        Method {
                            access: Access(
                                Public,
                            ),
                            name: Some(
                                "out",
                            ),
                            parameters: [],
                            throws: [],
                            ret: Int,
                            source: None,
                        },
                        Method {
                            access: Access(
                                Public,
                            ),
                            name: Some(
                                "add",
                            ),
                            parameters: [
                                Parameter {
                                    name: Some(
                                        "a",
                                    ),
                                    jtype: Int,
                                },
                                Parameter {
                                    name: Some(
                                        "b",
                                    ),
                                    jtype: Int,
                                },
                            ],
                            throws: [],
                            ret: Int,
                            source: None,
                        },
                        Method {
                            access: Access(
                                Public | Static,
                            ),
                            name: Some(
                                "sadd",
                            ),
                            parameters: [
                                Parameter {
                                    name: Some(
                                        "a",
                                    ),
                                    jtype: Int,
                                },
                                Parameter {
                                    name: Some(
                                        "b",
                                    ),
                                    jtype: Int,
                                },
                            ],
                            throws: [],
                            ret: Int,
                            source: None,
                        },
                    ],
                    fields: [
                        Field {
                            access: Access(
                                Public,
                            ),
                            name: "noprop",
                            jtype: Int,
                            source: None,
                        },
                        Field {
                            access: Access(
                                Public,
                            ),
                            name: "publicproperty",
                            jtype: Int,
                            source: None,
                        },
                        Field {
                            access: Access(
                                Private,
                            ),
                            name: "privateproperty",
                            jtype: Int,
                            source: None,
                        },
                    ],
                    super_class: None,
                    super_interfaces: [],
                },
            ]
        "#]];
        expected.assert_debug_eq(&result.unwrap());
    }

    #[test]
    fn int() {
        let content = b"
package a.test;

import jakarta.inject.Inject;
import jakarta.ws.rs.GET;

import jakarta.ws.rs.Path;

public class Test {
}
 ";
        let result = load_java(content, &SourceDestination::None);

        let expected = expect![[r#"
            [
                Class {
                    class_path: "a.test.Test",
                    source: None,
                    access: Access(
                        Public,
                    ),
                    imports: [
                        Package(
                            "a.test",
                        ),
                        Class(
                            "jakarta.inject.Inject",
                        ),
                        Class(
                            "jakarta.ws.rs.GET",
                        ),
                        Class(
                            "jakarta.ws.rs.Path",
                        ),
                        Package(
                            "a.test",
                        ),
                        Class(
                            "jakarta.inject.Inject",
                        ),
                        Class(
                            "jakarta.ws.rs.GET",
                        ),
                        Class(
                            "jakarta.ws.rs.Path",
                        ),
                    ],
                    signature: None,
                    name: "Test",
                    methods: [],
                    fields: [],
                    super_class: None,
                    super_interfaces: [],
                },
            ]
        "#]];
        expected.assert_debug_eq(&result.unwrap());
    }
    #[test]
    fn super_interfaces() {
        let result = load_java(
            include_bytes!("../test/SuperInterface.java"),
            &SourceDestination::None,
        );
        let expected = expect![[r#"
            [
                Class {
                    class_path: "ch.emilycares.SuperInterface",
                    source: None,
                    access: Access(
                        Public,
                    ),
                    imports: [
                        Package(
                            "ch.emilycares",
                        ),
                        Class(
                            "java.util.Collection",
                        ),
                        Class(
                            "java.util.List",
                        ),
                        Class(
                            "java.util.stream.Stream",
                        ),
                        Class(
                            "java.util.stream.StreamSupport",
                        ),
                        Package(
                            "ch.emilycares",
                        ),
                        Class(
                            "java.util.Collection",
                        ),
                        Class(
                            "java.util.List",
                        ),
                        Class(
                            "java.util.stream.Stream",
                        ),
                        Class(
                            "java.util.stream.StreamSupport",
                        ),
                    ],
                    signature: None,
                    name: "SuperInterface",
                    methods: [
                        Method {
                            access: Access(
                                Public,
                            ),
                            name: Some(
                                "stream",
                            ),
                            parameters: [],
                            throws: [],
                            ret: Generic(
                                "Stream",
                                [
                                    Parameter(
                                        "E",
                                    ),
                                ],
                            ),
                            source: None,
                        },
                    ],
                    fields: [],
                    super_class: None,
                    super_interfaces: [
                        ClassPath(
                            "java.util.Collection",
                        ),
                        ClassPath(
                            "java.util.List",
                        ),
                    ],
                },
            ]
        "#]];
        expected.assert_debug_eq(&result.unwrap());
    }
    #[test]
    fn annotation() {
        let result = load_java(
            include_bytes!("../test/Annotation.java"),
            &SourceDestination::None,
        );
        let expected = expect![[r#"
            [
                Class {
                    class_path: "ch.emilycares.Annotation",
                    source: None,
                    access: Access(
                        Public,
                    ),
                    imports: [
                        Package(
                            "ch.emilycares",
                        ),
                        Package(
                            "ch.emilycares",
                        ),
                    ],
                    signature: None,
                    name: "Annotation",
                    methods: [],
                    fields: [
                        Field {
                            access: Access(
                                Public,
                            ),
                            name: "value",
                            jtype: Int,
                            source: None,
                        },
                        Field {
                            access: Access(
                                Public,
                            ),
                            name: "text",
                            jtype: Class(
                                "String",
                            ),
                            source: None,
                        },
                    ],
                    super_class: None,
                    super_interfaces: [],
                },
            ]
        "#]];
        expected.assert_debug_eq(&result.unwrap());
    }
}
