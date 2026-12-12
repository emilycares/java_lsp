#![deny(clippy::pedantic)]
#![deny(clippy::nursery)]
#![deny(clippy::perf)]
#![deny(clippy::redundant_clone)]
#![deny(clippy::enum_glob_use)]
#![deny(clippy::arithmetic_side_effects)]
#![allow(clippy::missing_errors_doc)]
#![allow(clippy::too_many_lines)]

use ast::{
    lexer::{PositionToken, Token},
    range::GetRange,
    types::{
        AstAnnotated, AstAnnotatedFieldAssignment, AstAnnotatedFieldValue, AstAnnotatedParameter,
        AstAnnotatedParameterKind, AstAnnotation, AstAnnotationField, AstAvailability,
        AstBaseExpression, AstBlock, AstBlockEntry, AstClass, AstClassBlock, AstClassConstructor,
        AstClassMethod, AstClassVariable, AstEnumeration, AstExpression, AstExpressionIdentifier,
        AstExpressionKind, AstExpressionOperator, AstExpressionOrAnnotated, AstExpressionOrDefault,
        AstFile, AstForContent, AstIdentifier, AstIf, AstIfContent, AstImport, AstImportUnit,
        AstInterface, AstInterfaceConstant, AstInterfaceMethod, AstInterfaceMethodDefault,
        AstJType, AstJTypeKind, AstLambdaRhs, AstMethodHeader, AstMethodParameterFlags,
        AstMethodParameters, AstModule, AstModuleRequiresFlags, AstNewRhs, AstPackage, AstPoint,
        AstRange, AstRecord, AstRecordEntries, AstSuperClass, AstSwitchCaseArrowContent, AstThing,
        AstThingAttributes, AstThrowsDeclaration, AstTopLevel, AstTypeParameters, AstValueNuget,
        AstValuesWithAnnotated, AstVolatileTransient, AstWhileContent,
    },
};
use config::FormatterConfig;
use editorconfig::{EditorConfigFilled, EndOfLine};
use my_string::NuVec;

#[derive(Debug)]
pub enum FormatError {
    NoFormatterSpecified,
    Lexer(ast::lexer::LexerError),
}

#[must_use]
pub fn get_formatter_name(formatter: &FormatterConfig) -> String {
    match formatter {
        FormatterConfig::None => String::from("No formatter"),
        FormatterConfig::Internal => String::from("java_lsp format"),
    }
}

pub fn format(
    formatter: &FormatterConfig,
    ast: &AstFile,
    content: &[u8],
    editorconfig: &EditorConfigFilled,
) -> Result<Vec<u8>, FormatError> {
    match formatter {
        FormatterConfig::None => Err(FormatError::NoFormatterSpecified),
        FormatterConfig::Internal => internal(ast, content, editorconfig),
    }
}

pub fn internal(
    ast: &AstFile,
    content: &[u8],
    editorconfig: &EditorConfigFilled,
) -> Result<Vec<u8>, FormatError> {
    let mut f = Formatter::new(content, editorconfig)?;

    f.insert_comments(AstPoint { line: 1, col: 0 });

    let mut top = ast.top.iter().peekable();

    while let Some(t) = top.next() {
        match t {
            AstTopLevel::Package(p) => write_package(p, &mut f),
            AstTopLevel::Import(ast_import) => write_import(ast_import, &mut f),
            AstTopLevel::Thing(ast_thing) => write_thing(ast_thing, &mut f),
            AstTopLevel::Method(ast_class_method) => write_class_method(ast_class_method, &mut f),
            AstTopLevel::Module(ast_module) => write_module(ast_module, &mut f),
        }
        if let Some(next) = top.peek() {
            let end_line = t.get_range().end.line;
            let next_line = next.get_range().start.line;
            let lns = next_line.saturating_sub(end_line) > 1;
            if lns
                || !matches!(next, AstTopLevel::Import(_))
                || matches!(t, AstTopLevel::Package(_))
            {
                f.new_line();
            }
        } else {
            f.rest_comments();
        }
    }
    Ok(f.buf)
}

struct Formatter<'a> {
    pub with_comments: Vec<PositionToken>,
    pub index: usize,
    pub buf: Vec<u8>,
    pub indent: usize,
    pub space: Vec<u8>,
    pub ln: &'a [u8],
}

impl Formatter<'_> {
    pub fn new(content: &[u8], editorconfig: &EditorConfigFilled) -> Result<Self, FormatError> {
        let with_comments = ast::lexer::lex_v::<true>(content).map_err(FormatError::Lexer)?;
        let space = if matches!(editorconfig.indent_style, editorconfig::IndentStyle::Space) {
            b" ".repeat(editorconfig.indent_size)
        } else {
            b"\t".to_vec()
        };
        Ok(Self {
            with_comments,
            index: 0,
            buf: Vec::with_capacity(content.len()),
            indent: 0,
            space,
            ln: match editorconfig.end_of_line {
                EndOfLine::LF => b"\n",
                EndOfLine::CRLF => b"\r\n",
                EndOfLine::CR => b"\r",
            },
        })
    }

    #[inline]
    fn write_indent(&mut self) {
        for _ in 0..self.indent {
            self.buf.extend(&self.space);
        }
    }

    pub fn insert_comments(&mut self, up_to: AstPoint) {
        while let Some(t) = self.with_comments.get(self.index) {
            let pos = t.start_point();
            if pos >= up_to {
                break;
            }
            match &t.token {
                Token::LineComment(l) => {
                    if let Some(prev) = self.with_comments.get(self.index.saturating_sub(1))
                        && t.line != prev.line
                    {
                        for _ in 0..self.indent {
                            self.buf.extend(&self.space);
                        }
                    }
                    self.buf.extend_from_slice(b"//");
                    extend_nuvec(&mut self.buf, l);
                    self.new_line();
                }
                Token::BlockComment(c, _) => {
                    if let Some(prev) = self.with_comments.get(self.index.saturating_sub(1))
                        && t.line != prev.line
                    {
                        for _ in 0..self.indent {
                            self.buf.extend(&self.space);
                        }
                    }
                    self.buf.extend_from_slice(b"/*");
                    extend_nuvec(&mut self.buf, c);
                    self.buf.extend_from_slice(b"*/");
                    self.insert_line_or_space();
                }
                _ => {}
            }
            self.index = self.index.saturating_add(1);
        }
    }

    pub fn rest_comments(&mut self) {
        while let Some(t) = self.with_comments.get(self.index) {
            match &t.token {
                Token::LineComment(l) => {
                    if let Some(prev) = self.with_comments.get(self.index.saturating_sub(1))
                        && t.line != prev.line
                    {
                        for _ in 0..self.indent {
                            self.buf.extend(&self.space);
                        }
                    }
                    self.buf.extend_from_slice(b"//");
                    extend_nuvec(&mut self.buf, l);
                    self.new_line();
                }
                Token::BlockComment(c, _) => {
                    if let Some(prev) = self.with_comments.get(self.index.saturating_sub(1))
                        && t.line != prev.line
                    {
                        for _ in 0..self.indent {
                            self.buf.extend(&self.space);
                        }
                    }
                    self.buf.extend_from_slice(b"/*");
                    extend_nuvec(&mut self.buf, c);
                    self.buf.extend_from_slice(b"*/");
                    self.insert_line_or_space();
                }
                _ => {}
            }
            self.index = self.index.saturating_add(1);
        }
    }

    pub fn has_comments(&self, up_to: AstPoint) -> bool {
        let mut idx = self.index;
        while let Some(t) = self.with_comments.get(idx) {
            let pos = t.start_point();
            if pos >= up_to {
                break;
            }
            match &t.token {
                Token::LineComment(_) | Token::BlockComment(_, _) => {
                    return true;
                }
                _ => {}
            }
            idx = idx.saturating_add(1);
        }
        false
    }

    pub fn write_with_comments(&mut self, up_to: AstPoint, content: &[u8]) {
        self.insert_comments(up_to);
        self.buf.extend_from_slice(content);
    }

    pub fn write_with_comments_nu(&mut self, up_to: AstPoint, content: &NuVec) {
        self.insert_comments(up_to);
        extend_nuvec(&mut self.buf, content);
    }

    pub fn write_identifier(&mut self, ident: &AstIdentifier) {
        self.write_with_comments(ident.range.start, ident.value.as_bytes());
    }

    pub fn write(&mut self, content: &[u8]) {
        self.buf.extend_from_slice(content);
    }

    pub fn insert_line_or_space(&mut self) -> bool {
        let last_line = self.with_comments.get(self.index).map(|t| t.line);
        let next_line = self
            .with_comments
            .get(self.index.saturating_add(1))
            .map(|t| t.line);
        if last_line == next_line {
            self.buf.push(b' ');
            false
        } else {
            self.new_line();
            true
        }
    }

    pub fn insert_new_lines(&mut self, end_line: usize, next_line: usize) {
        let lns = next_line.saturating_sub(end_line) > 1;
        if lns {
            self.new_line();
        }
    }

    #[inline]
    fn new_line(&mut self) {
        self.buf.extend(self.ln);
    }

    pub fn end_line_comments(&mut self, range: &AstRange) {
        let line = range.end.line;
        while let Some(t) = self.with_comments.get(self.index)
            && t.end_point().line == line
        {
            match &t.token {
                Token::LineComment(l) => {
                    self.buf.extend_from_slice(b" //");
                    extend_nuvec(&mut self.buf, l);
                    self.index = self.index.saturating_add(1);
                }
                Token::BlockComment(c, _) => {
                    self.buf.extend_from_slice(b" /*");
                    extend_nuvec(&mut self.buf, c);
                    self.buf.extend_from_slice(b"*/");
                    self.index = self.index.saturating_add(1);
                }
                _ => {
                    self.index = self.index.saturating_add(1);
                }
            }
        }
    }
    pub fn end_line_comments_before(&mut self, point: &AstPoint) {
        let line = point.line;
        while let Some(t) = self.with_comments.get(self.index)
            && t.end_point().line < line
        {
            match &t.token {
                Token::LineComment(l) => {
                    self.buf.extend_from_slice(b" //");
                    extend_nuvec(&mut self.buf, l);
                    self.index = self.index.saturating_add(1);
                }
                Token::BlockComment(c, _) => {
                    self.buf.extend_from_slice(b" /*");
                    extend_nuvec(&mut self.buf, c);
                    self.buf.extend_from_slice(b"*/");
                    self.index = self.index.saturating_add(1);
                }
                _ => {
                    self.index = self.index.saturating_add(1);
                }
            }
        }
    }
    pub fn end_line_comments_end(&mut self, point: &AstPoint) {
        let line = point.line;
        while let Some(t) = self.with_comments.get(self.index)
            && t.end_point().line <= line
        {
            match &t.token {
                Token::LineComment(l) => {
                    self.buf.extend_from_slice(b" //");
                    extend_nuvec(&mut self.buf, l);
                    self.index = self.index.saturating_add(1);
                }
                Token::BlockComment(c, _) => {
                    self.buf.extend_from_slice(b" /*");
                    extend_nuvec(&mut self.buf, c);
                    self.buf.extend_from_slice(b"*/");
                    self.index = self.index.saturating_add(1);
                }
                _ => {
                    self.index = self.index.saturating_add(1);
                }
            }
        }
    }

    pub fn before_line_comments(&mut self, range: &AstRange) {
        let line = range.start.line;
        while let Some(t) = self.with_comments.get(self.index)
            && t.start_point().line < line
        {
            match &t.token {
                Token::LineComment(l) => {
                    for _ in 0..self.indent {
                        self.buf.extend(&self.space);
                    }
                    self.buf.extend_from_slice(b"//");
                    extend_nuvec(&mut self.buf, l);
                    self.index = self.index.saturating_add(1);
                }
                Token::BlockComment(c, _) => {
                    self.buf.extend_from_slice(b" /*");
                    extend_nuvec(&mut self.buf, c);
                    self.buf.extend_from_slice(b"*/");
                    self.index = self.index.saturating_add(1);
                }
                _ => {
                    self.index = self.index.saturating_add(1);
                    break;
                }
            }
        }
    }

    pub const fn indent_push(&mut self) {
        self.indent = self.indent.saturating_add(1);
    }
    pub const fn indent_pop(&mut self) {
        self.indent = self.indent.saturating_sub(1);
    }
}

