use crate::model::Document;
use std::borrow::Cow;

/// Terms shorter than this must match a complete word rather than a word prefix.
const MIN_PREFIX_CHARS: usize = 3;

pub struct SearchHit<'a> {
    pub document: &'a Document,
    pub score: f64,
    pub excerpt: String,
}

pub fn search<'a>(documents: &'a [Document], query: &str, limit: usize) -> Vec<SearchHit<'a>> {
    let query = query.to_lowercase();
    let terms: Vec<_> = query.split_whitespace().map(str::to_owned).collect();

    // One pass over the corpus collects raw counts, so term rarity can be derived
    // without scanning everything a second time.
    let tallies: Vec<_> = documents
        .iter()
        .map(|document| Tally::of(document, &query, &terms))
        .collect();
    let weights = rarity_weights(&tallies, terms.len(), documents.len());

    let mut ranked: Vec<_> = documents
        .iter()
        .zip(&tallies)
        .filter_map(|(document, tally)| {
            let score = tally.score(&weights);
            (terms.is_empty() || score > 0.0).then_some((document, score))
        })
        .collect();

    ranked.sort_by(|(left, left_score), (right, right_score)| {
        right_score.total_cmp(left_score).then_with(|| {
            left.metadata
                .title
                .cmp(&right.metadata.title)
                .then_with(|| left.metadata.slug.cmp(&right.metadata.slug))
                .then_with(|| left.path.cmp(&right.path))
        })
    });

    // Excerpts are only built for the results that survive `limit`; generating one per
    // scored document made every keystroke in the picker O(corpus).
    ranked.truncate(limit);
    ranked
        .into_iter()
        .map(|(document, score)| SearchHit {
            document,
            score,
            excerpt: excerpt(document, &terms, 640),
        })
        .collect()
}

/// How often each query term appears in each searchable field of one document.
struct Tally {
    terms: Vec<FieldCounts>,
    exact: bool,
    fuzzy: f64,
}

#[derive(Default)]
struct FieldCounts {
    title: usize,
    slug: usize,
    tags: usize,
    summary: usize,
    content: usize,
}

impl FieldCounts {
    fn matched(&self) -> bool {
        self.title + self.slug + self.tags + self.summary + self.content > 0
    }

    /// Metadata is a stronger signal than body text, and body matches are capped so a
    /// long document cannot win on repetition alone.
    fn weighted(&self) -> f64 {
        self.title as f64 * 12.0
            + self.slug as f64 * 10.0
            + self.tags as f64 * 8.0
            + self.summary as f64 * 5.0
            + self.content.min(8) as f64
    }
}

impl Tally {
    fn of(document: &Document, query: &str, terms: &[String]) -> Self {
        let title = document.metadata.title.to_lowercase();
        let slug = document.metadata.slug.to_lowercase();
        let summary = document.metadata.summary.to_lowercase();
        let tags = document.metadata.tags.join(" ").to_lowercase();
        let content = searchable_content(document);

        let counts = terms
            .iter()
            .map(|term| FieldCounts {
                title: occurrences(&title, term),
                slug: occurrences(&slug, term),
                tags: occurrences(&tags, term),
                summary: occurrences(&summary, term),
                content: occurrences(&content, term),
            })
            .collect();

        Self {
            terms: counts,
            exact: title == query || slug == query,
            fuzzy: fuzzy_score(&title, query).unwrap_or(0.0) * 8.0
                + fuzzy_score(&slug, query).unwrap_or(0.0) * 7.0,
        }
    }

    fn score(&self, weights: &[f64]) -> f64 {
        if self.terms.is_empty() {
            return 1.0;
        }

        let mut score = if self.exact { 100.0 } else { 0.0 };
        score += self.fuzzy;
        for (counts, weight) in self.terms.iter().zip(weights) {
            score += counts.weighted() * weight;
        }

        score
    }
}

