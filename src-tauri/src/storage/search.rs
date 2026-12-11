//! M12 persistence: the local discovery index over the social records.
//!
//! Two tables: `social_search_docs` holds one row per indexed document, and
//! `social_search_terms` is an inverted index of its tokens. Reindexing is
//! incremental and idempotent — the caller hands over the documents that
//! should exist right now, everything else is dropped, and writing the same set
//! twice leaves the same rows behind. That keeps the index a pure function of
//! the social tables, so a restart or a replayed peer frame can never leave a
//! stale hit pointing at a title that is gone.

use std::collections::BTreeSet;

use rusqlite::params;

use super::sqlite::MoviePartyDb;
use super::StorageError;
use crate::social::search::{
    doc_terms, rank, query_terms, IndexedDoc, SearchDoc, SearchHit, SearchKind, TermRow, SEARCH_LIMIT_MAX,
};

fn storage_error(error: impl std::fmt::Display) -> StorageError {
    StorageError::Sqlite(error.to_string())
}

fn lock<T>(mutex: &std::sync::Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>, StorageError> {
    mutex
        .lock()
        .map_err(|e| StorageError::Sqlite(format!("lock poisoned: {e}")))
}

impl MoviePartyDb {
    /// Make the index match exactly `docs`, and return how many documents it
    /// now holds.
    ///
    /// Idempotent: the same input twice leaves the same rows. Incremental: an
    /// unchanged document keeps its row, a changed one has its tokens rewritten
    /// and a removed one disappears with all of its tokens.
    pub fn reindex_social(&self, docs: &[SearchDoc]) -> Result<usize, StorageError> {
        let mut guard = lock(&self.conn)?;
        let tx = guard.transaction().map_err(storage_error)?;

        let mut wanted: BTreeSet<(String, String)> = BTreeSet::new();
        for doc in docs {
            wanted.insert((doc.kind.as_str().to_string(), doc.document_id.clone()));
        }

        let mut existing: Vec<(String, String)> = Vec::new();
        {
            let mut stmt = tx
                .prepare("SELECT kind, document_id FROM social_search_docs")
                .map_err(storage_error)?;
            let rows = stmt
                .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))
                .map_err(storage_error)?;
            for row in rows {
                existing.push(row.map_err(storage_error)?);
            }
        }
        for (kind, document_id) in existing {
            if wanted.contains(&(kind.clone(), document_id.clone())) {
                continue;
            }
            tx.execute(
                "DELETE FROM social_search_terms WHERE kind = ?1 AND document_id = ?2",
                params![kind, document_id],
            )
            .map_err(storage_error)?;
            tx.execute(
                "DELETE FROM social_search_docs WHERE kind = ?1 AND document_id = ?2",
                params![kind, document_id],
            )
            .map_err(storage_error)?;
        }

        for doc in docs {
            let kind = doc.kind.as_str();
            tx.execute(
                "INSERT INTO social_search_docs
                    (kind, document_id, title, note, provider, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(kind, document_id) DO UPDATE SET
                    title = excluded.title,
                    note = excluded.note,
                    provider = excluded.provider,
                    updated_at_ms = excluded.updated_at_ms",
                params![
                    kind,
                    doc.document_id,
                    doc.title,
                    doc.note,
                    doc.provider,
                    doc.updated_at_ms,
                ],
            )
            .map_err(storage_error)?;
            tx.execute(
                "DELETE FROM social_search_terms WHERE kind = ?1 AND document_id = ?2",
                params![kind, doc.document_id],
            )
            .map_err(storage_error)?;
            for term in doc_terms(doc) {
                tx.execute(
                    "INSERT INTO social_search_terms
                        (term, kind, document_id, field, occurrences)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(term, kind, document_id, field) DO UPDATE SET
                        occurrences = excluded.occurrences",
                    params![
                        term.term,
                        kind,
                        doc.document_id,
                        term.field.as_str(),
                        term.occurrences,
                    ],
                )
                .map_err(storage_error)?;
            }
        }

        tx.commit().map_err(storage_error)?;
        Ok(docs.len())
    }

    /// Rank the indexed documents against `query`, optionally limited to some
    /// kinds.
    ///
    /// One indexed lookup per query term; the scoring itself is the pure
    /// function in `social::search`, so this method only assembles the rows.
    pub fn search_social(
        &self,
        query: &str,
        kinds: &[SearchKind],
        limit: usize,
    ) -> Result<Vec<SearchHit>, StorageError> {
        let terms = query_terms(query);
        let limit = limit.clamp(1, SEARCH_LIMIT_MAX);
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let conn = lock(&self.conn)?;
        let mut docs: Vec<IndexedDoc> = Vec::new();
        {
            let mut sql = String::from(
                "SELECT d.kind, d.document_id, d.title, d.note, d.provider, d.updated_at_ms,
                        t.term, t.field, t.occurrences
                 FROM social_search_terms t
                 JOIN social_search_docs d
                   ON d.kind = t.kind AND d.document_id = t.document_id
                 WHERE ",
            );
            for index in 0..terms.len() {
                if index > 0 {
                    sql.push_str(" OR ");
                }
                sql.push_str(&format!("t.term LIKE ?{} || '%' ESCAPE '\\'", index + 1));
            }
            sql.push_str(" ORDER BY d.kind, d.document_id, t.field, t.term");

            let mut stmt = conn.prepare(&sql).map_err(storage_error)?;
            let mut rows = stmt
                .query(rusqlite::params_from_iter(terms.iter()))
                .map_err(storage_error)?;
            let mut seen: BTreeSet<(String, String, String, String)> = BTreeSet::new();
            while let Some(row) = rows.next().map_err(storage_error)? {
                let kind_raw: String = row.get(0).map_err(storage_error)?;
                let Some(kind) = SearchKind::parse(&kind_raw) else {
                    continue;
                };
                let field_raw: String = row.get(7).map_err(storage_error)?;
                let Some(field) = crate::social::search::Field::parse(&field_raw) else {
                    continue;
                };
                let occurrences: i64 = row.get(8).map_err(storage_error)?;
                let document_id: String = row.get(1).map_err(storage_error)?;
                let term: String = row.get(6).map_err(storage_error)?;
                if !seen.insert((
                    kind_raw,
                    document_id.clone(),
                    field_raw,
                    term.clone(),
                )) {
                    continue;
                }
                let indexed_doc = SearchDoc {
                    kind,
                    document_id,
                    title: row.get(2).map_err(storage_error)?,
                    note: row.get(3).map_err(storage_error)?,
                    provider: row.get(4).map_err(storage_error)?,
                    updated_at_ms: row.get(5).map_err(storage_error)?,
                };
                let term_row = TermRow {
                    term,
                    field,
                    occurrences: u32::try_from(occurrences.max(0)).unwrap_or(u32::MAX),
                };
                match docs.iter_mut().find(|indexed| {
                    indexed.doc.kind == indexed_doc.kind
                        && indexed.doc.document_id == indexed_doc.document_id
                }) {
                    Some(indexed) => indexed.terms.push(term_row),
                    None => docs.push(IndexedDoc {
                        doc: indexed_doc,
                        terms: vec![term_row],
                    }),
                }
            }
        }
        Ok(rank(&docs, query, kinds, limit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> MoviePartyDb {
        MoviePartyDb::open_in_memory().expect("in-memory database")
    }

    fn doc(kind: SearchKind, id: &str, title: &str, note: &str, provider: &str) -> SearchDoc {
        SearchDoc {
            kind,
            document_id: id.to_string(),
            title: title.to_string(),
            note: note.to_string(),
            provider: provider.to_string(),
            updated_at_ms: 1_000,
        }
    }

    #[test]
    fn reindexing_the_same_documents_twice_changes_nothing() {
        let db = db();
        let docs = vec![
            doc(SearchKind::Recommendation, "rec-1", "Arrival", "slow burn", ""),
            doc(SearchKind::History, "h-1", "The Bear", "", "netflix"),
        ];
        assert_eq!(db.reindex_social(&docs).unwrap(), 2);
        let first = db.search_social("arrival", &[], 30).unwrap();
        assert_eq!(db.reindex_social(&docs).unwrap(), 2);
        assert_eq!(db.search_social("arrival", &[], 30).unwrap(), first);
        assert_eq!(db.search_social("arrival", &[], 30).unwrap().len(), 1);
    }

    #[test]
    fn reindexing_drops_documents_that_are_no_longer_shared() {
        let db = db();
        db.reindex_social(&[
            doc(SearchKind::Recommendation, "rec-1", "Arrival", "", ""),
            doc(SearchKind::Recommendation, "rec-2", "Dune", "", ""),
        ])
        .unwrap();
        assert_eq!(db.search_social("arrival", &[], 30).unwrap().len(), 1);

        db.reindex_social(&[doc(SearchKind::Recommendation, "rec-2", "Dune", "", "")])
            .unwrap();
        assert!(db.search_social("arrival", &[], 30).unwrap().is_empty());
        assert_eq!(db.search_social("dune", &[], 30).unwrap().len(), 1);
    }

    #[test]
    fn a_renamed_document_is_found_only_by_its_new_title() {
        let db = db();
        db.reindex_social(&[doc(SearchKind::History, "h-1", "Arrival", "", "")])
            .unwrap();
        db.reindex_social(&[doc(SearchKind::History, "h-1", "Contact", "", "")])
            .unwrap();
        assert!(db.search_social("arrival", &[], 30).unwrap().is_empty());
        assert_eq!(db.search_social("contact", &[], 30).unwrap().len(), 1);
    }

    #[test]
    fn search_returns_ranked_hits_with_the_matching_fields() {
        let db = db();
        db.reindex_social(&[
            doc(SearchKind::Recommendation, "rec-1", "Dark City", "", ""),
            doc(SearchKind::Recommendation, "rec-2", "Heat", "a riff on dark city", ""),
            doc(SearchKind::History, "h-1", "The Bear", "", "netflix"),
        ])
        .unwrap();

        let hits = db.search_social("dark city", &[], 30).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].document_id, "rec-1");
        assert_eq!(hits[0].title, "Dark City");
        assert_eq!(hits[0].matched_terms, vec!["dark", "city"]);

        let only_history = db
            .search_social("netflix", &[SearchKind::History], 30)
            .unwrap();
        assert_eq!(only_history.len(), 1);
        assert_eq!(only_history[0].document_id, "h-1");
        assert!(db
            .search_social("netflix", &[SearchKind::Playlist], 30)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn an_empty_query_never_touches_the_database() {
        let db = db();
        db.reindex_social(&[doc(SearchKind::Playlist, "p-1", "Dune saga", "", "")])
            .unwrap();
        assert!(db.search_social("", &[], 30).unwrap().is_empty());
        assert!(db.search_social("a", &[], 30).unwrap().is_empty());
    }

    #[test]
    fn the_result_limit_is_clamped() {
        let db = db();
        let docs: Vec<SearchDoc> = (0..5)
            .map(|index| {
                doc(
                    SearchKind::Playlist,
                    &format!("p-{index}"),
                    "Dune",
                    "",
                    "",
                )
            })
            .collect();
        db.reindex_social(&docs).unwrap();
        assert_eq!(db.search_social("dune", &[], 2).unwrap().len(), 2);
        assert_eq!(db.search_social("dune", &[], 0).unwrap().len(), 1);
        assert_eq!(db.search_social("dune", &[], 10_000).unwrap().len(), 5);
    }
}
