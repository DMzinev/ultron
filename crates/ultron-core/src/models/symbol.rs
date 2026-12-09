//! Symbol definitions, signatures, and contracts for Ultron Core.

use crate::ids::{PosixPath, SymbolId};
use serde::{Deserialize, Serialize};

/// Kind of symbol extracted from the syntax tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SymbolKind {
    Function,
    Method,
    Class,
    Struct,
    Trait,
    Interface,
    Enum,
    Variable,
    Constant,
    TypeAlias,
}

/// Parameter definition for functions and methods.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Parameter {
    pub name: String,
    pub type_annotation: Option<String>,
    pub default_value: Option<String>,
    pub is_variadic: bool,
}

/// Signature specification for contracts and call site validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signature {
    pub name: String,
    pub parameters: Vec<Parameter>,
    pub return_type: Option<String>,
    pub is_async: bool,
    pub is_public: bool,
}

impl Signature {
    pub fn min_args(&self) -> usize {
        self.parameters
            .iter()
            .take_while(|p| p.default_value.is_none() && !p.is_variadic)
            .count()
    }

    pub fn max_args(&self) -> Option<usize> {
        if self.parameters.iter().any(|p| p.is_variadic) {
            None
        } else {
            Some(self.parameters.len())
        }
    }
}

/// Full record for an indexed symbol.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SymbolRecord {
    pub id: SymbolId,
    pub file_path: PosixPath,
    pub name: String,
    pub kind: SymbolKind,
    pub line_start: u32,
    pub line_end: u32,
    pub signature: Option<Signature>,
    pub cyclomatic_complexity: u32,
    pub is_exported: bool,
    pub qualified_name: Option<String>,
}

impl SymbolRecord {
    pub fn new(
        file_path: PosixPath,
        name: String,
        kind: SymbolKind,
        line_start: u32,
        line_end: u32,
    ) -> Self {
        let id = SymbolId::new(&file_path, &name);
        Self {
            id,
            file_path,
            name,
            kind,
            line_start,
            line_end,
            signature: None,
            cyclomatic_complexity: 1,
            is_exported: true,
            qualified_name: None,
        }
    }

    pub fn with_qualified_name(mut self, qname: impl Into<String>) -> Self {
        self.qualified_name = Some(qname.into());
        self
    }
}
