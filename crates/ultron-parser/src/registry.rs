//! Parser registry and grammar dispatch across multiple languages.

use crate::error::{ParserError, Result};
use tree_sitter::Parser;
use ultron_core::Language;

pub struct ParserRegistry;

impl ParserRegistry {
    /// Create a configured Tree-sitter parser for the given language.
    pub fn get_parser(language: Language) -> Result<Parser> {
        let mut parser = Parser::new();
        match language {
            Language::Python => {
                parser
                    .set_language(&tree_sitter_python::language())
                    .map_err(|e| ParserError::LanguageInit(e.to_string()))?;
            }
            Language::JavaScript => {
                parser
                    .set_language(&tree_sitter_javascript::language())
                    .map_err(|e| ParserError::LanguageInit(e.to_string()))?;
            }
            Language::TypeScript => {
                parser
                    .set_language(&tree_sitter_typescript::language_typescript())
                    .map_err(|e| ParserError::LanguageInit(e.to_string()))?;
            }
            Language::Rust => {
                parser
                    .set_language(&tree_sitter_rust::language())
                    .map_err(|e| ParserError::LanguageInit(e.to_string()))?;
            }
            Language::C => {
                parser
                    .set_language(&tree_sitter_c::language())
                    .map_err(|e| ParserError::LanguageInit(e.to_string()))?;
            }
            Language::Cpp => {
                parser
                    .set_language(&tree_sitter_cpp::language())
                    .map_err(|e| ParserError::LanguageInit(e.to_string()))?;
            }
            Language::Go => {
                parser
                    .set_language(&tree_sitter_go::language())
                    .map_err(|e| ParserError::LanguageInit(e.to_string()))?;
            }
            Language::Java => {
                parser
                    .set_language(&tree_sitter_java::language())
                    .map_err(|e| ParserError::LanguageInit(e.to_string()))?;
            }
            other => {
                return Err(ParserError::UnsupportedLanguage(format!(
                    "{:?} grammar not compiled into core registry",
                    other
                )));
            }
        }
        Ok(parser)
    }
}
