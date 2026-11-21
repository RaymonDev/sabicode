/// Direct Rust port of `reference/vscode/src/vs/base/common/fuzzyScorer.ts`.
///
/// Implements VS Code's dynamic-programming fuzzy scorer (`scoreFuzzy` / `doScoreFuzzy` / `computeCharScore`)
/// and structural item scorer (`scoreItemFuzzy` for label + description + path with prefix and separator bonuses).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FuzzyMatchSpan {
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuzzyScore {
    pub score: i32,
    pub positions: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemFuzzyScore {
    pub score: i32,
    pub label_matches: Vec<FuzzyMatchSpan>,
    pub description_matches: Vec<FuzzyMatchSpan>,
}

pub const NO_MATCH: i32 = 0;
pub const PATH_IDENTITY_SCORE: i32 = 1 << 18;
pub const LABEL_PREFIX_SCORE_THRESHOLD: i32 = 1 << 17;
pub const LABEL_SCORE_THRESHOLD: i32 = 1 << 16;

/// Ports `scoreFuzzy` & `doScoreFuzzy` from `reference/vscode/src/vs/base/common/fuzzyScorer.ts`.
pub fn score_fuzzy(target: &str, query: &str, allow_non_contiguous_matches: bool) -> FuzzyScore {
    if target.is_empty() || query.is_empty() {
        return FuzzyScore {
            score: NO_MATCH,
            positions: Vec::new(),
        };
    }

    let target_chars: Vec<char> = target.chars().collect();
    let query_chars: Vec<char> = query.chars().collect();
    let target_len = target_chars.len();
    let query_len = query_chars.len();

    if target_len < query_len {
        return FuzzyScore {
            score: NO_MATCH,
            positions: Vec::new(),
        };
    }

    let target_lower: Vec<char> = target_chars
        .iter()
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let query_lower: Vec<char> = query_chars
        .iter()
        .map(|c| c.to_ascii_lowercase())
        .collect();

    let mut scores = vec![0i32; query_len * target_len];
    let mut matches = vec![0usize; query_len * target_len];

    // Build scorer matrix row by row (query_index) and column by column (target_index)
    for query_index in 0..query_len {
        let query_index_offset = query_index * target_len;
        let query_previous_index_offset = if query_index > 0 {
            (query_index - 1) * target_len
        } else {
            0
        };

        let query_index_gt_null = query_index > 0;
        let query_char = query_chars[query_index];
        let query_lower_char = query_lower[query_index];

        for target_index in 0..target_len {
            let target_index_gt_null = target_index > 0;
            let current_index = query_index_offset + target_index;
            let left_index = if target_index_gt_null {
                current_index - 1
            } else {
                0
            };
            let diag_index = if query_index_gt_null && target_index_gt_null {
                query_previous_index_offset + target_index - 1
            } else {
                0
            };

            let left_score = if target_index_gt_null {
                scores[left_index]
            } else {
                0
            };
            let diag_score = if query_index_gt_null && target_index_gt_null {
                scores[diag_index]
            } else {
                0
            };

            let matches_sequence_len = if query_index_gt_null && target_index_gt_null {
                matches[diag_index]
            } else {
                0
            };

            // If we are not matching on the first query character any more, we only produce a
            // score if we had a score previously for the last query index (by looking at the diagScore).
            let score = if diag_score == 0 && query_index_gt_null {
                0
            } else {
                compute_char_score(
                    query_char,
                    query_lower_char,
                    &target_chars,
                    &target_lower,
                    target_index,
                    matches_sequence_len,
                )
            };

            // We have a score and its equal or larger than the left score
            // Match: sequence continues growing from previous diag value
            // Score: increases by diag score value
            let is_valid_score = score > 0 && diag_score + score >= left_score;
            if is_valid_score
                && (
                    // We don't need to check if it's contiguous if we allow non-contiguous matches
                    allow_non_contiguous_matches
                        // We must be looking for a contiguous match.
                        // Looking at an index higher than 0 in the query means we must have already
                        // found out this is contiguous otherwise there wouldn't have been a score
                        || query_index_gt_null
                        // lastly check if the query is completely contiguous at this index in the target
                        || target_lower[target_index..].starts_with(&query_lower)
                )
            {
                matches[current_index] = matches_sequence_len + 1;
                scores[current_index] = diag_score + score;
            } else {
                matches[current_index] = NO_MATCH as usize;
                scores[current_index] = left_score;
            }
        }
    }

    // Restore Positions (starting from bottom right of matrix)
    let mut positions = Vec::new();
    let mut q_idx = query_len as isize - 1;
    let mut t_idx = target_len as isize - 1;
    while q_idx >= 0 && t_idx >= 0 {
        let current_index = (q_idx as usize) * target_len + (t_idx as usize);
        let match_val = matches[current_index];
        if match_val == NO_MATCH as usize {
            t_idx -= 1; // go left
        } else {
            positions.push(t_idx as usize);
            q_idx -= 1; // go up and left
            t_idx -= 1;
        }
    }
    positions.reverse();

    FuzzyScore {
        score: scores[query_len * target_len - 1],
        positions,
    }
}

/// Ports `computeCharScore` from `reference/vscode/src/vs/base/common/fuzzyScorer.ts`.
fn compute_char_score(
    query_char: char,
    query_lower_char: char,
    target: &[char],
    target_lower: &[char],
    target_index: usize,
    matches_sequence_length: usize,
) -> i32 {
    let mut score = 0;

    if !consider_as_equal(query_lower_char, target_lower[target_index]) {
        return score; // no match of characters
    }

    // Character match bonus
    score += 1;

    // Consecutive match bonus:
    // The first 3 consecutive matches get a higher bonus (6) than the rest (3)
    if matches_sequence_length > 0 {
        let seq = matches_sequence_length as i32;
        score += seq.min(3) * 6 + (seq - 3).max(0) * 3;
    }

    // Same case bonus
    if query_char == target[target_index] {
        score += 1;
    }

    // Start of word bonus
    if target_index == 0 {
        score += 8;
    } else {
        // After separator bonus
        let separator_bonus = score_separator_at_pos(target[target_index - 1]);
        if separator_bonus > 0 {
            score += separator_bonus;
        }
        // Inside word upper case bonus (camel case). We only give this bonus if we're not in a contiguous sequence.
        else if target[target_index].is_ascii_uppercase() && matches_sequence_length == 0 {
            score += 2;
        }
    }

    score
}

/// Ports `considerAsEqual` from `reference/vscode/src/vs/base/common/fuzzyScorer.ts`.
fn consider_as_equal(a: char, b: char) -> bool {
    if a == b {
        return true;
    }
    // Special case path separators: ignore platform differences
    if a == '/' || a == '\\' {
        return b == '/' || b == '\\';
    }
    false
}

/// Ports `scoreSeparatorAtPos` from `reference/vscode/src/vs/base/common/fuzzyScorer.ts`.
fn score_separator_at_pos(ch: char) -> i32 {
    match ch {
        '/' | '\\' => 5, // prefer path separators...
        '_' | '-' | '.' | ' ' | '\'' | '"' | ':' => 4, // ...over other separators
        _ => 0,
    }
}

/// Converts a sorted list of character indices into contiguous `FuzzyMatchSpan` ranges.
pub fn positions_to_spans(positions: &[usize]) -> Vec<FuzzyMatchSpan> {
    let mut spans: Vec<FuzzyMatchSpan> = Vec::new();
    for &pos in positions {
        if let Some(last) = spans.last_mut() {
            if last.end == pos {
                last.end = pos + 1;
                continue;
            }
        }
        spans.push(FuzzyMatchSpan {
            start: pos,
            end: pos + 1,
        });
    }
    spans
}

/// Ports `doScoreItemFuzzySingle` from `reference/vscode/src/vs/base/common/fuzzyScorer.ts`
/// for scoring Quick Open files and Command Palette items (label + optional description + optional full path).
pub fn score_item_fuzzy(
    label: &str,
    description: Option<&str>,
    path: Option<&str>,
    query: &str,
    allow_non_contiguous_matches: bool,
) -> ItemFuzzyScore {
    let query_trimmed = query.trim();
    if label.is_empty() || query_trimmed.is_empty() {
        return ItemFuzzyScore {
            score: NO_MATCH,
            label_matches: Vec::new(),
            description_matches: Vec::new(),
        };
    }

    // Handle multi-word space-separated queries like VS Code's `prepareQuery`
    let pieces: Vec<&str> = query_trimmed.split_whitespace().collect();
    if pieces.len() > 1 {
        let mut total_score = 0;
        let mut all_label_positions = Vec::new();
        let mut all_desc_positions = Vec::new();
        for piece in pieces {
            let single = score_item_fuzzy_single(
                label,
                description,
                path,
                piece,
                allow_non_contiguous_matches,
            );
            if single.score == NO_MATCH {
                return ItemFuzzyScore {
                    score: NO_MATCH,
                    label_matches: Vec::new(),
                    description_matches: Vec::new(),
                };
            }
            total_score += single.score;
            for span in single.label_matches {
                for p in span.start..span.end {
                    all_label_positions.push(p);
                }
            }
            for span in single.description_matches {
                for p in span.start..span.end {
                    all_desc_positions.push(p);
                }
            }
        }
        all_label_positions.sort_unstable();
        all_label_positions.dedup();
        all_desc_positions.sort_unstable();
        all_desc_positions.dedup();
        return ItemFuzzyScore {
            score: total_score,
            label_matches: positions_to_spans(&all_label_positions),
            description_matches: positions_to_spans(&all_desc_positions),
        };
    }

    score_item_fuzzy_single(
        label,
        description,
        path,
        query_trimmed,
        allow_non_contiguous_matches,
    )
}

fn score_item_fuzzy_single(
    label: &str,
    description: Option<&str>,
    path: Option<&str>,
    query: &str,
    allow_non_contiguous_matches: bool,
) -> ItemFuzzyScore {
    let contains_path_sep = query.contains('/') || query.contains('\\');
    let prefer_label_matches = path.is_none() || !contains_path_sep;

    if let Some(p) = path {
        if p.eq_ignore_ascii_case(query) {
            return ItemFuzzyScore {
                score: PATH_IDENTITY_SCORE,
                label_matches: vec![FuzzyMatchSpan {
                    start: 0,
                    end: label.chars().count(),
                }],
                description_matches: description
                    .map(|d| {
                        vec![FuzzyMatchSpan {
                            start: 0,
                            end: d.chars().count(),
                        }]
                    })
                    .unwrap_or_default(),
            };
        }
    }

    if prefer_label_matches || description.is_none() {
        let label_res = score_fuzzy(label, query, allow_non_contiguous_matches);
        if label_res.score > 0 {
            let is_prefix = label
                .to_ascii_lowercase()
                .starts_with(&query.to_ascii_lowercase());
            let base_score = if is_prefix {
                let prefix_len = query.chars().count() as f64;
                let label_len = label.chars().count().max(1) as f64;
                let boost = ((1.0 - prefix_len / label_len) * 100.0).round() as i32;
                LABEL_PREFIX_SCORE_THRESHOLD + 100 - boost
            } else {
                LABEL_SCORE_THRESHOLD
            };
            return ItemFuzzyScore {
                score: base_score + label_res.score,
                label_matches: positions_to_spans(&label_res.positions),
                description_matches: Vec::new(),
            };
        }
    }

    // Finally, score across `description + separator + label` if description is available
    if let Some(desc) = description {
        if !desc.is_empty() {
            let combined = format!("{}/{}", desc, label);
            let combined_res = score_fuzzy(&combined, query, allow_non_contiguous_matches);
            if combined_res.score > 0 {
                let desc_char_len = desc.chars().count();
                let mut desc_positions = Vec::new();
                let mut label_positions = Vec::new();
                for pos in combined_res.positions {
                    if pos < desc_char_len {
                        desc_positions.push(pos);
                    } else if pos > desc_char_len {
                        label_positions.push(pos - desc_char_len - 1);
                    }
                }
                return ItemFuzzyScore {
                    score: combined_res.score,
                    label_matches: positions_to_spans(&label_positions),
                    description_matches: positions_to_spans(&desc_positions),
                };
            }
        }
    }

    ItemFuzzyScore {
        score: NO_MATCH,
        label_matches: Vec::new(),
        description_matches: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_score_fuzzy_prefix_and_camelcase() {
        // Prefix match should outscore middle-of-word match
        let s_prefix = score_fuzzy("fuzzyScorer.ts", "fuzzy", true);
        let s_middle = score_fuzzy("my_fuzzy_helper.ts", "fuzzy", true);
        assert!(s_prefix.score > s_middle.score);
        assert_eq!(s_prefix.positions, vec![0, 1, 2, 3, 4]);

        // CamelCase match on "fS" in "fuzzyScorer.ts"
        let s_camel = score_fuzzy("fuzzyScorer.ts", "fS", true);
        assert!(s_camel.score > 0);
        assert_eq!(s_camel.positions, vec![0, 5]);
    }

    #[test]
    fn test_score_item_fuzzy_prefers_label_prefix() {
        let item_exact = score_item_fuzzy(
            "lib.rs",
            Some("crates/sabicode-ui/src"),
            Some("crates/sabicode-ui/src/lib.rs"),
            "lib.rs",
            true,
        );
        let item_partial = score_item_fuzzy(
            "codiconsLibrary.ts",
            Some("src/vs/base/common"),
            Some("src/vs/base/common/codiconsLibrary.ts"),
            "lib.rs",
            true,
        );
        assert!(item_exact.score > item_partial.score);
        assert_eq!(
            item_exact.label_matches,
            vec![FuzzyMatchSpan { start: 0, end: 6 }]
        );
    }
}