fn extend_nuvec(out: &mut Vec<u8>, v: &NuVec) {
    match v {
        NuVec::Inline { buf, .. } => {
            out.extend(&buf[..v.len()]);
        }
        NuVec::Static(items) => {
            out.extend(*items);
        }
        NuVec::Heap(items) => {
            out.extend(items);
        }
    }
}

fn write_package(p: &AstPackage, f: &mut Formatter) {
    f.insert_comments(p.range.end);
    write_annotated_list(&p.annotated, f);
    f.write(b"package ");
    f.write_identifier(&p.name);
    f.write(b";");
    f.new_line();
}

fn write_annotated_list(p: &[AstAnnotated], f: &mut Formatter) {
    for ann in p {
        f.write_indent();
        write_annotation(ann, f);
        f.end_line_comments_end(&ann.range.end);
        f.new_line();
    }
}
fn write_annotated_list_inline(p: &[AstAnnotated], f: &mut Formatter) {
    for ann in p {
        write_annotation(ann, f);
        f.buf.push(b' ');
    }
}

fn write_annotated_list_inline_no_trailing_space(p: &[AstAnnotated], f: &mut Formatter) {
    let mut it = p.iter().peekable();
    while let Some(ann) = it.next() {
        write_annotation(ann, f);
        if it.peek().is_some() {
            f.buf.push(b' ');
        }
    }
}

fn write_annotation(ann: &AstAnnotated, f: &mut Formatter) {
    f.insert_comments(ann.range.end);
    f.buf.push(b'@');
    f.write_identifier(&ann.name);
    match &ann.parameters {
        AstAnnotatedParameterKind::None => {}
        AstAnnotatedParameterKind::Parameter(params) => write_annotation_parameters(params, f),
        AstAnnotatedParameterKind::Array(values) => {
            f.write(b"(");
            write_values_with_annotated(values, f);
            f.write(b")");
        }
    }
}

fn write_annotation_parameters(params: &[AstAnnotatedParameter], f: &mut Formatter) {
    let nl = if params.len() > 1 {
        let param_range = if let Some(first) = params.first()
            && let Some(last) = params.last()
        {
            AstRange {
                start: first.get_range().start,
                end: last.get_range().end,
            }
        } else {
            AstRange::default()
        };
        param_range.start.line != param_range.end.line
    } else {
        false
    };
    f.write(b"(");
    if nl {
        f.indent_push();
    }
    for (i, param) in params.iter().enumerate() {
        if i > 0 {
            f.write(b",");
        }
        if nl {
            f.new_line();
            f.insert_comments(param.get_range().start);
            f.write_indent();
        } else if i > 0 {
            f.write(b" ");
            f.insert_comments(param.get_range().start);
        }
        write_annotation_parameter(param, f);
    }
    if nl {
        f.new_line();
        f.write_indent();
        f.indent_pop();
    }
    f.write(b")");
}

fn write_annotation_parameter(param: &AstAnnotatedParameter, f: &mut Formatter) {
    match param {
        AstAnnotatedParameter::Expression(expr) => {
            write_expression(expr, f);
        }
        AstAnnotatedParameter::NamedExpression {
            name, expression, ..
        } => {
            f.write_identifier(name);
            f.write(b" = ");
            write_expression(expression, f);
        }
        AstAnnotatedParameter::Annotated(ann) => {
            write_annotation(ann, f);
        }
        AstAnnotatedParameter::NamedArray { name, values, .. } => {
            f.write_identifier(name);
            f.write(b" = ");
            write_values_with_annotated(values, f);
        }
        AstAnnotatedParameter::NamedAnnotated {
            name, annotated, ..
        } => {
            f.write_identifier(name);
            f.write(b" = ");
            write_annotation(annotated, f);
        }
    }
}

fn write_values_with_annotated(values: &AstValuesWithAnnotated, f: &mut Formatter) {
    let nl = if values.values.len() > 1 {
        let values_range = if let Some(first) = values.values.first()
            && let Some(last) = values.values.last()
        {
            AstRange {
                start: first.get_range().start,
                end: last.get_range().end,
            }
        } else {
            AstRange::default()
        };
        values_range.start.line != values_range.end.line
    } else {
        false
    };
    f.write(b"{");
    if nl {
        f.indent_push();
    } else {
        f.buf.push(b' ');
    }
    for (i, v) in values.values.iter().enumerate() {
        if i > 0 {
            f.write(b",");
        }
        if nl {
            f.new_line();
            f.insert_comments(v.get_range().start);
            f.write_indent();
        } else if i > 0 {
            f.write(b" ");
            f.insert_comments(v.get_range().start);
        }
        match v {
            AstExpressionOrAnnotated::Expression(expr) => write_expression(expr, f),
            AstExpressionOrAnnotated::Annotated(ann) => write_annotation(ann, f),
        }
    }
    if nl {
        f.new_line();
        f.write_indent();
        f.indent_pop();
    } else {
        f.buf.push(b' ');
    }
    f.write(b"}");
}

fn write_expression(expr: &[AstExpressionKind], f: &mut Formatter) {
    let mut is_large = false;
    let range = expr.get_range();
    if range.start.line != range.end.line {
        let mut contains_lambda = false;
        for e in expr {
            if matches!(e, AstExpressionKind::Lambda(_)) {
                contains_lambda = true;
            }
        }
        if !contains_lambda {
            let ops = expr
                .iter()
                .filter_map(|i| {
                    if let AstExpressionKind::Base(b) = i {
                        return Some(b);
                    }
                    None
                })
                .filter(|i| {
                    matches!(
                        i.operator,
                        AstExpressionOperator::VerticalBarVerticalBar(_)
                            | AstExpressionOperator::AmpersandAmpersand(_)
                            | AstExpressionOperator::Plus(_)
                            | AstExpressionOperator::Minus(_)
                            | AstExpressionOperator::Dot(_)
                    )
                })
                .count();
            is_large = ops != 1;
        }
        if !is_large {
            let expanded_values = expr
                .iter()
                .filter_map(|i| {
                    if let AstExpressionKind::Base(b) = i {
                        return Some(b);
                    }
                    None
                })
                .filter_map(|i| i.values.clone())
                .filter(|i| !values_contains_single_lambda(&i.values))
                .any(|i| i.range.start.line != i.range.end.line);
            if expanded_values {
                is_large = true;
            }
        }
    }

    let dot = !expr
        .iter()
        .filter_map(|i| {
            if let AstExpressionKind::Base(b) = i {
                return Some(b);
            }
            None
        })
        .any(|i| {
            matches!(
                i.operator,
                AstExpressionOperator::VerticalBarVerticalBar(_)
                    | AstExpressionOperator::AmpersandAmpersand(_)
                    | AstExpressionOperator::Plus(_)
                    | AstExpressionOperator::Minus(_)
            )
        });

    if is_large {
        f.indent_push();
    }

    let mut minus_with_space = false;

    let mut iter = expr.iter().enumerate().peekable();
    while let Some((nth, k)) = iter.next() {
        let could_be_cast = could_be_cast(&mut iter, k);
        write_expression_kind(k, f, is_large, dot, nth, minus_with_space);
        if could_be_cast {
            f.write(b" ");
        }

        if let AstExpressionKind::Base(AstBaseExpression {
            operator, ident, ..
        }) = k
        {
            if let Some(AstExpressionIdentifier::Identifier(ident)) = ident
                && ident.value == "e"
                && let Some(prev) = expr.get(nth.saturating_sub(1))
                && let AstExpressionKind::Base(AstBaseExpression { ident, .. }) = prev
                && let Some(AstExpressionIdentifier::Nuget(nuget)) = ident
                && matches!(
                    nuget,
                    AstValueNuget::Float(_) | AstValueNuget::Double(_) | AstValueNuget::Int(_)
                )
            {
                minus_with_space = false;
            } else {
                minus_with_space = !matches!(
                    operator,
                    AstExpressionOperator::Gt(_)
                        | AstExpressionOperator::Ge(_)
                        | AstExpressionOperator::GtGtEq(_)
                        | AstExpressionOperator::GtGtGtEq(_)
                        | AstExpressionOperator::Le(_)
                        | AstExpressionOperator::Lt(_)
                        | AstExpressionOperator::LtLtEq(_)
                        | AstExpressionOperator::LtLtLtEq(_)
                        | AstExpressionOperator::QuestionMark(_)
                        | AstExpressionOperator::Colon(_)
                        | AstExpressionOperator::Equal(_)
                        | AstExpressionOperator::Assign(_)
                        | AstExpressionOperator::NotEqual(_)
                );
            }
        } else {
            minus_with_space = true;
        }
    }
    if is_large {
        f.indent_pop();
    }
}

fn could_be_cast(
    iter: &mut std::iter::Peekable<std::iter::Enumerate<std::slice::Iter<'_, AstExpressionKind>>>,
    k: &AstExpressionKind,
) -> bool {
    if let AstExpressionKind::Base(AstBaseExpression {
        values: Some(values),
        ..
    }) = k
        && values.values.len() == 1
    {
        iter.peek().is_some_and(|peek| -> bool {
            if let AstExpressionKind::Base(AstBaseExpression { operator, .. }) = peek.1
                && !matches!(operator, AstExpressionOperator::None)
            {
                return false;
            }

            let e = k.get_range().end;
            let n = peek.1.get_range().start;
            if e.line == n.line {
                let space = n.col.saturating_sub(e.col);
                space > 0
            } else {
                false
            }
        })
    } else {
        false
    }
}

fn write_expression_kind(
    kind: &AstExpressionKind,
    f: &mut Formatter,
    is_large: bool,
    dot: bool,
    nth: usize,
    minus_with_space: bool,
) {
    match kind {
        AstExpressionKind::Base(base) => {
            if let Some(ident) = &base.ident {
                write_expression_identifier(ident, f);
            }
            if let Some(values) = &base.values {
                f.write(b"(");
                write_expression_parameters(&values.values, f);
                f.write(b")");
            }
            write_expression_operator(&base.operator, f, is_large, dot, nth, minus_with_space);
        }
        AstExpressionKind::JType(jtype_expr) => {
            write_jtype(&jtype_expr.jtype, f);
        }
        AstExpressionKind::Array(values) => {
            let nl = if values.values.len() > 1 {
                let range = if let Some(first) = values.values.first()
                    && let Some(last) = values.values.last()
                {
                    AstRange {
                        start: first.get_range().start,
                        end: last.get_range().end,
                    }
                } else {
                    AstRange::default()
                };
                range.start.line != range.end.line
            } else {
                false
            };
            f.write(b"{");
            if !nl {
                f.buf.push(b' ');
            }
            for (i, expr) in values.values.iter().enumerate() {
                if i > 0 {
                    f.write(b",");
                }
                if nl {
                    f.new_line();
                    f.insert_comments(expr.get_range().start);
                    f.write_indent();
                } else if i > 0 {
                    f.write(b" ");
                    f.insert_comments(expr.get_range().start);
                }
                write_expression(expr, f);
            }
            if nl {
                f.new_line();
                f.write_indent();
            } else {
                f.buf.push(b' ');
            }
            f.write(b"}");
        }
        AstExpressionKind::Generics(generics) => {
            f.write(b"<");
            for (i, jtype) in generics.jtypes.iter().enumerate() {
                if i > 0 {
                    f.write(b", ");
                }
                write_jtype(jtype, f);
            }
            f.write(b">");
        }
        AstExpressionKind::InstanceOf(instanceof) => {
            f.write(b" instanceof ");
            if instanceof.availability.contains(AstAvailability::Final) {
                f.write(b"final ");
            }
            write_annotated_list(&instanceof.annotated, f);
            write_jtype(&instanceof.jtype, f);
            if let Some(var) = &instanceof.variable {
                f.buf.push(b' ');
                f.write_identifier(var);
            }
        }
        AstExpressionKind::Lambda(lambda) => {
            let has_brace = lambda.parameters.values.len() != 1;
            if has_brace {
                f.write(b"(");
            }
            for (i, param) in lambda.parameters.values.iter().enumerate() {
                if i > 0 {
                    f.write(b", ");
                }
                if let Some(jtype) = &param.jtype {
                    write_jtype(jtype, f);
                    f.buf.push(b' ');
                }
                f.write_identifier(&param.name);
            }
            if has_brace {
                f.write(b")");
            }
            f.write(b" -> ");
            match &lambda.rhs {
                AstLambdaRhs::None => {}
                AstLambdaRhs::Expr(expr) => write_expression(expr, f),
                AstLambdaRhs::Block(block) => write_block(block, f),
            }
        }
        AstExpressionKind::NewClass(new_class) => {
            f.write(b"new ");
            write_jtype(&new_class.jtype, f);
            match new_class.rhs.as_ref() {
                AstNewRhs::None => {}
                AstNewRhs::Parameters(_range, exprs) => {
                    f.write(b"(");
                    write_expression_parameters(exprs, f);
                    f.write(b")");
                }
                AstNewRhs::ParametersAndBlock(_range, exprs, block) => {
                    f.write(b"(");
                    write_expression_parameters(exprs, f);
                    f.write(b")");
                    f.write(b" ");
                    write_class_block_braced(block, f);
                }
                AstNewRhs::ArrayParameters(param_groups) => {
                    for group in param_groups {
                        f.write(b"[");
                        write_expression_parameters(group, f);
                        f.write(b"]");
                    }
                }
                AstNewRhs::Array(values) => {
                    f.write(b"{");
                    write_expression_parameters(&values.values, f);
                    f.write(b"}");
                }
                AstNewRhs::Block(block) => {
                    f.buf.push(b' ');
                    write_class_block_braced(block, f);
                }
            }
        }
        AstExpressionKind::InlineSwitch(switch) => {
            f.write(b"switch ");
            f.write(b"(");
            write_expression(&switch.check, f);
            f.write(b")");
            f.buf.push(b' ');
            write_block(&switch.block, f);
        }
    }
}

