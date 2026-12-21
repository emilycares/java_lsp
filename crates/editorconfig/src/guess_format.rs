#![deny(clippy::pedantic)]
#![deny(clippy::nursery)]
#![deny(clippy::perf)]
#![deny(clippy::redundant_clone)]
#![deny(clippy::enum_glob_use)]
#![deny(clippy::arithmetic_side_effects)]
#![allow(clippy::missing_errors_doc)]
#![allow(clippy::too_many_lines)]
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
};

use ast::{
    range::GetRange,
    types::{AstClassBlock, AstFile, AstThing, AstTopLevel},
};
use memchr::{memchr, memchr2};

use crate::{EditorConfig, EndOfLine, IndentStyle};

#[must_use]
pub fn guess_format(bytes: &[u8], ast: &AstFile) -> EditorConfig {
    let indent_size = indent_size(ast);
    let line_end = line_end(bytes);

    EditorConfig {
        indent_size,
        indent_style: Some(indent_style(bytes)),
        end_of_line: line_end,
    }
}

pub fn walk_java_files(dir: &Path) -> Option<EditorConfig> {
    let mut dirs = VecDeque::with_capacity(255);
    dirs.push_back(dir.to_path_buf());

    while let Some(dir) = dirs.pop_front() {
        fn callback(p: &PathBuf) -> Option<EditorConfig> {
            let buf = std::fs::read(p).ok()?;
            let tokens = ast::lexer::lex(&buf).ok()?;
            let parsed = ast::parse_file(&tokens).ok()?;
            let o = guess_format(&buf, &parsed);
            if o.indent_size.is_some() && o.indent_style.is_some() && o.end_of_line.is_some() {
                return Some(o);
            }
            None
        }
        if let Ok(Some(out)) = visit_java_files(&dir, &mut dirs, callback) {
            return Some(out);
        }
    }
    None
}

fn visit_java_files(
    dir: &PathBuf,
    dirs: &mut VecDeque<PathBuf>,
    cb: impl Fn(&PathBuf) -> Option<EditorConfig>,
) -> Result<Option<EditorConfig>, std::io::Error> {
    let mut read_dir = std::fs::read_dir(dir)?;
    while let Some(Ok(entry)) = read_dir.next() {
        let ft = entry.file_type()?;
        if ft.is_dir() {
            dirs.push_back(entry.path());
        } else {
            let entry = entry.path();
            if let Some(e) = entry.extension()
                && e == "java"
                && let Some(o) = cb(&entry)
            {
                return Ok(Some(o));
            }
        }
    }
    Ok(None)
}

fn line_end(bytes: &[u8]) -> Option<EndOfLine> {
    match memchr2(b'\r', b'\n', bytes) {
        Some(i) if bytes[i] == b'\n' => Some(EndOfLine::LF),
        Some(i) if bytes.get(i.saturating_add(1)) == Some(&b'\n') => Some(EndOfLine::CRLF),
        Some(_) => Some(EndOfLine::CR),
        None => None,
    }
}

fn indent_style(bytes: &[u8]) -> IndentStyle {
    if memchr(b'\t', bytes).is_some() {
        IndentStyle::Tab
    } else {
        IndentStyle::Space
    }
}

