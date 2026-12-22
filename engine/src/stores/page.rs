use serde::{Deserialize, Serialize};

/// Página de resultados devuelta por consultas paginadas junto al total coincidente.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct QueryResult<T> {
    pub items: Vec<T>,
    pub total: u64,
}

impl<T> QueryResult<T> {
    /// Construye una página de resultados a partir de sus elementos y el conteo total.
    pub fn new(items: Vec<T>, total: u64) -> Self {
        Self { items, total }
    }

    /// Transforma cada elemento preservando el `total` de la consulta.
    pub fn map<U>(self, f: impl FnMut(T) -> U) -> QueryResult<U> {
        QueryResult { items: self.items.into_iter().map(f).collect(), total: self.total }
    }
}
