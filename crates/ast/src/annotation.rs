//! Parsing functions for defining annotation
use my_string::NuVec;

use crate::{
    ExpressionOptions,
    error::{AstError, GetStartEnd, assert_token},
    lexer::{PositionToken, Token},
    parse_annotated, parse_annotated_list, parse_array_with_annotated, parse_expression,
    parse_jtype, parse_name, parse_name_single, parse_thing,
    types::{
        AstAnnotated, AstAnnotatedFieldAssignment, AstAnnotatedFieldValue, AstAnnotation,
        AstAnnotationField, AstAvailability, AstRange, AstThing, AstThingAttributes,
    },
};

/// `@interface Overwrite`
pub fn parse_annotation(
    tokens: &[PositionToken],
    pos: usize,
    availability: AstAvailability,
    attributes: AstThingAttributes,
    annotated: Vec<AstAnnotated>,
    start: &PositionToken,
) -> Result<(AstThing, usize), AstError> {
    let (name, pos) = parse_name_single(tokens, pos)?;
    let pos = assert_token(tokens, pos, Token::LeftParenCurly)?;
    let mut pos = pos;
    let mut errors = [const { None }; 2];
    let mut fields = vec![];
    let mut inner = vec![];
    loop {
        errors.fill(None);
        if let Ok(npos) = assert_token(tokens, pos, Token::RightParenCurly) {
            pos = npos;
            break;
        }
        match parse_annotation_field(tokens, pos) {
            Ok((field, npos)) => {
                fields.push(field);
                pos = npos;
                continue;
            }
            Err(e) => {
                errors[0] = Some((NuVec::new_static(b"annotation field"), e));
            }
        }
        match parse_thing(tokens, pos) {
            Ok((thing, npos)) => {
                pos = npos;
                inner.push(thing);
                continue;
            }
            Err(e) => {
                errors[1] = Some((NuVec::new_static(b"thing"), e));
            }
        }
        return Err(AstError::AllChildrenFailed2 {
            parent: NuVec::new_static(b"annotation"),
            errors: Box::new(errors),
        });
    }
    let end = tokens.end(pos)?;
    Ok((
        AstThing::Annotation(AstAnnotation {
            range: AstRange::from_position_token(start, end),
            availability,
            attributes,
            annotated,
            name,
            fields,
            inner,
        }),
        pos,
    ))
}

/// `String[] value()`;
/// `String[] value() default 1`;
/// `String[] value() = 1`;
pub fn parse_annotation_field(
    tokens: &[PositionToken],
    pos: usize,
) -> Result<(AstAnnotationField, usize), AstError> {
    let start = tokens.get(pos).ok_or_else(AstError::eof)?;
    let mut availability = AstAvailability::empty();
    let mut annotated = Vec::new();
    let mut pos = pos;
    loop {
        let t = tokens.get(pos).ok_or_else(AstError::eof)?;
        match t.token {
            Token::Public => availability |= AstAvailability::Public,
            Token::Private => availability |= AstAvailability::Private,
            Token::Protected => availability |= AstAvailability::Protected,
            Token::Static => availability |= AstAvailability::Static,
            Token::Final => availability |= AstAvailability::Final,
            Token::At => {
                let (annotated_after, npos) = parse_annotated(tokens, pos)?;
                pos = npos;
                annotated.push(annotated_after);
                continue;
            }
            _ => break,
        }
        pos = pos.saturating_add(1);
    }
    let (jtype, pos) = parse_jtype(tokens, pos)?;
    let (name, mut pos) = parse_name(tokens, pos)?;
    if let Ok(npos) = assert_token(tokens, pos, Token::LeftParen) {
        let npos = assert_token(tokens, npos, Token::RightParen)?;
        pos = npos;
    }
    let mut assignment = AstAnnotatedFieldAssignment::None;
    if let Ok(npos) = assert_token(tokens, pos, Token::Default) {
        assignment = AstAnnotatedFieldAssignment::Default;
        pos = npos;
    } else if let Ok(npos) = assert_token(tokens, pos, Token::Equal) {
        assignment = AstAnnotatedFieldAssignment::Equal;
        pos = npos;
    }
    let (value, pos) = parse_annotation_field_value(tokens, pos)?;
    let pos = assert_token(tokens, pos, Token::Semicolon)?;
    let end = tokens.end(pos)?;
    Ok((
        AstAnnotationField {
            range: AstRange::from_position_token(start, end),
            availability,
            annotated,
            jtype,
            name,
            assignment,
            value,
        },
        pos,
    ))
}

/// `@Annot`
/// `{ @Annot }`
/// `1`
pub fn parse_annotation_field_value(
    tokens: &[PositionToken],
    pos: usize,
) -> Result<(AstAnnotatedFieldValue, usize), AstError> {
    let mut errors = [const { None }; 4];
    let mut annotated = Vec::new();
    match parse_expression(tokens, pos, &ExpressionOptions::empty()) {
        Ok((e, npos)) => {
            return Ok((AstAnnotatedFieldValue::Expression(e), npos));
        }
        Err(e) => {
            errors[0] = Some((NuVec::new_static(b"annotation field default expression"), e));
        }
    }
    match parse_annotated_list(tokens, pos, &mut annotated) {
        Ok(npos) => {
            if !annotated.is_empty() {
                return Ok((AstAnnotatedFieldValue::Annotated(annotated), npos));
            }
        }
        Err(e) => {
            errors[1] = Some((NuVec::new_static(b"annotation field default expression"), e));
        }
    }
    match parse_array_with_annotated(tokens, pos, &ExpressionOptions::empty()) {
        Ok((v, npos)) => {
            return Ok((AstAnnotatedFieldValue::AstValuesWithAnnotated(v), npos));
        }
        Err(e) => {
            errors[2] = Some((
                NuVec::new_static(b"annotation field value array with annotated"),
                e,
            ));
        }
    }
    match assert_token(tokens, pos, Token::Semicolon) {
        Ok(_) => {
            return Ok((AstAnnotatedFieldValue::None, pos));
        }
        Err(e) => {
            errors[3] = Some((NuVec::new_static(b"annotation field value semicolon"), e));
        }
    }
    Err(AstError::AllChildrenFailed4 {
        parent: NuVec::new_static(b"annotation field value"),
        errors: Box::new(errors),
    })
}