fn write_expression_parameters(exprs: &[Vec<AstExpressionKind>], f: &mut Formatter<'_>) {
    let range = exprs.get_range();
    let mut nl = range.start.line != range.end.line;
    if nl && values_contains_single_lambda(exprs) {
        nl = false;
    }
    let mut last = None;
    for (i, expr) in exprs.iter().enumerate() {
        if i > 0 {
            f.write(b",");
        }
        if nl {
            if let Some(last) = &last {
                f.end_line_comments(last);
            }
            f.new_line();
            f.insert_comments(expr.get_range().start);
            f.write_indent();
        } else if i > 0 {
            f.write(b" ");
            f.insert_comments(expr.get_range().start);
        }
        write_expression(expr, f);
        last = Some(expr.get_range());
    }
    if nl {
        if let Some(last) = &last {
            f.end_line_comments(last);
        }
        f.new_line();
        f.write_indent();
    }
}

fn values_contains_single_lambda(exprs: &[Vec<AstExpressionKind>]) -> bool {
    if exprs.len() == 1 {
        let f = exprs.iter().flatten().next();
        if matches!(f, Some(AstExpressionKind::Lambda(_))) {
            return true;
        }
    }
    false
}

fn write_jtype(jtype: &AstJType, f: &mut Formatter) {
    write_annotated_list_inline(&jtype.annotated, f);
    match &jtype.value {
        AstJTypeKind::Void => {
            f.write_with_comments(jtype.range.start, b"void");
        }
        AstJTypeKind::Byte => {
            f.write_with_comments(jtype.range.start, b"byte");
        }
        AstJTypeKind::Char => {
            f.write_with_comments(jtype.range.start, b"char");
        }
        AstJTypeKind::Double => {
            f.write_with_comments(jtype.range.start, b"double");
        }
        AstJTypeKind::Float => {
            f.write_with_comments(jtype.range.start, b"float");
        }
        AstJTypeKind::Int => {
            f.write_with_comments(jtype.range.start, b"int");
        }
        AstJTypeKind::Long => {
            f.write_with_comments(jtype.range.start, b"long");
        }
        AstJTypeKind::Short => {
            f.write_with_comments(jtype.range.start, b"short");
        }
        AstJTypeKind::Boolean => {
            f.write_with_comments(jtype.range.start, b"boolean");
        }
        AstJTypeKind::Wildcard => {
            f.buf.extend(b"?");
        }
        AstJTypeKind::WildcardImplements(j) => {
            f.write_with_comments(jtype.range.start, b"? implements ");
            write_jtype(j, f);
        }
        AstJTypeKind::WildcardExtends(j) => {
            f.write_with_comments(jtype.range.start, b"? extends ");
            write_jtype(j, f);
        }
        AstJTypeKind::WildcardSuper(j) => {
            f.write_with_comments(jtype.range.start, b"? super ");
            write_jtype(j, f);
        }
        AstJTypeKind::Var => {
            f.write_with_comments(jtype.range.start, b"var");
        }
        AstJTypeKind::Class(ident) | AstJTypeKind::ClassOrPackage(ident) => {
            f.write_identifier(ident);
        }
        AstJTypeKind::Array(inner) => {
            write_jtype(inner, f);
            f.write(b"[");
            f.write(b"]");
        }
        AstJTypeKind::Generic(ident, types) => {
            f.buf.extend(ident.value.as_bytes());
            // f.write_identifier(ident);
            f.write(b"<");
            for (i, t) in types.iter().enumerate() {
                if i > 0 {
                    f.write(b", ");
                }
                write_jtype(t, f);
            }
            f.write(b">");
        }
        AstJTypeKind::Access { base, inner } => {
            write_jtype(base, f);
            f.write(b".");
            write_jtype(inner, f);
        }
    }
}

fn write_availability(availability: &AstAvailability, f: &mut Formatter) {
    if availability.contains(AstAvailability::Public) {
        f.buf.extend(b"public ");
    }
    if availability.contains(AstAvailability::Protected) {
        f.buf.extend(b"protected ");
    }
    if availability.contains(AstAvailability::Private) {
        f.buf.extend(b"private ");
    }
    if availability.contains(AstAvailability::Abstract) {
        f.buf.extend(b"abstract ");
    }
    if availability.contains(AstAvailability::Static) {
        f.buf.extend(b"static ");
    }
    if availability.contains(AstAvailability::Final) {
        f.buf.extend(b"final ");
    }
    if availability.contains(AstAvailability::Synchronized) {
        f.buf.extend(b"synchronized ");
    }
    if availability.contains(AstAvailability::Native) {
        f.buf.extend(b"native ");
    }
}

fn write_expr_or_value(eov: Option<&AstExpression>, formatter: &mut Formatter) {
    match eov {
        None => {}
        Some(expr) => write_expression(expr, formatter),
    }
}

fn write_block(block: &AstBlock, f: &mut Formatter) {
    if block.entries.is_empty() && !f.has_comments(block.range.end) {
        f.buf.extend_from_slice(b"{}");
        return;
    }
    f.buf.push(b'{');
    f.end_line_comments_end(&block.range.start);
    f.new_line();
    f.indent_push();
    if block.entries.is_empty() {
        f.insert_comments(block.range.end);
    } else {
        let base_indent = f.indent;
        let mut entries = block.entries.iter().peekable();
        let contains_case = block.entries.iter().any(|i| {
            matches!(
                i,
                AstBlockEntry::SwitchCase(_)
                    | AstBlockEntry::SwitchDefault(_)
                    | AstBlockEntry::SwitchCaseArrowType(_)
                    | AstBlockEntry::SwitchCaseArrowValues(_)
                    | AstBlockEntry::SwitchCaseArrowDefault(_)
            )
        });
        let mut before_if_entry = false;
        while let Some(entry) = entries.next() {
            let next_if = matches!(
                entries.peek(),
                Some(AstBlockEntry::If(AstIf::Else { .. } | AstIf::ElseIf { .. }))
            );
            if contains_case {
                if matches!(
                    entry,
                    AstBlockEntry::SwitchCase(_)
                        | AstBlockEntry::SwitchDefault(_)
                        | AstBlockEntry::SwitchCaseArrowType(_)
                        | AstBlockEntry::SwitchCaseArrowValues(_)
                        | AstBlockEntry::SwitchCaseArrowDefault(_)
                ) {
                    f.indent = base_indent;
                } else {
                    f.indent = base_indent.saturating_add(1);
                }
            }
            write_block_entry(entry, f, true, true, next_if, true, before_if_entry);
            if let Some(next) = entries.peek() {
                f.insert_new_lines(entry.get_range().end.line, next.get_range().start.line);
            }
            before_if_entry = calc_before_if_entry(entry);
        }
        if contains_case {
            f.indent = base_indent;
        }
    }
    f.insert_comments(block.range.end);
    f.indent_pop();
    f.write_indent();
    f.buf.push(b'}');
}