/// Weights each term by how few documents contain it.
///
/// A term present in every document separates nothing, so `one` in `one bad file`
/// should not outweigh `bad`. Without this, a common word carried by a long document
/// outranked the document the rarer terms actually pointed at.
fn rarity_weights(tallies: &[Tally], terms: usize, documents: usize) -> Vec<f64> {
    (0..terms)
        .map(|term| {
            let containing = tallies
                .iter()
                .filter(|tally| tally.terms[term].matched())
                .count();
            match containing {
                0 => 0.0,
                containing => (1.0 + documents as f64 / containing as f64).ln(),
            }
        })
        .collect()
}

fn searchable_content(document: &Document) -> String {
    if document
        .path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("html"))
    {
        strip_html(&document.content).to_lowercase()
    } else {
        document.content.to_lowercase()
    }
}

/// Counts matches that begin a word.
///
/// Plain substring counting let a short query term match inside unrelated words, so
/// `a` scored against every `p-a-rtial` and `degr-a-d-a-tion` in the corpus and buried
/// the one term that carried meaning. Anchoring to the start of a word keeps useful
/// prefix matches — `error` still finds `errors` — without that noise.
fn occurrences(haystack: &str, needle: &str) -> usize {
    if needle.is_empty() {
        return 0;
    }

    // A one- or two-character term matches too many word beginnings to be a signal:
    // `a` would count every `and` and `add`. Require those to be whole words, and let
    // longer terms match a prefix so `error` still finds `errors`.
    let whole_word = needle.chars().count() < MIN_PREFIX_CHARS;
    haystack
        .match_indices(needle)
        .filter(|(index, matched)| {
            begins_word(haystack, *index)
                && (!whole_word || ends_word(haystack, index + matched.len()))
        })
        .count()
}

fn begins_word(haystack: &str, index: usize) -> bool {
    haystack[..index]
        .chars()
        .next_back()
        .is_none_or(|character| !character.is_alphanumeric())
}

fn ends_word(haystack: &str, index: usize) -> bool {
    haystack[index..]
        .chars()
        .next()
        .is_none_or(|character| !character.is_alphanumeric())
}

fn fuzzy_score(text: &str, query: &str) -> Option<f64> {
    if query.is_empty() {
        return Some(1.0);
    }
    let mut characters = text.char_indices();
    let mut last = None;
    let mut score = 0.0;
    for needle in query.chars().filter(|character| !character.is_whitespace()) {
        let (index, _) = characters.find(|(_, candidate)| *candidate == needle)?;
        score += 1.0;
        if let Some(previous) = last {
            let gap = index - previous;
            score += 2.0 / (gap as f64 + 1.0).sqrt();
        }
        last = Some(index);
    }

    Some(score / text.chars().count().max(1) as f64)
}

fn excerpt(document: &Document, terms: &[String], max_chars: usize) -> String {
    let visible = if document
        .path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("html"))
    {
        Cow::Owned(strip_html(&document.content))
    } else {
        Cow::Borrowed(document.content.as_str())
    };
    let lines: Vec<_> = visible
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && *line != "---")
        .collect();

    // Centre on the line covering the most distinct query terms, using the same
    // word-start rule as scoring. Taking the first line containing any term let one
    // filler word pin every excerpt to the top of the document, and ranking by total
    // occurrences instead of coverage let three copies of `a` outweigh an exact phrase.
    let best = lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            let lower = line.to_lowercase();
            let counts = terms.iter().map(|term| occurrences(&lower, term));
            let (covered, total) = counts.fold((0, 0), |(covered, total), count| {
                (covered + usize::from(count > 0), total + count)
            });
            (index, covered, total)
        })
        .filter(|&(_, covered, _)| covered > 0)
        .max_by_key(|&(index, covered, total)| (covered, total, std::cmp::Reverse(index)))
        .map_or(0, |(index, _, _)| index);

    let start = best.saturating_sub(1);
    let selected = lines
        .iter()
        .skip(start)
        .take(4)
        .copied()
        .collect::<Vec<_>>()
        .join("\n");

    let summary = document.metadata.summary.trim();
    let combined = if summary.is_empty() || selected.contains(summary) {
        selected
    } else if selected.is_empty() {
        summary.to_owned()
    } else {
        format!("{summary}\n{selected}")
    };

    truncate(&combined, max_chars)
}

