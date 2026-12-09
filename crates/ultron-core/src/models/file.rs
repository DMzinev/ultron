//! File records and language categories for Ultron Core.

use crate::ids::PosixPath;
use serde::{Deserialize, Serialize};

/// Supported programming languages in Ultron.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Language {
    Rust,
    Python,
    TypeScript,
    JavaScript,
    C,
    Cpp,
    CSharp,
    Go,
    Java,
    Sql,
    GDScript,
    Lua,
    Unknown,
}

impl Language {
    pub fn from_extension(ext: &str) -> Self {
        match ext.to_lowercase().as_str() {
            "rs" => Language::Rust,
            "py" | "pyi" => Language::Python,
            "ts" | "tsx" => Language::TypeScript,
            "js" | "jsx" | "mjs" | "cjs" => Language::JavaScript,
            "c" => Language::C,
            "cpp" | "cc" | "cxx" | "hpp" | "h" => Language::Cpp,
            "cs" => Language::CSharp,
            "go" => Language::Go,
            "java" => Language::Java,
            "sql" | "ddl" => Language::Sql,
            "gd" => Language::GDScript,
            "lua" => Language::Lua,
            _ => Language::Unknown,
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Language::Rust => "Rust",
            Language::Python => "Python",
            Language::TypeScript => "TypeScript",
            Language::JavaScript => "JavaScript",
            Language::C => "C",
            Language::Cpp => "C++",
            Language::CSharp => "C#",
            Language::Go => "Go",
            Language::Java => "Java",
            Language::Sql => "SQL",
            Language::GDScript => "GDScript",
            Language::Lua => "Lua",
            Language::Unknown => "Unknown",
        }
    }
}

/// Category of file in the codebase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FileCategory {
    Source,
    Test,
    Documentation,
    Configuration,
    Asset,
}

/// Metadata and statistics for a single source file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileRecord {
    pub path: PosixPath,
    pub language: Language,
    pub category: FileCategory,
    pub line_count: usize,
    pub code_line_count: usize,
    pub comment_line_count: usize,
    pub sha256_hash: String,
    pub is_hub: bool,
}

impl FileRecord {
    pub fn new(path: PosixPath, language: Language, line_count: usize, hash: String) -> Self {
        let is_test = path.as_str().contains("test") || path.as_str().contains("spec");
        let category = if is_test {
            FileCategory::Test
        } else {
            FileCategory::Source
        };

        Self {
            path,
            language,
            category,
            line_count,
            code_line_count: line_count,
            comment_line_count: 0,
            sha256_hash: hash,
            is_hub: false,
        }
    }
}