const fn calc_before_if_entry(entry: &AstBlockEntry) -> bool {
    match entry {
        AstBlockEntry::If(
            AstIf::If { content, .. } | AstIf::ElseIf { content, .. } | AstIf::Else { content, .. },
        ) => matches!(content, AstIfContent::BlockEntry(_)),
        _ => false,
    }
}
#[allow(clippy::fn_params_excessive_bools)]
fn write_block_entry(
    entry: &AstBlockEntry,
    f: &mut Formatter,
    around: bool,
    indent: bool,
    next_if: bool,
    new_line: bool,
    before_if_entry: bool,
) {
    f.insert_comments(entry.get_range().start);
    match entry {
        AstBlockEntry::Semicolon(_) => {
            if indent {
                f.write_indent();
            }
            f.write(b";");
            if around && new_line {
                f.new_line();
            }
        }
        AstBlockEntry::Return(ret) => {
            if indent {
                f.write_indent();
            }
            f.write(b"return");
            if ret.expression.is_some() {
                f.buf.push(b' ');
                write_expr_or_value(ret.expression.as_ref(), f);
            }
            f.buf.push(b';');
            f.end_line_comments(&ret.range);
            if new_line {
                f.new_line();
            }
        }
        AstBlockEntry::Yield(yl) => {
            if indent {
                f.write_indent();
            }
            f.write(b"yield");
            if yl.expression.is_some() {
                f.buf.push(b' ');
                write_expr_or_value(yl.expression.as_ref(), f);
            }
            if around {
                f.buf.push(b';');
                f.end_line_comments(&yl.range);
                if new_line {
                    f.new_line();
                }
            }
        }
        AstBlockEntry::Throw(throw) => {
            if indent {
                f.write_indent();
            }
            f.write(b"throw ");
            write_expression(&throw.expression, f);
            if around {
                f.buf.push(b';');
                f.end_line_comments(&throw.range);
                if new_line {
                    f.new_line();
                }
            }
        }
        AstBlockEntry::Break(br) => {
            if indent {
                f.write_indent();
            }
            f.write(b"break");
            if let Some(label) = &br.label {
                f.buf.push(b' ');
                f.write_identifier(label);
            }
            if around {
                f.buf.push(b';');
                f.end_line_comments(&br.range);
                if new_line {
                    f.new_line();
                }
            }
        }
        AstBlockEntry::Continue(cont) => {
            if indent {
                f.write_indent();
            }
            f.write(b"continue");
            if let Some(label) = &cont.label {
                f.buf.push(b' ');
                f.write_identifier(label);
            }
            if around {
                f.buf.push(b';');
                f.end_line_comments(&cont.range);
                if new_line {
                    f.new_line();
                }
            }
        }
        AstBlockEntry::Assert(assert) => {
            if indent {
                f.write_indent();
            }
            f.write(b"assert ");
            f.indent_push();
            write_expression(&assert.expression, f);
            f.indent_pop();
            if around {
                f.write(b";");
                f.end_line_comments(&assert.range);
                if new_line {
                    f.new_line();
                }
            }
        }
        AstBlockEntry::Expression(expr) => {
            if indent {
                f.write_indent();
            }
            write_expression(&expr.value, f);
            if around {
                f.buf.push(b';');
                f.end_line_comments(&expr.range);
            }
            if around && new_line {
                f.new_line();
            }
        }
        AstBlockEntry::Variable(vars) if !vars.is_empty() => {
            write_annotated_list(&vars[0].annotated, f);
            if indent {
                f.write_indent();
            }
            if vars[0].fin {
                f.write(b"final ");
            }
            write_jtype(&vars[0].jtype, f);
            f.buf.push(b' ');
            f.write_identifier(&vars[0].name);
            if let Some(val) = &vars[0].value {
                f.write(b" = ");
                write_expression(val, f);
            }
            for var in &vars[1..] {
                f.write(b", ");
                f.write_identifier(&var.name);
                if let Some(val) = &var.value {
                    f.write(b" = ");
                    write_expression(val, f);
                }
            }
            if around {
                f.buf.push(b';');
                f.end_line_comments(&(vars.as_slice()).get_range());
                f.new_line();
            }
        }
        AstBlockEntry::Variable(_) => {}
        AstBlockEntry::If(if_) => write_if_entry(if_, f, next_if, before_if_entry),
        AstBlockEntry::While(while_) => {
            f.write_indent();
            if let Some(label) = &while_.label {
                f.write_identifier(label);
                f.write(b": ");
            }
            f.write(b"while ");
            f.write(b"(");
            write_expression(&while_.control, f);
            f.write(b") ");
            write_while_content(&while_.content, true, f);
        }
        AstBlockEntry::DoWhile(dow) => {
            f.write_indent();
            if let Some(label) = &dow.label {
                f.write_identifier(label);
                f.write(b": ");
            }
            f.write(b"do ");
            write_while_content(&dow.content, false, f);
            f.write(b" while ");
            f.write(b"(");
            write_expression(&dow.control, f);
            f.write(b")");
            if around {
                f.buf.push(b';');
                f.end_line_comments(&dow.range);
                f.new_line();
            }
        }
        AstBlockEntry::For(for_) => {
            f.write_indent();
            f.before_line_comments(&for_.range);

            if let Some(label) = &for_.label {
                f.write_identifier(label);
                f.write(b": ");
            }
            f.write(b"for (");
            for (i, entry) in for_.vars.iter().enumerate() {
                if i > 0 {
                    f.buf.extend_from_slice(b", ");
                }
                write_block_entry(entry, f, false, false, false, false, false);
            }
            f.buf.extend_from_slice(b"; ");
            for (i, entry) in for_.check.iter().enumerate() {
                if i > 0 {
                    f.buf.extend_from_slice(b", ");
                }
                write_block_entry(entry, f, false, false, false, false, false);
            }
            f.buf.extend_from_slice(b"; ");
            for (i, entry) in for_.changes.iter().enumerate() {
                if i > 0 {
                    f.buf.extend_from_slice(b", ");
                }
                write_block_entry(entry, f, false, false, false, false, false);
            }
            f.write(b")");
            write_for_content(&for_.content, f);
        }
        AstBlockEntry::ForEnhanced(for_) => {
            f.write_indent();
            if let Some(label) = &for_.label {
                f.write_identifier(label);
                f.write(b": ");
            }
            f.write(b"for (");
            for var in &for_.var {
                write_annotated_list_inline(&var.annotated, f);
                if var.fin {
                    f.write(b"final ");
                }
                write_jtype(&var.jtype, f);
                f.buf.push(b' ');
                f.write_identifier(&var.name);
            }
            f.write(b" : ");
            write_expression(&for_.rhs, f);
            f.write(b")");
            write_for_content(&for_.content, f);
        }
        AstBlockEntry::Switch(switch) => {
            f.write_indent();
            f.write(b"switch ");
            f.write(b"(");
            write_expression(&switch.check, f);
            f.write(b") ");
            write_block(&switch.block, f);
            f.new_line();
        }
        AstBlockEntry::SwitchCase(case) => {
            f.write_indent();
            f.write(b"case ");
            for (i, expr) in case.expressions.iter().enumerate() {
                if i > 0 {
                    f.write(b", ");
                }
                write_expression_or_default(expr, f);
            }
            f.write(b":");
            f.end_line_comments(&case.range);
            f.new_line();
        }
        AstBlockEntry::SwitchDefault(d) => {
            f.write_indent();
            f.buf.extend(b"default:");
            f.end_line_comments(&d.range);
            f.new_line();
        }
        AstBlockEntry::SwitchCaseArrowValues(arrow) => {
            f.write_indent();
            f.write(b"case ");
            for (i, val) in arrow.values.iter().enumerate() {
                if i > 0 {
                    f.write(b", ");
                }
                write_expression_or_default(val, f);
            }
            f.write(b" -> ");
            write_switch_arrow_content(&arrow.content, f);
        }
        AstBlockEntry::SwitchCaseArrowType(arrow) => {
            f.write_indent();
            f.write(b"case ");
            write_jtype(&arrow.var.jtype, f);
            f.buf.push(b' ');
            f.write_identifier(&arrow.var.name);
            f.write(b" -> ");
            write_switch_arrow_content(&arrow.content, f);
        }
        AstBlockEntry::SwitchCaseArrowDefault(arrow) => {
            f.write_indent();
            f.write(b"default -> ");
            write_switch_arrow_content(&arrow.content, f);
        }
        AstBlockEntry::TryCatch(try_catch) => {
            f.write_indent();
            f.write(b"try ");
            if let Some(resources) = &try_catch.resources_block {
                write_try_resources(resources, f);
                f.buf.push(b' ');
            }
            write_block(&try_catch.block, f);
            for case in &try_catch.cases {
                f.buf.extend_from_slice(b" catch ");
                f.write(b"(");
                if case.variable.fin {
                    f.write(b"final ");
                }
                for (i, jtype) in case.variable.jtypes.iter().enumerate() {
                    if i > 0 {
                        f.write(b" | ");
                    }
                    write_jtype(jtype, f);
                }
                f.buf.push(b' ');
                f.write_identifier(&case.variable.name);
                f.write(b") ");
                write_block(&case.block, f);
            }
            if let Some(finally) = &try_catch.finally_block {
                f.buf.extend_from_slice(b" finally ");
                write_block(finally, f);
            }
            f.new_line();
        }
        AstBlockEntry::SynchronizedBlock(sync) => {
            f.write_indent();
            f.write(b"synchronized ");
            f.write(b"(");
            write_expression(&sync.expression, f);
            f.write(b") ");
            write_block(&sync.block, f);
            f.new_line();
        }
        AstBlockEntry::InlineBlock(inline) => {
            f.write_indent();
            if let Some(label) = &inline.label {
                f.write_identifier(label);
                f.write(b": ");
            }
            write_block(&inline.block, f);
            f.new_line();
        }
        AstBlockEntry::Thing(thing) => {
            write_thing(thing, f);
        }
        AstBlockEntry::LineComment(c) => {
            f.write_indent();
            f.buf.extend_from_slice(b"// ");
            extend_nuvec(&mut f.buf, &c.content);
            f.new_line();
        }
    }
}

fn write_if_entry(aif: &AstIf, f: &mut Formatter, next_if: bool, before_if_entry: bool) {
    match aif {
        AstIf::If {
            control,
            content,
            range,
            ..
        } => {
            f.write_indent();
            f.write(b"if ");
            f.write(b"(");
            write_expression(control, f);
            f.write(b")");
            let same_line = range.start.line == range.end.line;
            write_if_content(content, f, next_if, same_line);
        }
        AstIf::ElseIf {
            control,
            content,
            range,
            ..
        } => {
            if before_if_entry {
                f.write_indent();
            } else {
                f.buf.push(b' ');
            }
            f.buf.extend_from_slice(b"else if ");
            f.write(b"(");
            write_expression(control, f);
            f.write(b")");
            let same_line = range.start.line == range.end.line;
            write_if_content(content, f, next_if, same_line);
        }
        AstIf::Else { content, range, .. } => {
            if before_if_entry {
                f.write_indent();
            } else {
                f.buf.push(b' ');
            }
            f.buf.extend_from_slice(b"else");
            let same_line = range.start.line == range.end.line;
            write_if_content(content, f, next_if, same_line);
        }
    }
}

fn write_if_content(content: &AstIfContent, f: &mut Formatter, next_if: bool, same_line: bool) {
    match content {
        AstIfContent::Block(block) => {
            f.buf.push(b' ');
            write_block(block, f);
            if !next_if {
                f.new_line();
            }
        }
        AstIfContent::BlockEntry(entry) => {
            if same_line {
                f.buf.push(b' ');
            } else {
                f.new_line();
            }

            f.indent_push();
            if !same_line {
                f.write_indent();
            }
            write_block_entry(entry, f, true, false, false, true, false);
            f.indent_pop();
        }
    }
}

fn write_while_content(content: &AstWhileContent, new_line: bool, f: &mut Formatter) {
    match content {
        AstWhileContent::None => {
            f.write(b";");
            if new_line {
                f.new_line();
            }
        }
        AstWhileContent::Block(block) => {
            write_block(block, f);
            if new_line {
                f.new_line();
            }
        }
        AstWhileContent::BlockEntry(entry) => {
            f.new_line();
            f.indent_push();
            write_block_entry(entry, f, true, true, false, new_line, false);
            f.indent_pop();
        }
    }
}

fn write_for_content(content: &AstForContent, f: &mut Formatter) {
    match content {
        AstForContent::None => {
            f.write(b";");
            f.new_line();
        }
        AstForContent::Block(block) => {
            f.buf.push(b' ');
            write_block(block, f);
            f.new_line();
        }
        AstForContent::BlockEntry(entry) => {
            f.new_line();
            f.indent_push();
            write_block_entry(entry, f, true, true, false, true, false);
            f.indent_pop();
        }
    }
}

fn write_expression_or_default(eod: &AstExpressionOrDefault, f: &mut Formatter) {
    match eod {
        AstExpressionOrDefault::Default => {
            f.write(b"default");
        }
        AstExpressionOrDefault::Expression(e) => write_expression(e, f),
    }
}

fn write_switch_arrow_content(content: &AstSwitchCaseArrowContent, f: &mut Formatter) {
    match content {
        AstSwitchCaseArrowContent::Block(block) => {
            write_block(block, f);
            f.new_line();
        }
        AstSwitchCaseArrowContent::Entry(entry) => {
            write_block_entry(entry, f, true, false, false, true, false);
        }
    }
}

fn write_try_resources(block: &AstBlock, f: &mut Formatter) {
    f.write(b"(");
    if block.entries.len() > 1 {
        f.new_line();
        f.indent_push();
        for entry in &block.entries {
            write_block_entry(entry, f, true, true, false, true, false);
        }
        f.indent_pop();
        f.write_indent();
    } else if let Some(single) = block.entries.first() {
        write_block_entry(single, f, false, false, false, false, false);
    }
    f.write(b")");
}

fn write_thing(thing: &AstThing, f: &mut Formatter) {
    f.insert_comments(thing.get_range().start);
    match thing {
        AstThing::Class(class) => write_class(class, f),
        AstThing::Record(record) => write_record(record, f),
        AstThing::Interface(iface) => write_interface(iface, f),
        AstThing::Enumeration(enumeration) => write_enumeration(enumeration, f),
        AstThing::Annotation(annotation) => write_annotation_type(annotation, f),
    }
}

fn write_class(class: &AstClass, f: &mut Formatter) {
    write_annotated_list(&class.annotated, f);
    f.write_indent();
    write_availability(&class.availability, f);
    if class.attributes.contains(AstThingAttributes::Sealed) {
        f.write(b"sealed ");
    }
    f.write(b"class ");
    f.write_identifier(&class.name);
    if let Some(tp) = &class.type_parameters {
        write_type_parameters(tp, f);
    }
    if !class.superclass.is_empty() {
        f.write(b" extends ");
        for (i, sc) in class.superclass.iter().enumerate() {
            if i > 0 {
                f.write(b", ");
            }
            match sc {
                AstSuperClass::Name(ident) => {
                    f.write_identifier(ident);
                }
                AstSuperClass::None => (),
                AstSuperClass::JType(ast_jtype) => write_jtype(ast_jtype, f),
            }
        }
    }
    if !class.implements.is_empty() {
        f.write(b" implements ");
        for (i, jtype) in class.implements.iter().enumerate() {
            if i > 0 {
                f.write(b", ");
            }
            write_jtype(jtype, f);
        }
    }
    if !class.permits.is_empty() {
        f.write(b" permits ");
        for (i, jtype) in class.permits.iter().enumerate() {
            if i > 0 {
                f.write(b", ");
            }
            write_jtype(jtype, f);
        }
    }
    f.buf.push(b' ');
    write_class_block_braced(&class.block, f);
    f.new_line();
}

fn write_class_block_braced(block: &AstClassBlock, f: &mut Formatter) {
    f.buf.push(b'{');
    f.new_line();
    f.indent_push();
    write_class_block(block, f);
    f.indent_pop();
    f.write_indent();
    f.write(b"}");
}