fn strip_html(value: &str) -> String {
    let mut output = String::new();
    let mut remaining = value;

    while let Some(start) = remaining.find('<') {
        output.push_str(&remaining[..start]);
        remaining = &remaining[start..];
        if remaining.starts_with("<!--") {
            remaining = remaining
                .find("-->")
                .map(|end| &remaining[end + 3..])
                .unwrap_or("");
            output.push(' ');
            continue;
        }
        let Some(end) = find_tag_end(remaining) else {
            output.push_str(remaining);
            break;
        };
        let tag = remaining[1..end].trim();
        let closing = tag.starts_with('/');
        let name = tag
            .trim_start_matches('/')
            .split(|character: char| character.is_whitespace() || character == '/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        remaining = &remaining[end + 1..];

        if !closing && matches!(name.as_str(), "script" | "style" | "template") {
            if let Some(close_start) = find_html_closing_tag(remaining, &name) {
                remaining = &remaining[close_start..];
                remaining = find_tag_end(remaining)
                    .map(|close_end| &remaining[close_end + 1..])
                    .unwrap_or("");
            } else {
                remaining = "";
            }
        }
        output.push(' ');
    }

    output.push_str(remaining);
    output.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn find_tag_end(value: &str) -> Option<usize> {
    let mut quote = None;
    for (index, character) in value.char_indices().skip(1) {
        match quote {
            Some(delimiter) if character == delimiter => quote = None,
            Some(_) => {}
            None if matches!(character, '\'' | '"') => quote = Some(character),
            None if character == '>' => return Some(index),
            None => {}
        }
    }
    None
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    haystack
        .as_bytes()
        .windows(needle.len())
        .position(|candidate| candidate.eq_ignore_ascii_case(needle.as_bytes()))
}

fn find_html_closing_tag(haystack: &str, name: &str) -> Option<usize> {
    let needle = format!("</{name}");
    let mut offset = 0;
    while let Some(relative) = find_ascii_case_insensitive(&haystack[offset..], &needle) {
        let index = offset + relative;
        let boundary = haystack.as_bytes().get(index + needle.len()).copied();
        if boundary.is_some_and(|byte| byte == b'>' || byte.is_ascii_whitespace()) {
            return Some(index);
        }
        offset = index + needle.len();
    }
    None
}

fn truncate(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        value.to_owned()
    } else {
        value.chars().take(max_chars - 1).collect::<String>() + "…"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Format, Kind, Metadata};
    use std::path::PathBuf;

    fn document(title: &str, summary: &str, tags: &[&str], content: &str) -> Document {
        Document {
            metadata: Metadata {
                title: title.into(),
                summary: summary.into(),
                tags: tags.iter().map(|tag| (*tag).into()).collect(),
                kind: Kind::Principle,
                domain: "rust".into(),
                slug: title.to_lowercase().replace(' ', "-"),
            },
            path: PathBuf::from("document.md"),
            content: content.into(),
            format: Format::Markdown,
        }
    }

    #[test]
    fn title_matches_outrank_body_matches() {
        let documents = vec![
            document("Error Handling", "Typed failures", &["rust"], "Use Result."),
            document(
                "Testing",
                "Test behavior",
                &["quality"],
                "Error handling matters.",
            ),
        ];
        let hits = search(&documents, "error handling", 5);
        assert_eq!(hits[0].document.metadata.title, "Error Handling");
    }

    #[test]
    fn limit_truncates_ranked_results_and_still_excerpts_them() {
        let mut documents = vec![document(
            "Error Handling",
            "Typed failures",
            &["rust"],
            "Use Result.",
        )];
        documents.extend((0..10).map(|index| {
            document(
                &format!("Doc {index}"),
                "Shared summary",
                &["rust"],
                "Error handling matters.",
            )
        }));

        let hits = search(&documents, "error handling", 3);
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[0].document.metadata.title, "Error Handling");
        assert!(hits.iter().all(|hit| !hit.excerpt.is_empty()));
    }

    #[test]
    fn occurrences_anchor_to_word_starts() {
        // A one-character term used to match inside every other word in the corpus.
        assert_eq!(occurrences("partial failure degradation", "a"), 0);
        assert_eq!(occurrences("a malformed member", "a"), 1);
        // Longer terms still match a word prefix.
        assert_eq!(occurrences("handle errors well", "error"), 1);
        assert_eq!(occurrences("handle errors well", "rror"), 0);
        // Short terms must be whole words, so `go` does not match `golang`.
        assert_eq!(occurrences("go golang", "go"), 1);
    }

    #[test]
    fn filler_words_do_not_outweigh_the_meaningful_term() {
        let documents = vec![
            document(
                "Partial Failure Degradation",
                "Data resilience",
                &["architecture"],
                "A malformed member must not hide the whole collection.",
            ),
            document(
                "Std Before Crates",
                "Dependency policy",
                &["rust"],
                "Check whether std has grown the feature before adding a dependency.",
            ),
        ];

        // `should`, `I` and `a` must not bury `dependency`, which appears in one document.
        let hits = search(&documents, "should I add a dependency", 5);
        assert_eq!(hits[0].document.metadata.title, "Std Before Crates");
    }

    #[test]
    fn excerpts_centre_on_the_densest_line_not_the_first_filler_match() {
        let content = "A general opening paragraph.\n\
                       Something unrelated in the middle.\n\
                       Run cargo audit on a schedule because advisories land later.\n\
                       A closing note.";
        let documents = [document("Dependencies", "Policy", &["rust"], content)];

        // The filler `a` must not pin the excerpt to the opening line.
        let hits = search(&documents, "a cargo audit", 5);
        assert!(
            hits[0].excerpt.contains("Run cargo audit on a schedule"),
            "excerpt was {:?}",
            hits[0].excerpt
        );
    }

    #[test]
    fn html_excerpts_hide_markup() {
        let mut document = document("Boundaries", "Modules", &[], "<h1>Deep modules</h1>");
        document.path = PathBuf::from("boundaries.html");
        document.format = Format::Html;
        let documents = [document];
        let hits = search(&documents, "deep", 5);
        assert_eq!(hits[0].excerpt, "Modules\nDeep modules");
    }

    #[test]
    fn html_search_excludes_non_visible_content() {
        let mut document = document(
            "Boundaries",
            "Visible guidance",
            &[],
            "<style>.secret { color: red }</style><script>hiddenToken()</script><p>Deep modules</p><!-- private -->",
        );
        document.path = PathBuf::from("boundaries.html");
        document.format = Format::Html;
        let documents = [document];
        assert!(search(&documents, "hiddenToken", 5).is_empty());
        assert_eq!(search(&documents, "deep", 5).len(), 1);
    }

    #[test]
    fn html_search_ignores_quoted_attributes_with_angle_brackets() {
        let mut document = document(
            "Dialogs",
            "Accessible overlays",
            &[],
            "<p title=\"secret > token\">Visible guidance</p>",
        );
        document.path = PathBuf::from("dialogs.html");
        document.format = Format::Html;
        let documents = [document];
        assert!(search(&documents, "secret token", 5).is_empty());
        assert_eq!(search(&documents, "visible", 5).len(), 1);
    }

    #[test]
    fn html_search_requires_exact_hidden_element_closing_tags() {
        let mut document = document(
            "Scripts",
            "Browser behavior",
            &[],
            "<script>const example = '</scripture>'; hiddenToken();</script><p>Visible</p>",
        );
        document.path = PathBuf::from("scripts.html");
        document.format = Format::Html;
        let documents = [document];
        assert!(search(&documents, "hiddenToken", 5).is_empty());
        assert_eq!(search(&documents, "visible", 5).len(), 1);
    }
}
