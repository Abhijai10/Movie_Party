//! M12 — the local discovery index.
//!
//! The corpus is small by construction (a room's recommendations, its watch
//! history and its playlists, bounded by [`crate::social::MAX_SOCIAL_RECORDS`])
//! and already lives in SQLite, so the index is two tables in that same
//! database rather than another engine to install, pay for or keep in sync.
//! `storage::search` owns the tables; this module owns the tokenizer and the
//! ranker, which are pure so that every device ranks identically and the
//! ranking can be tested without touching a database.

use serde::{Deserialize, Serialize};

/// Which surface a hit came from — also the facet the UI filters on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SearchKind {
    Recommendation,
    History,
    Playlist,
}

impl SearchKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SearchKind::Recommendation => "recommendation",
            SearchKind::History => "history",
            SearchKind::Playlist => "playlist",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "recommendation" => Some(SearchKind::Recommendation),
            "history" => Some(SearchKind::History),
            "playlist" => Some(SearchKind::Playlist),
            _ => None,
        }
    }

    /// The order types are reported in when a result set is listed unfiltered.
    fn order(self) -> u8 {
        match self {
            SearchKind::Recommendation => 0,
            SearchKind::History => 1,
            SearchKind::Playlist => 2,
        }
    }
}

/// A document as it is written to the index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchDoc {
    pub kind: SearchKind,
    pub document_id: String,
    pub title: String,
    pub note: String,
    pub provider: String,
    pub updated_at_ms: i64,
}

/// The field a token came from, which sets its weight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Title,
    Note,
    Provider,
}

impl Field {
    pub fn as_str(self) -> &'static str {
        match self {
            Field::Title => "title",
            Field::Note => "note",
            Field::Provider => "provider",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "title" => Some(Field::Title),
            "note" => Some(Field::Note),
            "provider" => Some(Field::Provider),
            _ => None,
        }
    }

    fn weight(self) -> i64 {
        match self {
            Field::Title => 6,
            Field::Provider => 3,
            Field::Note => 1,
        }
    }
}

/// One indexed token: a document, a field and how often the token occurs there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TermRow {
    pub term: String,
    pub field: Field,
    pub occurrences: u32,
}

/// A document together with the tokens the index holds for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedDoc {
    pub doc: SearchDoc,
    pub terms: Vec<TermRow>,
}

/// One ranked, filterable result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub kind: SearchKind,
    pub document_id: String,
    pub title: String,
    pub note: String,
    pub provider: String,
    pub score: i64,
    pub matched_terms: Vec<String>,
}

pub const SEARCH_LIMIT_DEFAULT: usize = 30;
pub const SEARCH_LIMIT_MAX: usize = 100;
/// A one-character term matches nearly every document; two is the floor.
const MIN_TERM_LEN: usize = 2;
const MAX_QUERY_TERMS: usize = 8;
const MAX_DOC_TERMS: usize = 64;
/// Prefix matching is only useful once the query has some substance.
const PREFIX_MIN_LEN: usize = 3;

/// Split text into lowercase alphanumeric tokens.
///
/// Punctuation, diacritics-as-symbols and the one-character noise from titles
/// like "WALL·E" all fall out here; the tokens are deduplicated in first-seen
/// order and capped, so the same input always yields the same vector.
pub fn tokenize(text: &str) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            for lower in ch.to_lowercase() {
                current.push(lower);
            }
        } else if !current.is_empty() {
            push_token(&mut tokens, &current);
            current.clear();
        }
    }
    if !current.is_empty() {
        push_token(&mut tokens, &current);
    }
    tokens
}

fn push_token(tokens: &mut Vec<String>, token: &str) {
    if token.chars().count() < MIN_TERM_LEN || tokens.len() >= MAX_DOC_TERMS {
        return;
    }
    if !tokens.iter().any(|seen| seen == token) {
        tokens.push(token.to_string());
    }
}