fn write_class_block(block: &AstClassBlock, f: &mut Formatter) {
    let mut members = Vec::new();
    for (i, v) in block.variables.iter().enumerate() {
        members.push((v.range, 0, i));
    }
    for (i, m) in block.methods.iter().enumerate() {
        members.push((m.range, 1, i));
    }
    for (i, c) in block.constructors.iter().enumerate() {
        members.push((c.range, 2, i));
    }
    for (i, s) in block.static_blocks.iter().enumerate() {
        members.push((s.range, 3, i));
    }
    for (i, t) in block.inner.iter().enumerate() {
        members.push((t.get_range(), 4, i));
    }
    for (i, b) in block.blocks.iter().enumerate() {
        members.push((b.range, 5, i));
    }
    members.sort_by(|(a, _, _), (b, _, _)| {
        a.start
            .line
            .cmp(&b.start.line)
            .then(a.start.col.cmp(&b.start.col))
    });
    if let Some(first) = members.first() {
        f.insert_new_lines(block.range.start.line, first.0.start.line);
    }
    let mut members = members.iter().peekable();
    while let Some((range, type_id, idx)) = members.next() {
        match type_id {
            0 => write_class_variable(&block.variables[*idx], f),
            1 => write_class_method(&block.methods[*idx], f),
            2 => write_class_constructor(&block.constructors[*idx], f),
            3 => {
                f.write_indent();
                f.write(b"static ");
                write_block(&block.static_blocks[*idx].block, f);
                f.new_line();
            }
            4 => write_thing(&block.inner[*idx], f),
            5 => {
                f.write_indent();
                write_block(&block.blocks[*idx], f);
                f.new_line();
            }
            _ => unreachable!(),
        }
        if let Some(next) = members.peek() {
            f.insert_new_lines(range.end.line, next.0.start.line);
        }
    }
    f.insert_comments(block.range.end);
}

fn write_class_variable(v: &AstClassVariable, f: &mut Formatter) {
    f.insert_comments(v.name.range.start);
    f.before_line_comments(&v.range);
    write_annotated_list(&v.annotated, f);
    f.write_indent();
    write_availability(&v.availability, f);
    if v.volatile_transient
        .contains(AstVolatileTransient::Volatile)
    {
        f.write(b"volatile ");
    }
    if v.volatile_transient
        .contains(AstVolatileTransient::Transient)
    {
        f.write(b"transient ");
    }
    write_jtype(&v.jtype, f);
    f.buf.push(b' ');
    f.write_identifier(&v.name);
    if let Some(expr) = &v.expression {
        f.write(b" = ");
        f.indent_push();
        write_expression(expr, f);
        f.indent_pop();
    }
    f.write(b";");
    f.end_line_comments(&v.name.range);
    f.new_line();
}

fn write_class_method(method: &AstClassMethod, f: &mut Formatter) {
    write_method_header(&method.header, f);
    if let Some(block) = &method.block {
        f.buf.push(b' ');
        write_block(block, f);
    } else {
        f.write(b";");
    }
    f.new_line();
}

fn write_class_constructor(c: &AstClassConstructor, f: &mut Formatter) {
    f.insert_comments(c.header.name.range.start);
    write_annotated_list(&c.header.annotated, f);
    f.write_indent();
    write_availability(&c.header.availability, f);
    if let Some(tp) = &c.header.type_parameters {
        write_type_parameters(tp, f);
        f.buf.push(b' ');
    }
    f.write_identifier(&c.header.name);
    write_method_parameters(&c.header.parameters, f);
    if let Some(throws) = &c.header.throws {
        write_throws(throws, f);
    }
    f.buf.push(b' ');
    write_block(&c.block, f);
    f.new_line();
}

fn write_method_header(header: &AstMethodHeader, f: &mut Formatter) {
    f.insert_comments(header.name.range.start);
    write_annotated_list(&header.annotated, f);
    f.write_indent();
    if header.default {
        f.write(b"default ");
    }
    write_availability(&header.availability, f);
    if let Some(tp) = &header.type_parameters {
        write_type_parameters(tp, f);
        f.buf.push(b' ');
    }
    write_jtype(&header.jtype, f);
    f.buf.push(b' ');
    f.write_identifier(&header.name);
    write_method_parameters(&header.parameters, f);
    if let Some(throws) = &header.throws {
        write_throws(throws, f);
    }
}

fn write_method_parameters(params: &AstMethodParameters, f: &mut Formatter) {
    let nl = params.range.start.line != params.range.end.line;
    f.write(b"(");
    if nl {
        f.indent_push();
    }
    let mut last = None;
    for (i, param) in params.parameters.iter().enumerate() {
        if i > 0 {
            f.write(b",");
        }
        if nl {
            if let Some(last) = &last {
                f.end_line_comments(last);
            }
            f.new_line();
            f.write_indent();
        } else if i > 0 {
            f.write(b" ");
        }
        write_annotated_list_inline(&param.annotated, f);
        if param.flags.contains(AstMethodParameterFlags::Fin) {
            f.write(b"final ");
        }
        write_jtype(&param.jtype, f);
        if param.flags.contains(AstMethodParameterFlags::Variatic) {
            f.write(b"...");
        }
        f.buf.push(b' ');
        f.write_identifier(&param.name);
        last = Some(param.range);
    }
    if nl {
        if let Some(last) = &last {
            f.end_line_comments(last);
        }
        f.indent_pop();
        f.new_line();
        f.write_indent();
    }
    f.write(b")");
}

fn write_throws(throws: &AstThrowsDeclaration, f: &mut Formatter) {
    f.write(b" throws ");
    for (i, t) in throws.parameters.iter().enumerate() {
        if i > 0 {
            f.write(b", ");
        }
        write_jtype(t, f);
    }
}

fn write_type_parameters(tp: &AstTypeParameters, f: &mut Formatter) {
    f.write(b"<");
    for (i, param) in tp.parameters.iter().enumerate() {
        if i > 0 {
            f.write(b", ");
        }
        write_annotated_list_inline(&param.annotated, f);
        f.write_identifier(&param.name);
        if let Some(superclasses) = &param.supperclass
            && !superclasses.is_empty()
        {
            f.write(b" extends ");
            for (j, sc) in superclasses.iter().enumerate() {
                if j > 0 {
                    f.write(b" & ");
                }
                match sc {
                    AstSuperClass::Name(ident) => {
                        f.write_identifier(ident);
                    }
                    AstSuperClass::None => (),
                    AstSuperClass::JType(ast_jtype) => write_jtype(ast_jtype, f),
                }
            }
        }
    }
    f.write(b">");
}

fn write_record(record: &AstRecord, f: &mut Formatter) {
    f.insert_comments(record.name.range.start);
    write_annotated_list(&record.annotated, f);
    f.write_indent();
    write_availability(&record.availability, f);
    f.write(b"record ");
    f.write_identifier(&record.name);
    if let Some(tp) = &record.type_parameters {
        write_type_parameters(tp, f);
    }
    write_record_entries(&record.record_entries, f);
    if !record.implements.is_empty() {
        f.write(b" implements ");
        for (i, jtype) in record.implements.iter().enumerate() {
            if i > 0 {
                f.write(b", ");
            }
            write_jtype(jtype, f);
        }
    }
    f.buf.push(b' ');
    write_class_block_braced(&record.block, f);
    f.new_line();
}

fn write_record_entries(entries: &AstRecordEntries, f: &mut Formatter) {
    f.write(b"(");
    let entries_range = if let Some(first) = entries.entries.first()
        && let Some(last) = entries.entries.last()
    {
        AstRange {
            start: first.range.start,
            end: last.range.end,
        }
    } else {
        AstRange::default()
    };
    let nl = entries_range.start.line != entries_range.end.line;
    if nl {
        f.indent_push();
    }
    for (i, entry) in entries.entries.iter().enumerate() {
        if i > 0 {
            f.write(b",");
        }
        if nl {
            f.new_line();
            f.insert_comments(entry.range.start);
            f.write_indent();
        } else if i > 0 {
            f.write(b" ");
            f.insert_comments(entry.range.start);
        }
        write_annotated_list_inline(&entry.annotated, f);
        write_jtype(&entry.jtype, f);
        if entry.variadic {
            f.write(b".");
            f.write(b".");
            f.write(b".");
        }
        f.buf.push(b' ');
        f.write_identifier(&entry.name);
    }
    if nl {
        f.new_line();
        f.write_indent();
        f.indent_pop();
    }
    f.write(b")");
}

fn write_interface(iface: &AstInterface, f: &mut Formatter) {
    f.insert_comments(iface.name.range.start);
    write_annotated_list(&iface.annotated, f);
    f.write_indent();
    write_availability(&iface.availability, f);
    if iface.attributes.contains(AstThingAttributes::Sealed) {
        f.write(b"sealed ");
    }
    f.write(b"interface ");
    f.write_identifier(&iface.name);
    if let Some(tp) = &iface.type_parameters {
        write_type_parameters(tp, f);
    }
    if let Some(extends) = &iface.extends {
        f.write(b" extends ");
        for (i, jtype) in extends.parameters.iter().enumerate() {
            if i > 0 {
                f.write(b", ");
            }
            write_jtype(jtype, f);
        }
    }
    if !iface.permits.is_empty() {
        f.write(b" permits ");
        for (i, jtype) in iface.permits.iter().enumerate() {
            if i > 0 {
                f.write(b", ");
            }
            write_jtype(jtype, f);
        }
    }
    f.buf.push(b' ');
    f.write(b"{");
    f.new_line();
    f.indent_push();
    let mut members: Vec<(AstRange, u8, usize)> = Vec::new();
    for (i, c) in iface.constants.iter().enumerate() {
        members.push((c.range, 0, i));
    }
    for (i, m) in iface.methods.iter().enumerate() {
        members.push((m.range, 1, i));
    }
    for (i, d) in iface.default_methods.iter().enumerate() {
        members.push((d.range, 2, i));
    }
    for (i, t) in iface.inner.iter().enumerate() {
        members.push((t.get_range(), 3, i));
    }
    members.sort_by(|(a, _, _), (b, _, _)| {
        a.start
            .line
            .cmp(&b.start.line)
            .then(a.start.col.cmp(&b.start.col))
    });
    if let Some(first) = members.first() {
        f.insert_new_lines(iface.range.start.line, first.0.start.line);
    }
    let mut it = members.iter().peekable();
    while let Some((range, type_id, idx)) = it.next() {
        match type_id {
            0 => write_interface_constant(&iface.constants[*idx], f),
            1 => write_interface_method(&iface.methods[*idx], f),
            2 => write_interface_default_method(&iface.default_methods[*idx], f),
            3 => write_thing(&iface.inner[*idx], f),
            _ => unreachable!(),
        }
        if let Some(next) = it.peek() {
            f.insert_new_lines(range.end.line, next.0.start.line);
        }
    }
    f.insert_comments(iface.range.end);
    f.indent_pop();
    f.write_indent();
    f.write(b"}");
    f.new_line();
}

fn write_interface_constant(c: &AstInterfaceConstant, f: &mut Formatter) {
    f.insert_comments(c.name.range.start);
    write_annotated_list(&c.annotated, f);
    f.write_indent();
    write_availability(&c.availability, f);
    write_jtype(&c.jtype, f);
    f.buf.push(b' ');
    f.write_identifier(&c.name);
    if let Some(expr) = &c.expression {
        f.write(b" = ");
        write_expression(expr, f);
    }
    f.write(b";");
    f.end_line_comments(&c.range);
    f.new_line();
}

fn write_interface_method(m: &AstInterfaceMethod, f: &mut Formatter) {
    write_method_header(&m.header, f);
    f.write(b";");
    f.new_line();
}

fn write_interface_default_method(m: &AstInterfaceMethodDefault, f: &mut Formatter) {
    write_method_header(&m.header, f);
    f.buf.push(b' ');
    write_block(&m.block, f);
    f.new_line();
}