fn indent_size(ast: &AstFile) -> Option<usize> {
    for t in &ast.top {
        match t {
            AstTopLevel::Package(_) | AstTopLevel::Import(_) => (),
            AstTopLevel::Thing(ast_thing) => match &**ast_thing {
                AstThing::Class(ast_class) => {
                    let class_col = ast_class.range.start.col;
                    let first = ident_size_class_block(&ast_class.block);
                    if let Some(first) = first {
                        return Some(calc_indent_size(class_col, first));
                    }
                }
                AstThing::Record(ast_record) => {
                    let record_col = ast_record.range.start.col;
                    let first = ident_size_class_block(&ast_record.block);
                    if let Some(first) = first {
                        return Some(calc_indent_size(record_col, first));
                    }
                }
                AstThing::Interface(ast_interface) => {
                    let interface_col = ast_interface.range.start.col;
                    let first = ast_interface
                        .constants
                        .first()
                        .map(|i| i.range.start.col)
                        .or_else(|| {
                            ast_interface
                                .methods
                                .first()
                                .map(|i| i.range.start.col)
                                .or_else(|| {
                                    ast_interface
                                        .default_methods
                                        .first()
                                        .map(|i| i.range.start.col)
                                })
                        });
                    if let Some(first) = first {
                        return Some(calc_indent_size(interface_col, first));
                    }
                }
                AstThing::Enumeration(ast_enumeration) => {
                    let enumeration_col = ast_enumeration.range.start.col;
                    let first = ast_enumeration
                        .variants
                        .first()
                        .map(|i| i.range.start.col)
                        .or_else(|| {
                            ast_enumeration
                                .methods
                                .first()
                                .map(|i| i.range.start.col)
                                .or_else(|| {
                                    ast_enumeration
                                        .constructors
                                        .first()
                                        .map(|i| i.range.start.col)
                                        .or_else(|| {
                                            ast_enumeration
                                                .static_blocks
                                                .first()
                                                .map(|i| i.range.start.col)
                                                .or_else(|| {
                                                    ast_enumeration
                                                        .blocks
                                                        .first()
                                                        .map(|i| i.range.start.col)
                                                })
                                        })
                                })
                        });
                    if let Some(first) = first {
                        return Some(calc_indent_size(enumeration_col, first));
                    }
                }
                AstThing::Annotation(ast_annotation) => {
                    let annotation_col = ast_annotation.range.start.col;
                    let first = ast_annotation.fields.first().map(|i| i.range.start.col);
                    if let Some(first) = first {
                        return Some(calc_indent_size(annotation_col, first));
                    }
                }
            },
            AstTopLevel::Method(ast_class_method) => {
                let method_col = ast_class_method.range.start.col;
                if let Some(ref block) = ast_class_method.block
                    && let Some(entry) = block.entries.first()
                {
                    let entry_col = entry.get_range().start.col;
                    return Some(calc_indent_size(method_col, entry_col));
                }
            }
            AstTopLevel::Module(ast_module) => {
                let module_col = ast_module.range.start.col;
                let first = ast_module
                    .provides
                    .first()
                    .map(|i| i.range.start.col)
                    .or_else(|| {
                        ast_module
                            .exports
                            .first()
                            .map(|i| i.range.start.col)
                            .or_else(|| {
                                ast_module
                                    .opens
                                    .first()
                                    .map(|i| i.range.start.col)
                                    .or_else(|| {
                                        ast_module.uses.first().map(|i| i.range.start.col).or_else(
                                            || {
                                                ast_module
                                                    .provides
                                                    .first()
                                                    .map(|i| i.range.start.col)
                                                    .or_else(|| {
                                                        ast_module
                                                            .requires
                                                            .first()
                                                            .map(|i| i.range.start.col)
                                                    })
                                            },
                                        )
                                    })
                            })
                    });
                if let Some(first) = first {
                    return Some(calc_indent_size(module_col, first));
                }
            }
        }
    }
    None
}

const fn calc_indent_size(outer: usize, inner: usize) -> usize {
    if outer == 0 {
        inner
    } else {
        inner.saturating_sub(outer)
    }
}

fn ident_size_class_block(block: &AstClassBlock) -> Option<usize> {
    block
        .variables
        .first()
        .map(|i| i.range.start.col)
        .or_else(|| {
            block
                .methods
                .first()
                .map(|i| i.range.start.col)
                .or_else(|| {
                    block
                        .constructors
                        .first()
                        .map(|i| i.range.start.col)
                        .or_else(|| {
                            block
                                .static_blocks
                                .first()
                                .map(|i| i.range.start.col)
                                .or_else(|| block.blocks.first().map(|i| i.range.start.col))
                        })
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use expect_test::expect;

    #[test]
    fn space_two() {
        let content = br#"
import ch.emilycares.test;

public class Huhu {
  private String a = "";
}
"#;

        let tokens = ast::lexer::lex(content).unwrap();
        let parsed = ast::parse_file(&tokens).unwrap();
        let result = guess_format(content, &parsed);
        let extected = expect![[r"
            EditorConfig {
                indent_size: Some(
                    2,
                ),
                indent_style: Some(
                    Space,
                ),
                end_of_line: Some(
                    LF,
                ),
            }
        "]];
        extected.assert_debug_eq(&result);
    }

    #[test]
    fn tab_one() {
        let content =
            b"\nimport ch.emilycares.test;\n\npublic class Huhu {\n\tprivate String a = \"\";\n}\n";

        let tokens = ast::lexer::lex(content).unwrap();
        let parsed = ast::parse_file(&tokens).unwrap();
        let result = guess_format(content, &parsed);
        let extected = expect![[r"
            EditorConfig {
                indent_size: Some(
                    1,
                ),
                indent_style: Some(
                    Tab,
                ),
                end_of_line: Some(
                    LF,
                ),
            }
        "]];
        extected.assert_debug_eq(&result);
    }
}