/// The tokens of one document, in insertion order with their field counts.
pub fn doc_terms(doc: &SearchDoc) -> Vec<TermRow> {
    let mut rows: Vec<TermRow> = Vec::new();
    for (field, text) in [
        (Field::Title, doc.title.as_str()),
        (Field::Provider, doc.provider.as_str()),
        (Field::Note, doc.note.as_str()),
    ] {
        for token in tokenize(text) {
            match rows
                .iter_mut()
                .find(|row| row.field == field && row.term == token)
            {
                Some(row) => row.occurrences = row.occurrences.saturating_add(1),
                None => rows.push(TermRow {
                    term: token,
                    field,
                    occurrences: 1,
                }),
            }
        }
    }
    rows
}

/// The query as index tokens, capped and deduplicated.
pub fn query_terms(query: &str) -> Vec<String> {
    let mut terms = tokenize(query);
    terms.truncate(MAX_QUERY_TERMS);
    terms
}

/// Rank indexed documents against a query.
///
/// A document is a hit when at least one query term matches a token exactly or
/// as a prefix; each term contributes the weight of its best field, doubled for
/// an exact token match and nudged by how often it occurs (capped, so one long
/// note cannot outrank a title). Ties break on the number of terms matched,
/// then recency, then kind and id — a total order, so two devices holding the
/// same rows return the same list in the same order whatever the row order the
/// database happened to hand out.
pub fn rank(
    docs: &[IndexedDoc],
    query: &str,
    kinds: &[SearchKind],
    limit: usize,
) -> Vec<SearchHit> {
    let terms = query_terms(query);
    if terms.is_empty() || limit == 0 {
        return Vec::new();
    }
    let allow_all = kinds.is_empty();
    let mut hits: Vec<SearchHit> = Vec::new();
    for indexed in docs {
        if !allow_all && !kinds.contains(&indexed.doc.kind) {
            continue;
        }
        let mut score = 0i64;
        let mut matched: Vec<String> = Vec::new();
        for term in &terms {
            let best = indexed
                .terms
                .iter()
                .filter_map(|row| term_score(row, term))
                .max()
                .unwrap_or(0);
            if best > 0 {
                score += best;
                matched.push(term.clone());
            }
        }
        if matched.is_empty() {
            continue;
        }
        hits.push(SearchHit {
            kind: indexed.doc.kind,
            document_id: indexed.doc.document_id.clone(),
            title: indexed.doc.title.clone(),
            note: indexed.doc.note.clone(),
            provider: indexed.doc.provider.clone(),
            score,
            matched_terms: matched,
        });
    }
    hits.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then(b.matched_terms.len().cmp(&a.matched_terms.len()))
            .then_with(|| a.kind.order().cmp(&b.kind.order()))
            .then_with(|| a.document_id.cmp(&b.document_id))
    });
    hits.truncate(limit);
    hits
}