fn write_enumeration(e: &AstEnumeration, f: &mut Formatter) {
    f.insert_comments(e.name.range.start);
    write_annotated_list(&e.annotated, f);
    f.write_indent();
    write_availability(&e.availability, f);
    f.write(b"enum ");
    f.write_identifier(&e.name);
    if !e.implements.is_empty() {
        f.write(b" implements ");
        for (i, jtype) in e.implements.iter().enumerate() {
            if i > 0 {
                f.write(b", ");
            }
            write_jtype(jtype, f);
        }
    }
    f.buf.push(b' ');
    f.write(b"{");
    f.new_line();
    f.indent_push();
    let has_members = !e.methods.is_empty()
        || !e.variables.is_empty()
        || !e.constructors.is_empty()
        || !e.static_blocks.is_empty()
        || !e.blocks.is_empty()
        || !e.inner.is_empty();
    let mut iter = e.variants.iter().peekable();
    while let Some(variant) = iter.next() {
        f.write_indent();
        write_annotated_list_inline(&variant.annotated, f);
        f.write_identifier(&variant.name);
        if !variant.parameters.is_empty() {
            f.write(b"(");
            for (j, param) in variant.parameters.iter().enumerate() {
                if j > 0 {
                    f.write(b", ");
                }
                write_expression(param, f);
            }
            f.write(b")");
        }
        if iter.peek().is_some() {
            f.write(b",");
            f.end_line_comments(&variant.range);
            f.new_line();
        } else {
            f.write(b";");
            f.end_line_comments(&variant.range);
        }
    }
    if has_members {
        if !e.variants.is_empty() {
            f.new_line();
        }
        let block = AstClassBlock {
            range: e.range,
            variables: e.variables.clone(),
            methods: e.methods.clone(),
            constructors: e.constructors.clone(),
            static_blocks: e.static_blocks.clone(),
            inner: e.inner.clone(),
            blocks: e.blocks.clone(),
        };
        write_class_block(&block, f);
    } else if !e.variants.is_empty() {
        f.new_line();
    }
    f.insert_comments(e.range.end);
    f.indent_pop();
    f.write_indent();
    f.write(b"}");
    f.new_line();
}

fn write_annotation_type(ann_type: &AstAnnotation, f: &mut Formatter) {
    write_annotated_list(&ann_type.annotated, f);
    f.write_indent();
    write_availability(&ann_type.availability, f);
    f.buf.push(b'@');
    f.write(b"interface ");
    f.write_identifier(&ann_type.name);
    f.buf.push(b' ');
    f.write(b"{");
    f.new_line();
    f.indent_push();
    for field in &ann_type.fields {
        write_annotation_field(field, f);
    }
    for inner in &ann_type.inner {
        write_thing(inner, f);
    }
    f.insert_comments(ann_type.range.end);
    f.indent_pop();
    f.write_indent();
    f.write(b"}");
    f.new_line();
}

fn write_annotation_field(field: &AstAnnotationField, f: &mut Formatter) {
    f.insert_comments(field.name.range.start);
    write_annotated_list(&field.annotated, f);
    f.write_indent();
    write_availability(&field.availability, f);
    write_jtype(&field.jtype, f);
    f.buf.push(b' ');
    f.write_identifier(&field.name);
    f.write(b"(");
    f.write(b")");
    if !matches!(field.value, AstAnnotatedFieldValue::None) {
        match field.assignment {
            AstAnnotatedFieldAssignment::None => (),
            AstAnnotatedFieldAssignment::Default => {
                f.write(b" default ");
            }
            AstAnnotatedFieldAssignment::Equal => {
                f.write(b" = ");
            }
        }

        write_annotated_field_value(&field.value, f);
    }
    f.write(b";");
    f.new_line();
}
fn write_annotated_field_value(value: &AstAnnotatedFieldValue, f: &mut Formatter) {
    match value {
        AstAnnotatedFieldValue::Expression(expr) => {
            write_expression(expr, f);
        }
        AstAnnotatedFieldValue::Annotated(list) => {
            write_annotated_list_inline_no_trailing_space(list, f);
        }
        AstAnnotatedFieldValue::AstValuesWithAnnotated(ast_values_with_annotated) => {
            write_values_with_annotated(ast_values_with_annotated, f);
        }
        AstAnnotatedFieldValue::None => (),
    }
}

fn write_expression_identifier(ident: &AstExpressionIdentifier, f: &mut Formatter) {
    match ident {
        AstExpressionIdentifier::Identifier(i) => f.write_identifier(i),
        AstExpressionIdentifier::Nuget(n) => write_value_nuget(n, f),
        AstExpressionIdentifier::ArrayAccess { expr, .. } => {
            f.write(b"[");
            write_expression(expr, f);
            f.write(b"]");
        }

        AstExpressionIdentifier::EmptyArrayAccess(_) => {
            f.write(b"[]");
        }
    }
}

fn write_value_nuget(nuget: &AstValueNuget, f: &mut Formatter) {
    match nuget {
        AstValueNuget::Int(i) => {
            f.write_with_comments_nu(i.range.start, &i.value);
        }
        AstValueNuget::Long(l) => {
            f.write_with_comments_nu(l.range.start, &l.value);
            f.write(b"L");
        }
        AstValueNuget::Double(d) => {
            f.write_with_comments_nu(d.range.start, &d.value);
            f.write(b"d");
        }
        AstValueNuget::DoubleImplicit(d) => {
            f.write_with_comments_nu(d.range.start, &d.value);
        }
        AstValueNuget::Float(fl) => {
            f.write_with_comments_nu(fl.range.start, &fl.value);
            f.write(b"f");
        }
        AstValueNuget::StringLiteral { value, range } => {
            f.write_with_comments(range.start, b"\"");
            extend_nuvec(&mut f.buf, value);
            f.buf.extend_from_slice(b"\"");
        }
        AstValueNuget::StringLiteralMulti { value, range } => {
            f.write_with_comments(range.start, b"\"\"\"");
            extend_nuvec(&mut f.buf, value);
            f.buf.extend_from_slice(b"\"\"\"");
        }
        AstValueNuget::CharLiteral { value, range } => {
            f.write_with_comments(range.start, b"'");
            extend_nuvec(&mut f.buf, value);
            f.buf.extend_from_slice(b"'");
        }
        AstValueNuget::BooleanLiteral(b) => {
            f.write_with_comments(b.range.start, if b.value { b"true" } else { b"false" });
        }
        AstValueNuget::HexLiteral(h) => {
            f.write_with_comments(h.range.start, b"0x");
            extend_nuvec(&mut f.buf, &h.value);
        }
        AstValueNuget::BinaryLiteral(b) => {
            f.write_with_comments(b.range.start, b"0b");
            extend_nuvec(&mut f.buf, &b.value);
        }
    }
}

fn write_expression_operator(
    op: &AstExpressionOperator,
    f: &mut Formatter,
    is_large: bool,
    dot: bool,
    nth: usize,
    minus_with_space: bool,
) {
    let (r, bytes): (_, &[u8]) = match op {
        AstExpressionOperator::None => return,
        AstExpressionOperator::Dot(r) => (r, b"."),
        AstExpressionOperator::Plus(r) => (r, b" + "),
        AstExpressionOperator::PlusPlus(r) => (r, b"++"),
        AstExpressionOperator::PlusEqual(r) => (r, b" += "),
        AstExpressionOperator::Minus(r) => {
            if minus_with_space {
                (r, b" - ")
            } else {
                (r, b"-")
            }
        }
        AstExpressionOperator::MinusEqual(r) => (r, b" -= "),
        AstExpressionOperator::MinusMinus(r) => (r, b"--"),
        AstExpressionOperator::Multiply(r) => (r, b" * "),
        AstExpressionOperator::MultiplyEqual(r) => (r, b" *= "),
        AstExpressionOperator::Divide(r) => (r, b" / "),
        AstExpressionOperator::DivideEqual(r) => (r, b" /= "),
        AstExpressionOperator::Modulo(r) => (r, b" % "),
        AstExpressionOperator::ModuloEqual(r) => (r, b" %= "),
        AstExpressionOperator::Equal(r) => (r, b" == "),
        AstExpressionOperator::NotEqual(r) => (r, b" != "),
        AstExpressionOperator::Le(r) => (r, b" <= "),
        AstExpressionOperator::Lt(r) => (r, b" < "),
        AstExpressionOperator::LtLt(r) => (r, b" << "),
        AstExpressionOperator::LtLtEq(r) => (r, b" <<= "),
        AstExpressionOperator::LtLtLt(r) => (r, b" <<< "),
        AstExpressionOperator::LtLtLtEq(r) => (r, b" <<<= "),
        AstExpressionOperator::Ge(r) => (r, b" >= "),
        AstExpressionOperator::Gt(r) => (r, b" > "),
        AstExpressionOperator::GtGt(r) => (r, b" >> "),
        AstExpressionOperator::GtGtEq(r) => (r, b" >>= "),
        AstExpressionOperator::GtGtGt(r) => (r, b" >>> "),
        AstExpressionOperator::GtGtGtEq(r) => (r, b" >>>= "),
        AstExpressionOperator::ExclamationMark(r) => (r, b"!"),
        AstExpressionOperator::Ampersand(r) => (r, b" & "),
        AstExpressionOperator::AmpersandAmpersand(r) => (r, b" && "),
        AstExpressionOperator::AmpersandEqual(r) => (r, b" &= "),
        AstExpressionOperator::VerticalBar(r) => (r, b" | "),
        AstExpressionOperator::VerticalBarEqual(r) => (r, b" |= "),
        AstExpressionOperator::VerticalBarVerticalBar(r) => (r, b" || "),
        AstExpressionOperator::QuestionMark(r) => (r, b" ? "),
        AstExpressionOperator::Colon(r) => (r, b" : "),
        AstExpressionOperator::ColonColon(r) => (r, b"::"),
        AstExpressionOperator::Assign(r) => (r, b" = "),
        AstExpressionOperator::Tilde(r) => (r, b"~"),
        AstExpressionOperator::Caret(r) => (r, b" ^ "),
    };
    if nth > 2
        && is_large
        && (matches!(
            op,
            AstExpressionOperator::VerticalBarVerticalBar(_)
                | AstExpressionOperator::AmpersandAmpersand(_)
                | AstExpressionOperator::Plus(_)
                | AstExpressionOperator::Minus(_)
        ) || (dot && matches!(op, AstExpressionOperator::Dot(_))))
    {
        f.end_line_comments_before(&r.start);
        f.new_line();
        f.write_indent();
    }
    f.write_with_comments(r.start, bytes);
}

fn write_import(import: &AstImport, f: &mut Formatter) {
    f.insert_comments(import.range.start);
    f.write(b"import ");
    match &import.unit {
        AstImportUnit::Class(ident) => {
            f.write_identifier(ident);
        }
        AstImportUnit::StaticClass(ident) => {
            f.write(b"static ");
            f.write_identifier(ident);
        }
        AstImportUnit::StaticClassMethod(class, method) => {
            f.write(b"static ");
            f.write_identifier(class);
            f.buf.push(b'.');
            f.write_identifier(method);
        }
        AstImportUnit::Prefix(ident) => {
            f.write_identifier(ident);
            f.write(b".");
            f.write(b"*");
        }
        AstImportUnit::StaticPrefix(ident) => {
            f.write(b"static ");
            f.write_identifier(ident);
            f.write(b".");
            f.write(b"*");
        }
    }
    f.write(b";");
    f.new_line();
}

