//! Owned CSS parse errors collected for embedders.

use cssparser::{ParseErrorKind, SourceLocation, ToCss as _};
use std::sync::{Arc, Mutex};
use style::error_reporting::{ContextualParseError, ParseErrorReporter};
use style::stylesheets::UrlExtraData;
use style_traits::StyleParseErrorKind;

/// What kind of CSS construct Stylo dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CssErrorKind {
    UnsupportedProperty,
    InvalidValue,
    UnsupportedSelector,
    UnsupportedRule,
    InvalidRule,
    UnsupportedDescriptor,
}

/// One CSS parse error, copied out of Stylo's borrowed error type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CssParseError {
    /// Stylesheet URL, `<style>`, or `style=""`.
    pub source: String,
    /// One-based line in the stylesheet or attribute.
    pub line: u32,
    /// One-based column in UTF-16 code units.
    pub column: u32,
    pub kind: CssErrorKind,
    /// The nearest selector for a style-rule declaration, when Stylo reports one.
    pub selector: Option<String>,
    pub property: Option<String>,
    pub value: Option<String>,
    /// The declaration, descriptor, rule prelude or rule text Stylo reported.
    pub declaration: String,
    /// Stylo's human-readable error message.
    pub message: String,
}

pub(crate) type CssErrorSink = Arc<Mutex<Vec<CssParseError>>>;

pub(crate) struct CssErrorReporter {
    errors: CssErrorSink,
    source: Option<String>,
}

impl CssErrorReporter {
    pub(crate) fn new(errors: CssErrorSink, source: Option<String>) -> Self {
        Self { errors, source }
    }
}

fn split_declaration(declaration: &str) -> (Option<String>, Option<String>) {
    if let Some((property, value)) = declaration.split_once(':') {
        let property = property.trim();
        let value = value.trim();
        return (
            (!property.is_empty()).then(|| property.to_string()),
            (!value.is_empty()).then(|| value.to_string()),
        );
    }
    let property = declaration.trim();
    ((!property.is_empty()).then(|| property.to_string()), None)
}

fn selector_string(
    selectors: &[selectors::parser::SelectorList<style::selector_parser::SelectorImpl>],
) -> Option<String> {
    selectors.last().map(|selector| selector.to_css_string())
}

impl CssParseError {
    fn from_contextual(
        source: String,
        location: SourceLocation,
        error: &ContextualParseError,
    ) -> Self {
        let message = error.to_string();
        let (kind, selector, declaration) = match error {
            ContextualParseError::UnsupportedPropertyDeclaration(
                declaration,
                parse_error,
                selectors,
            ) => {
                let kind = if matches!(
                    parse_error.kind,
                    ParseErrorKind::Custom(StyleParseErrorKind::UnknownProperty)
                ) {
                    CssErrorKind::UnsupportedProperty
                } else {
                    CssErrorKind::InvalidValue
                };
                (kind, selector_string(selectors), (*declaration).to_string())
            }
            ContextualParseError::UnsupportedPropertyDescriptor(declaration, _)
            | ContextualParseError::UnsupportedFontFaceDescriptor(declaration, _)
            | ContextualParseError::UnsupportedFontFeatureValuesDescriptor(declaration, _)
            | ContextualParseError::UnsupportedFontPaletteValuesDescriptor(declaration, _)
            | ContextualParseError::UnsupportedViewportDescriptorDeclaration(declaration, _)
            | ContextualParseError::UnsupportedCounterStyleDescriptorDeclaration(declaration, _)
            | ContextualParseError::UnsupportedViewTransitionDescriptor(declaration, _) => (
                CssErrorKind::UnsupportedDescriptor,
                None,
                (*declaration).to_string(),
            ),
            ContextualParseError::InvalidKeyframeRule(rule, _)
            | ContextualParseError::InvalidFontFeatureValuesRule(rule, _)
            | ContextualParseError::InvalidRule(rule, _)
            | ContextualParseError::InvalidMediaRule(rule, _) => {
                (CssErrorKind::InvalidRule, None, (*rule).to_string())
            }
            ContextualParseError::UnsupportedRule(rule, _) => {
                (CssErrorKind::UnsupportedRule, None, (*rule).to_string())
            }
            ContextualParseError::UnsupportedValue(value, _) => {
                (CssErrorKind::InvalidValue, None, (*value).to_string())
            }
            ContextualParseError::NeverMatchingHostSelector(selector) => (
                CssErrorKind::UnsupportedSelector,
                Some(selector.clone()),
                selector.clone(),
            ),
            ContextualParseError::InvalidCounterStyleWithoutSymbols(system)
            | ContextualParseError::InvalidCounterStyleNotEnoughSymbols(system) => {
                (CssErrorKind::InvalidRule, None, system.clone())
            }
            ContextualParseError::InvalidCounterStyleWithoutAdditiveSymbols
            | ContextualParseError::InvalidCounterStyleExtendsWithSymbols
            | ContextualParseError::InvalidCounterStyleExtendsWithAdditiveSymbols => {
                (CssErrorKind::InvalidRule, None, String::new())
            }
        };
        let declaration = declaration.trim().trim_end_matches([';', '{']).trim().to_string();
        // Only declarations are `property: value`; a rule prelude or selector also
        // contains colons (`a:hover`, `::-webkit-scrollbar`) and must stay whole.
        let is_declaration = matches!(
            error,
            ContextualParseError::UnsupportedPropertyDeclaration(..)
        ) || kind == CssErrorKind::UnsupportedDescriptor;
        let (property, value) = if is_declaration {
            split_declaration(&declaration)
        } else {
            (None, None)
        };
        Self {
            source,
            line: location.line + 1,
            column: location.column,
            kind,
            selector,
            property,
            value,
            declaration,
            message,
        }
    }
}

impl ParseErrorReporter for CssErrorReporter {
    fn report_error(
        &self,
        url: &UrlExtraData,
        location: SourceLocation,
        error: ContextualParseError,
    ) {
        let source = self
            .source
            .clone()
            .unwrap_or_else(|| url.as_str().to_string());
        let error = CssParseError::from_contextual(source, location, &error);
        if let Ok(mut errors) = self.errors.lock() {
            errors.push(error);
        }
    }
}
