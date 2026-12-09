//! Lean multi-language symbol table indexer over SymbolRecords.

use std::collections::HashMap;
use ultron_core::{PosixPath, SymbolRecord};

/// Multi-language symbol index for fast qualified and bare name resolution.
#[derive(Debug, Clone, Default)]
pub struct SymbolTable<'a> {
    by_name: HashMap<&'a str, Vec<&'a SymbolRecord>>,
    by_qualified: HashMap<&'a str, &'a SymbolRecord>,
    by_file: HashMap<&'a PosixPath, Vec<&'a SymbolRecord>>,
}

impl<'a> SymbolTable<'a> {
    /// Create an empty symbol table index.
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a symbol table index from an iterator of symbol slices.
    pub fn build(symbols_iter: impl IntoIterator<Item = &'a SymbolRecord>) -> Self {
        let mut table = Self::new();
        for sym in symbols_iter {
            table.insert(sym);
        }
        table
    }

    /// Insert a symbol record into the index.
    pub fn insert(&mut self, symbol: &'a SymbolRecord) {
        self.by_name
            .entry(symbol.name.as_str())
            .or_default()
            .push(symbol);

        if let Some(ref qname) = symbol.qualified_name {
            self.by_qualified.insert(qname.as_str(), symbol);
        }

        self.by_file
            .entry(&symbol.file_path)
            .or_default()
            .push(symbol);
    }

    /// Look up all symbols matching a given bare identifier name.
    pub fn lookup_name(&self, name: &str) -> &[&'a SymbolRecord] {
        self.by_name.get(name).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// Look up a symbol by its canonical qualified name.
    pub fn lookup_qualified(&self, qname: &str) -> Option<&'a SymbolRecord> {
        self.by_qualified.get(qname).copied()
    }

    /// Check if a symbol identifier exists anywhere in the indexed codebase.
    pub fn contains_symbol(&self, name: &str) -> bool {
        self.by_name.contains_key(name)
    }

    /// Get all symbols defined within a specific file.
    pub fn symbols_in_file(&self, path: &PosixPath) -> &[&'a SymbolRecord] {
        self.by_file.get(path).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// Total count of indexed symbols.
    pub fn len(&self) -> usize {
        self.by_name.values().map(|v| v.len()).sum()
    }

    /// Check if index is empty.
    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ultron_core::SymbolKind;

    #[test]
    fn test_symbol_table_lookups() {
        let file1 = PosixPath::new("src/auth.rs");
        let file2 = PosixPath::new("src/db.rs");

        let sym1 = SymbolRecord::new(file1.clone(), "login".into(), SymbolKind::Function, 10, 20)
            .with_qualified_name("crate::auth::login");
        let sym2 = SymbolRecord::new(file2.clone(), "login".into(), SymbolKind::Function, 15, 30)
            .with_qualified_name("crate::db::login");
        let sym3 = SymbolRecord::new(file2.clone(), "query".into(), SymbolKind::Function, 40, 50);

        let list = vec![sym1, sym2, sym3];
        let table = SymbolTable::build(&list);

        assert_eq!(table.len(), 3);
        assert!(table.contains_symbol("login"));
        assert!(table.contains_symbol("query"));
        assert!(!table.contains_symbol("phantom_func"));

        let logins = table.lookup_name("login");
        assert_eq!(logins.len(), 2);

        let qualified = table.lookup_qualified("crate::auth::login").unwrap();
        assert_eq!(qualified.file_path, file1);

        let db_symbols = table.symbols_in_file(&file2);
        assert_eq!(db_symbols.len(), 2);
    }
}