fn write_module(module: &AstModule, f: &mut Formatter) {
    write_annotated_list(&module.annotated, f);
    if module.open {
        f.write(b"open ");
    }
    f.write(b"module ");
    f.write_identifier(&module.name);
    f.buf.push(b' ');
    f.write(b"{");
    f.new_line();
    f.indent_push();

    let mut entries: Vec<(AstPoint, u8, usize)> = Vec::new();
    for (i, e) in module.exports.iter().enumerate() {
        entries.push((e.range.start, 0, i));
    }
    for (i, o) in module.opens.iter().enumerate() {
        entries.push((o.range.start, 1, i));
    }
    for (i, u) in module.uses.iter().enumerate() {
        entries.push((u.range.start, 2, i));
    }
    for (i, p) in module.provides.iter().enumerate() {
        entries.push((p.range.start, 3, i));
    }
    for (i, r) in module.requires.iter().enumerate() {
        entries.push((r.range.start, 4, i));
    }
    entries.sort_by(|(a, _, _), (b, _, _)| a.line.cmp(&b.line).then(a.col.cmp(&b.col)));

    for (_, type_id, idx) in &entries {
        f.write_indent();
        match type_id {
            0 => {
                let e = &module.exports[*idx];
                f.write(b"exports ");
                f.write_identifier(&e.name);
                if !e.to.is_empty() {
                    f.write(b" to ");
                    for (i, t) in e.to.iter().enumerate() {
                        if i > 0 {
                            f.write(b", ");
                        }
                        f.write_identifier(t);
                    }
                }
                f.write(b";");
                f.new_line();
            }
            1 => {
                let o = &module.opens[*idx];
                f.write(b"opens ");
                f.write_identifier(&o.name);
                if !o.to.is_empty() {
                    f.write(b" to ");
                    for (i, t) in o.to.iter().enumerate() {
                        if i > 0 {
                            f.write(b", ");
                        }
                        f.write_identifier(t);
                    }
                }
                f.write(b";");
                f.new_line();
            }
            2 => {
                let u = &module.uses[*idx];
                f.write(b"uses ");
                f.write_identifier(&u.name);
                f.write(b";");
                f.new_line();
            }
            3 => {
                let p = &module.provides[*idx];
                f.write(b"provides ");
                f.write_identifier(&p.name);
                f.write(b" with ");
                for (i, w) in p.with.iter().enumerate() {
                    if i > 0 {
                        f.write(b", ");
                    }
                    f.write_identifier(w);
                }
                f.write(b";");
                f.new_line();
            }
            4 => {
                let r = &module.requires[*idx];
                f.write(b"requires ");
                if r.flags.contains(AstModuleRequiresFlags::Transitive) {
                    f.write(b"transitive ");
                }
                if r.flags.contains(AstModuleRequiresFlags::Static) {
                    f.write(b"static ");
                }
                f.write_identifier(&r.name);
                f.write(b";");
                f.new_line();
            }
            _ => unreachable!(),
        }
    }

    f.indent_pop();
    f.write_indent();
    f.write(b"}");
    f.new_line();
}

#[cfg(test)]
mod tests {
    use ast::error::PrintErr;
    use expect_test::expect;

    use super::*;

    fn fmt(content: &[u8]) -> Result<Vec<u8>, FormatError> {
        let tokens = ast::lexer::lex_v::<false>(content).expect("In unit test lexer must not fail");
        match ast::parse_file(&tokens) {
            Ok(ast) => internal(&ast, content, &EditorConfigFilled::default()),
            Err(e) => {
                e.print_err(content, &tokens);
                panic!("Ast error");
            }
        }
    }