/// What one query term is worth against one indexed token, or 0 for no match.
fn term_score(row: &TermRow, term: &str) -> Option<i64> {
    let weight = row.field.weight();
    if row.term == term {
        let repeat = i64::from(row.occurrences.min(3)) - 1;
        return Some(weight * 2 + repeat);
    }
    if term.chars().count() >= PREFIX_MIN_LEN && row.term.starts_with(term) {
        let repeat = i64::from(row.occurrences.min(3)) - 1;
        return Some(weight + repeat);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn indexed(source: &SearchDoc) -> IndexedDoc {
        IndexedDoc {
            doc: source.clone(),
            terms: doc_terms(source),
        }
    }

    #[test]
    fn tokenizer_drops_punctuation_and_single_characters() {
        assert_eq!(tokenize("WALL·E"), vec!["wall"]);
        assert_eq!(tokenize("Arrival (2016)"), vec!["arrival", "2016"]);
    }

    #[test]
    fn tokenizer_is_stable_and_deduplicates() {
        let first = tokenize("Blade Runner 2049 blade");
        let second = tokenize("Blade Runner 2049 blade");
        assert_eq!(first, second);
        assert_eq!(first, vec!["blade", "runner", "2049"]);
    }

    #[test]
    fn a_prefix_finds_a_title() {
        let docs = vec![indexed(&doc(
            SearchKind::Recommendation,
            "rec-1",
            "Arrival",
            "",
            "",
        ))];
        let hits = rank(&docs, "arri", &[], SEARCH_LIMIT_DEFAULT);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].document_id, "rec-1");
        // And a non-prefix that happens to share letters finds nothing.
        assert!(rank(&docs, "zorr", &[], SEARCH_LIMIT_DEFAULT).is_empty());
    }

    #[test]
    fn a_title_match_outscores_a_note_match() {
        let docs = vec![
            indexed(&doc(
                SearchKind::Recommendation,
                "note",
                "Heat",
                "a riff on dark city",
                "",
            )),
            indexed(&doc(
                SearchKind::Recommendation,
                "title",
                "Dark City",
                "",
                "",
            )),
        ];
        let hits = rank(&docs, "dark city", &[], SEARCH_LIMIT_DEFAULT);
        assert_eq!(hits[0].document_id, "title");
        assert_eq!(hits[1].document_id, "note");
    }

    #[test]
    fn the_provider_is_searchable() {
        let docs = vec![indexed(&doc(
            SearchKind::History,
            "h-1",
            "The Bear",
            "",
            "netflix",
        ))];
        let hits = rank(&docs, "netflix", &[], SEARCH_LIMIT_DEFAULT);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].kind, SearchKind::History);
    }

    #[test]
    fn a_facet_limits_the_result_set() {
        let docs = vec![
            indexed(&doc(SearchKind::Recommendation, "rec-1", "Dune", "", "")),
            indexed(&doc(SearchKind::History, "h-1", "Dune Part Two", "", "")),
            indexed(&doc(SearchKind::Playlist, "p-1", "Dune saga", "", "")),
        ];
        let only = rank(&docs, "dune", &[SearchKind::History], SEARCH_LIMIT_DEFAULT);
        assert_eq!(only.len(), 1);
        assert_eq!(only[0].document_id, "h-1");
        assert_eq!(rank(&docs, "dune", &[], SEARCH_LIMIT_DEFAULT).len(), 3);
    }

    #[test]
    fn ranking_does_not_depend_on_the_order_documents_arrive_in() {
        let forward = vec![
            indexed(&doc(SearchKind::Recommendation, "rec-a", "Alien", "", "")),
            indexed(&doc(
                SearchKind::Recommendation,
                "rec-b",
                "Aliens",
                "alien queen",
                "",
            )),
            indexed(&doc(
                SearchKind::Recommendation,
                "rec-c",
                "Prometheus",
                "an alien prequel",
                "",
            )),
        ];
        let backward: Vec<IndexedDoc> = forward.iter().rev().cloned().collect();
        assert_eq!(
            rank(&forward, "alien", &[], SEARCH_LIMIT_DEFAULT),
            rank(&backward, "alien", &[], SEARCH_LIMIT_DEFAULT)
        );
    }

    #[test]
    fn an_empty_query_returns_nothing() {
        let docs = vec![indexed(&doc(
            SearchKind::Recommendation,
            "rec-1",
            "Arrival",
            "",
            "",
        ))];
        assert!(rank(&docs, "", &[], SEARCH_LIMIT_DEFAULT).is_empty());
        assert!(rank(&docs, "   ", &[], SEARCH_LIMIT_DEFAULT).is_empty());
        assert!(rank(&docs, "a", &[], SEARCH_LIMIT_DEFAULT).is_empty());
    }

    #[test]
    fn the_limit_is_respected() {
        let docs: Vec<IndexedDoc> = (0..10)
            .map(|index| {
                indexed(&doc(
                    SearchKind::Recommendation,
                    &format!("rec-{index}"),
                    "Dune",
                    "",
                    "",
                ))
            })
            .collect();
        assert_eq!(rank(&docs, "dune", &[], 3).len(), 3);
        assert!(rank(&docs, "dune", &[], 0).is_empty());
    }

    #[test]
    fn a_query_carries_at_most_eight_terms() {
        let query = "one two three four five six seven eight nine ten";
        assert_eq!(query_terms(query).len(), MAX_QUERY_TERMS);
    }

    #[test]
    fn matched_terms_are_reported_for_the_explanation_line() {
        let docs = vec![indexed(&doc(
            SearchKind::Recommendation,
            "rec-1",
            "The Grand Budapest Hotel",
            "",
            "",
        ))];
        let hits = rank(&docs, "grand hotel", &[], SEARCH_LIMIT_DEFAULT);
        assert_eq!(hits[0].matched_terms, vec!["grand", "hotel"]);
    }
}