    #[test]
    fn package() {
        let content = b"// This is a cool file

        @Thing(Type.IMPORTANT)
        @Retention(RetentionPolicy.RUNTIME)
        package ch.emilycares;

        import java.lang.String;
        // Now the imports
        ";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            // This is a cool file
            @Thing(Type.IMPORTANT)
            @Retention(RetentionPolicy.RUNTIME)
            package ch.emilycares;

            import java.lang.String;
            // Now the imports
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn method() {
        let content = br#"package ch.emilycares;
        /**
         * hostile getter
         */
        @NonNull
        public static int isHostile(@NonNull Gremlin g) {
            if (g.name().equals("thorben")) {
                return false;
            }

            return true;
        }
        public class Test {
            /**
             * hostile getter in class
             */
            public static int isHostile() {
                return true;
            }
        }
        "#;

        let o = fmt(content).unwrap();
        let expected = expect![[r#"
            package ch.emilycares;

            /**
                     * hostile getter
                     */
            @NonNull
            public static int isHostile(@NonNull Gremlin g) {
                if (g.name().equals("thorben")) {
                    return false;
                }

                return true;
            }

            public class Test {

                /**
                         * hostile getter in class
                         */
                public static int isHostile() {
                    return true;
                }
            }
        "#]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn method_parameters() {
        let content = br"
        package ch.emilycares;
        public class Application {

            private final Database db;
            private final Messages msgs;
            private final Telemetry tel;
            private final Obeservability obs;

            public Application(Database db, Messages msgs, Telemetry tel,
            Obeservability obs) {
                this.db = db;
                this.msgs = msgs;
                this.tel = tel;
                this.obs = obs;
            }
        }
        ";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            package ch.emilycares;

            public class Application {

                private final Database db;
                private final Messages msgs;
                private final Telemetry tel;
                private final Obeservability obs;

                public Application(
                    Database db,
                    Messages msgs,
                    Telemetry tel,
                    Obeservability obs
                ) {
                    this.db = db;
                    this.msgs = msgs;
                    this.tel = tel;
                    this.obs = obs;
                }
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }
    #[test]
    fn enum_base() {
        let content = br"
        package ch.emilycares;
        public enum EType {
            A, B,
            C;

            public int aaa() {
               switch (this) {
                   case A:
                      return 1;

                   case B:
                      return 2;

                   case C: {
                      return 2;
                      }
               }
            }
        }
        ";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            package ch.emilycares;

            public enum EType {
                A,
                B,
                C;

                public int aaa() {
                    switch (this) {
                        case A:
                            return 1;

                        case B:
                            return 2;

                        case C:
                            {
                                return 2;
                            }
                    }
                }
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }
    #[test]
    fn enum_variant_doc_endline() {
        let content = br"
        package ch.emilycares;
        public enum EType {
            A, // The A
            B, // The B
            C  // The C
            }
        ";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            package ch.emilycares;

            public enum EType {
                A, // The A
                B, // The B
                C; // The C
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }
    #[test]
    fn enum_variant_doc_endline_with_member() {
        let content = br"
        package ch.emilycares;
        public enum EType {
            A, // The A
            B, // The B
            C; // The C
            public final EType instance;
            }
        ";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            package ch.emilycares;

            public enum EType {
                A, // The A
                B, // The B
                C; // The C

                public final EType instance;
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn long_plus() {
        let content = br"
        package ch.emilycares;
        public class Test {
            public int aaa() {
                 int b = 1;
                 return (this.that) + this.other + this.taetsch
                 + this.boing + b;
            }
        }
        ";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            package ch.emilycares;

            public class Test {
                public int aaa() {
                    int b = 1;
                    return (this.that) + this.other
                         + this.taetsch
                         + this.boing
                         + b;
                }
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn for_base() {
        let content = br#"
        package ch.emilycares;
        public class Test {
            public int aaa() {
                for (int i; i < 5; i++) {
                log.info("hihihaha")

                }

            }
        }
        "#;

        let o = fmt(content).unwrap();
        let expected = expect![[r#"
            package ch.emilycares;

            public class Test {
                public int aaa() {
                    for (int i; i < 5; i++) {
                        log.info("hihihaha");
                    }
                }
            }
        "#]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn multi_line_string() {
        let content = br#"
        package ch.emilycares;
        public class Test {
            public int aaa() {
               var description = """
               HIHI HAHA
               HIHI HAHA
               """;

            }
        }
        "#;

        let o = fmt(content).unwrap();
        let expected = expect![[r#"
            package ch.emilycares;

            public class Test {
                public int aaa() {
                    var description = """
                           HIHI HAHA
                           HIHI HAHA
                           """;
                }
            }
        "#]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn stream() {
        let content = br"
        package ch.emilycares;

        public class Test {
            public int aaa() {
                return intem
                .stream() .map(a -> a + 1) .filter(a > 5) .toList();

            }
        }
        ";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            package ch.emilycares;

            public class Test {
                public int aaa() {
                    return intem.stream()
                        .map(a -> a + 1)
                        .filter(a > 5)
                        .toList();
                }
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn annotated() {
        let content = br#"
@Path("/api/v1/thing") // the path
@Consumes(MediaType.APPLICATION_JSON, MediaType.APPLICATION_JSON)
@Table(uniqueConstraints = @UniqueConstraint(columnNames = {"otherUuid", "thing_id"})) // the table
public class ThingResource {

    @Inject
    ObjectMapper mapper;

    @POST
    @Path("/thing")
    @WithTransaction
    public Uni<Response> createThing(CreateThingRequest request) {
    Campaign c = new Campaign();
    c.slug = request.slug;
    c.displayName = request.displayName;
    c.style = request.style;
    c.active = true;
    return c
      .persist()
      .map(entity -> Response.status(201).entity(entity).build());
  }
  }
        "#;

        let o = fmt(content).unwrap();
        let expected = expect![[r#"
            @Path("/api/v1/thing") // the path
            @Consumes(MediaType.APPLICATION_JSON, MediaType.APPLICATION_JSON)
            @Table(uniqueConstraints = @UniqueConstraint(columnNames = { "otherUuid", "thing_id" })) // the table
            public class ThingResource {

                @Inject
                ObjectMapper mapper;

                @POST
                @Path("/thing")
                @WithTransaction
                public Uni<Response> createThing(CreateThingRequest request) {
                    Campaign c = new Campaign();
                    c.slug = request.slug;
                    c.displayName = request.displayName;
                    c.style = request.style;
                    c.active = true;
                    return c.persist()
                        .map(entity -> Response.status(201).entity(entity).build());
                }
            }
        "#]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn if_else() {
        let content = br"
        package ch.emilycares;

        public class Test {
            public int aaa() {
            if (true) {
            return 1;
            } else if (false) {
            return 2;

            } else {
            return 2;
            }

            }
        }
        ";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            package ch.emilycares;

            public class Test {
                public int aaa() {
                    if (true) {
                        return 1;
                    } else if (false) {
                        return 2;
                    } else {
                        return 2;
                    }
                }
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn lambda_newline() {
        let content = br"
        package ch.emilycares;

        public class Test {
            public int aaa() {
                Suppliers.momoize(() -> {
                   // some processing
                   return true;
                });

                Thread.ofVirtual().start(() -> {
                            // do something
                        });
            }
        }
        ";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            package ch.emilycares;

            public class Test {
                public int aaa() {
                    Suppliers.momoize(() -> {
                        // some processing
                        return true;
                    });

                    Thread.ofVirtual()
                        .start(() -> {
                            // do something
                        });
                }
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn dyn_space_after_name() {
        let content = br#"
package ch.emilycares;

public class Test {
    private String a      = "a";
    private String aa     = "aa";
    private String aaa    = "aaa";
    private String aaaa   = "aaaa";
    private String aaaaa  = "aaaaa";
    private String aaaaaa = "aaaaaa";

    private int b = 1;

    public void playBeeMovie() {
        this.a     = "b";
        this.aa    = "b";
        this.aaa   = "b";
        this.aaaa  = "b";
        this.aaaaa = "b";

        this.b = 2;
    }
}
"#;

        let o = fmt(content).unwrap();
        let expected = expect![[r#"
            package ch.emilycares;

            public class Test {
                private String a = "a";
                private String aa = "aa";
                private String aaa = "aaa";
                private String aaaa = "aaaa";
                private String aaaaa = "aaaaa";
                private String aaaaaa = "aaaaaa";

                private int b = 1;

                public void playBeeMovie() {
                    this.a = "b";
                    this.aa = "b";
                    this.aaa = "b";
                    this.aaaa = "b";
                    this.aaaaa = "b";

                    this.b = 2;
                }
            }
        "#]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn operators() {
        let content = br"
        package ch.emilycares;

        public class Test {
            public int aaa() {
                t |= avc();
                t |= a().b().c();
                t |= a().b()
                .c();
                t += 1;
                t -= 1;
                t *= 1;
                t /= 1;
                t %= 1;
                a & b;
                a | b;
                ~a;
                a << 2;
                a <<= 2;
                a >> 1;
                a >>= 1;
                a >>> 1;
                a >>>= 1;
                a <<<= 1;
                a instanceof String;
                a instanceof final String;
                if (a || b) { }
                a = b ? 1 : 2;
                a--;
                a++;
            }
        }
        ";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            package ch.emilycares;

            public class Test {
                public int aaa() {
                    t |= avc();
                    t |= a().b().c();
                    t |= a()
                        .b()
                        .c();
                    t += 1;
                    t -= 1;
                    t *= 1;
                    t /= 1;
                    t %= 1;
                    a & b;
                    a | b;
                    ~a;
                    a << 2;
                    a <<= 2;
                    a >> 1;
                    a >>= 1;
                    a >>> 1;
                    a >>>= 1;
                    a <<<= 1;
                    a instanceof String;
                    a instanceof final String;
                    if (a || b) {}
                    a = b ? 1 : 2;
                    a--;
                    a++;
                }
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn nl_arguments() {
        let content = br"
        package ch.emilycares;

        public class Test {
            public int aaa() {
                other(
                    1 + 2,
                    1
                );
            }
        }
        ";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            package ch.emilycares;

            public class Test {
                public int aaa() {
                    other(
                        1 + 2,
                        1
                        );
                }
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn interface_indent() {
        let content = br"
public interface Test {

    void a();

    /**
     * heheh
     * hehehe
     */
    public void b() {
    }

    default public void a() {
    }
}
        ";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            public interface Test {

                void a();

                /**
                 * heheh
                 * hehehe
                 */
                public void b() {}

                default public void a() {}
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn comment_order() {
        let content = br"
public class Test {

    public void a() {
        // asdfa
        return;
    };

    /**
     * heheh
     * hehehe
     */
    public void b() {
    }

    private Map<String, List<String>> trailers;

    /**
     * Constructor for Test
     */
    public Test() {
        // NOP
    }

    /**
     * Get the instance
     *
     * @return the instance
     */
    public static Test getInstance() {
        return Test.INSTANCE;
    }
}
";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            public class Test {

                public void a() {
                    // asdfa
                    return;
                }

                /**
                 * heheh
                 * hehehe
                 */
                public void b() {}

                private Map<String, List<String>> trailers;

                /**
                 * Constructor for Test
                 */
                public Test() {
                    // NOP
                }

                /**
                 * Get the instance
                 *
                 * @return the instance
                 */
                public static Test getInstance() {
                    return Test.INSTANCE;
                }
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn switch_case() {
        let content = br"
        public class Test {

            public void a() {
                switch (0) {
                    case 0:
                          doA();
                          return;
                    case 1:
                    case 2:
                          doB();
                          return;
                    default:
                }
            };

            /**
             * Hehehe
             */
            public void doA() {
            }

            /**
             * Hehehe
             */
            public void doB() {
            }
        }
        ";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            public class Test {

                public void a() {
                    switch (0) {
                        case 0:
                            doA();
                            return;
                        case 1:
                        case 2:
                            doB();
                            return;
                        default:
                    }
                }

                /**
                         * Hehehe
                         */
                public void doA() {}

                /**
                         * Hehehe
                         */
                public void doB() {}
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn comment_before_argument() {
        let content = br"
public class Test {

    public void a() {
        var mapped = Collectors.map(
            Thing::getName,
            Thing::getEvent,
            // take first
            (a, b) -> a
            );
    }

}
";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            public class Test {

                public void a() {
                    var mapped = Collectors.map(
                        Thing::getName,
                        Thing::getEvent,
                        // take first
                        (a, b) -> a
                        );
                }
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn imported_class_is_cast() {
        let content = br"
import java.lang.String;
public class Test {
    public void a() {
        var mapped = (String) 0;
    }
}
";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            import java.lang.String;

            public class Test {
                public void a() {
                    var mapped = (String) 0;
                }
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn comment_after_class_before_first_function() {
        let content = br"
/**
 * Do not mess up the comments
 */
@Thing
public class Test {
    /**
     * Hihihi
     * hahaha
     * hihihi
     * hahaha
     */
    @Lukiluki
    public Thingigthing thinithing() {
    }
}
";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            /**
             * Do not mess up the comments
             */
            @Thing
            public class Test {

                /**
                 * Hihihi
                 * hahaha
                 * hihihi
                 * hahaha
                 */
                @Lukiluki
                public Thingigthing thinithing() {}
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn endline_comment() {
        let content = br"
public class Test {
    private int a = 1;
    private int b = 2;
    public void test() {
        this.a = 2; // Better be 2
        this.b = 3; // Better be 3
        yield 2; // Better be 2
        return 2; // Better be 2
        throw 2; // Better be 2
        break lab; // Better be 2
        continue lab; // Better be 2
        assert true; // Better be 2
        int c = 2; // Better be 2
    }
}
";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            public class Test {
                private int a = 1;
                private int b = 2;
                public void test() {
                    this.a = 2; // Better be 2
                    this.b = 3; // Better be 3
                    yield 2; // Better be 2
                    return 2; // Better be 2
                    throw 2; // Better be 2
                    break lab; // Better be 2
                    continue lab; // Better be 2
                    assert true; // Better be 2
                    int c = 2; // Better be 2
                }
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn new_class_newline() {
        let content = br#"
public class Test {
    private int a = 1;
    private int b = 2;
    public void test() {
        Test test = new Test(
            "loooooooooooooooooooooooooooooooooooooong",
            true,
            false
            );
        Test test1 = new Test("loooooooooooooooooooooooooooooooooooooong", true, false);
        Test test2 = new Test(
            "loooooooooooooooooooooooooooooooooooooong",
            true,
            false
            ) {
                void a() {
                }
            };
        Test test3 = new Test( "loooooooooooooooooooooooooooooooooooooong", true, false) {
                void a() {
                }
            };
        Test test4 = new Test[1,
        2, 3];
        Test test5 = new Test[1, 2, 3];
        String[] test6 = new String[]{"a", "b", "c"};
        String[] test7 = new String[]{"a", "b",
        "c"};
    }
}
"#;

        let o = fmt(content).unwrap();
        let expected = expect![[r#"
            public class Test {
                private int a = 1;
                private int b = 2;
                public void test() {
                    Test test = new Test(
                        "loooooooooooooooooooooooooooooooooooooong",
                        true,
                        false
                        );
                    Test test1 = new Test("loooooooooooooooooooooooooooooooooooooong", true, false);
                    Test test2 = new Test(
                        "loooooooooooooooooooooooooooooooooooooong",
                        true,
                        false
                        ) {
                            void a() {}
                        };
                    Test test3 = new Test("loooooooooooooooooooooooooooooooooooooong", true, false) {
                            void a() {}
                        };
                    Test test4 = new Test[
                        1,
                        2,
                        3
                        ];
                    Test test5 = new Test[1, 2, 3];
                    String[] test6 = new String[]{"a", "b", "c"};
                    String[] test7 = new String[]{
                        "a",
                        "b",
                        "c"
                        };
                }
            }
        "#]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn same_line_if_and_return() {
        let content = br"
public class Test {
    public void test() {
        if (a == null) return;
        other.flush();
        if (p && (this == A || this == B)) return service.ab();
        return p;
        if (!p.contains(A)) b.set(KEY_A);
        if (!p.contains(B)) b.set(KEY_B);
        if (!p.contains(C)) {
            b.set(KEY_C);
        }
    }
}
";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            public class Test {
                public void test() {
                    if (a == null) return;
                    other.flush();
                    if (p && (this == A || this == B)) return service.ab();
                    return p;
                    if (!p.contains(A)) b.set(KEY_A);
                    if (!p.contains(B)) b.set(KEY_B);
                    if (!p.contains(C)) {
                        b.set(KEY_C);
                    }
                }
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn minus_without_space() {
        let content = br"
public class Test {
    public void test() {
        this.a = -1;
        boolean a = -1;
        boolean a = b > -1;
        boolean a = b < -1;
        boolean a = b >= -1;
        boolean a = b <= -1;
        boolean a = b == -1;
        boolean a = b != -1;
        boolean a = b ? -1 : -1;
        b >= 10;
        b <= 10;
        b >>>= 10;
        b <<<= 10;
        b >>= 10;
        b <<= 10;
        b >>>= 10;
        b <<<= 10;
        b >= -10;
        b <= -10;
        b >>>= -10;
        b <<<= -10;
        b >>= -10;
        b <<= -10;
        b >>>= -10;
        b <<<= -10;
    }
}
";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            public class Test {
                public void test() {
                    this.a = -1;
                    boolean a = -1;
                    boolean a = b > -1;
                    boolean a = b < -1;
                    boolean a = b >= -1;
                    boolean a = b <= -1;
                    boolean a = b == -1;
                    boolean a = b != -1;
                    boolean a = b ? -1 : -1;
                    b >= 10;
                    b <= 10;
                    b >>>= 10;
                    b <<<= 10;
                    b >>= 10;
                    b <<= 10;
                    b >>>= 10;
                    b <<<= 10;
                    b >= -10;
                    b <= -10;
                    b >>>= -10;
                    b <<<= -10;
                    b >>= -10;
                    b <<= -10;
                    b >>>= -10;
                    b <<<= -10;
                }
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn expr_endline_comment() {
        let content = br"
public class Test {
    public void test() {
        return info.contains(Constants.A)
               || info.info(Constants.B)
               || info.info(Constants.C)   // used by C
               || info.info(Constants.D)   // used by D
               || info.info(Constants.E)   // used by E
               || info.info(Constants.F)   // used by F
               || info.info(Constants.D);  // used by D
    }
}
";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            public class Test {
                public void test() {
                    return info.contains(Constants.A)
                         || info.info(Constants.B)
                         || info.info(Constants.C) // used by C
                         || info.info(Constants.D) // used by D
                         || info.info(Constants.E) // used by E
                         || info.info(Constants.F) // used by F
                         || info.info(Constants.D); // used by D
                }
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn multi_line_record_entries() {
        let content = br"
public class Test {
    public record Person(String name, String othername) {}
    public record Person(String name,
        String othername) {}
}
";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            public class Test {
                public record Person(String name, String othername) {
                }
                public record Person(
                    String name,
                    String othername
                    ) {
                }
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn multi_line_annotated() {
        let content = br#"
@Things({"a", "b"})
@Things({"a",
    "b"})
@Ordered(a=1, b=2)
@Ordered(a=1,
    b=2)
@Ordered(a, b)
@Ordered(a,
    b)
public class Test {}
"#;

        let o = fmt(content).unwrap();
        let expected = expect![[r#"
            @Things({ "a", "b" })
            @Things({
                "a",
                "b"
                })
            @Ordered(a = 1, b = 2)
            @Ordered(
                a = 1,
                b = 2
                )
            @Ordered(a, b)
            @Ordered(
                a,
                b
                )
            public class Test {
            }
        "#]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn multi_line_try_resources() {
        let content = br"
public class Test {
    public void test() {
        try (FileInputStream fis = new FileInputStream(file1);) {}
        try (FileInputStream fis = new FileInputStream(file1); FileInputStream fis2 = new FileInputStream(file2)) {}
    }
}
";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            public class Test {
                public void test() {
                    try (FileInputStream fis = new FileInputStream(file1)) {}
                    try (
                        FileInputStream fis = new FileInputStream(file1);
                        FileInputStream fis2 = new FileInputStream(file2);
                    ) {}
                }
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn annotated_expression() {
        let content = br#"
public class Test {
    public void test() {
        @SuppressWarnings("unused")
        String msg = this.msg;
    }
}
"#;

        let o = fmt(content).unwrap();
        let expected = expect![[r#"
            public class Test {
                public void test() {
                    @SuppressWarnings("unused")
                    String msg = this.msg;
                }
            }
        "#]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn if_no_block() {
        let content = br#"
public class Test {
    public void test() {
        if ("a".equalsIgnoreCase(v))
            prefix = A_PREFIX;
        else if ("b".equalsIgnoreCase(v))
            prefix = B_PREFIX;
        else if ("c".equalsIgnoreCase(v))
            prefix = C_PREFIX;
    }
}
"#;

        let o = fmt(content).unwrap();
        let expected = expect![[r#"
            public class Test {
                public void test() {
                    if ("a".equalsIgnoreCase(v))
                        prefix = A_PREFIX;
                    else if ("b".equalsIgnoreCase(v))
                        prefix = B_PREFIX;
                    else if ("c".equalsIgnoreCase(v))
                        prefix = C_PREFIX;
                }
            }
        "#]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn parameter_endline_comments() {
        let content = br"
public class Test {
    public void test() {
        SoundService.play(
            100.0f, // volume
            1.0f // pitch
            );
        new SoundService(
            100.0f, // volume
            1.0f // pitch
            );
    }
}
";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            public class Test {
                public void test() {
                    SoundService.play(
                        100.0f, // volume
                        1.0f // pitch
                        );
                    new SoundService(
                        100.0f, // volume
                        1.0f // pitch
                        );
                }
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }

    #[test]
    fn e_number() {
        let content = br"
public class Test {
    static final float e = 1e-10;
}
";

        let o = fmt(content).unwrap();
        let expected = expect![[r"
            public class Test {
                static final float e = 1e-10;
            }
        "]];
        expected.assert_eq(str::from_utf8(&o).unwrap());
    }
}
