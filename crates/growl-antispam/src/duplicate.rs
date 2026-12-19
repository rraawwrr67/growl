use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::config::AntiSpamConfig;
use growl_verification::VerifiedFile;

#[derive(Debug, Clone)]
pub struct ProductFingerprint {
    pub root_hash: String,
    pub title: String,
    pub description: String,
    pub cover_sha256: Option<String>,
    pub files: Vec<VerifiedFile>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DuplicateKind {
    SimilarOnly,
    PossibleFork,
    MetadataMatch,
    PackageMatch,
    ExactContent,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateAssessment {
    pub kind: DuplicateKind,
    pub original_root_hash: String,
    pub package_similarity: f64,
    pub title_similarity: f64,
    pub description_similarity: f64,
    pub reason: String,
}

impl DuplicateAssessment {
    pub fn limits_visibility(&self) -> bool {
        matches!(self.kind, DuplicateKind::ExactContent | DuplicateKind::PackageMatch | DuplicateKind::MetadataMatch)
    }
}

pub fn assess_duplicate(
    candidate: &ProductFingerprint,
    originals: &[ProductFingerprint],
    config: &AntiSpamConfig,
) -> Option<DuplicateAssessment> {
    let mut best: Option<(DuplicateKind, DuplicateAssessment)> = None;
    for original in originals {
        if original.root_hash == candidate.root_hash {
            return Some(DuplicateAssessment {
                kind: DuplicateKind::ExactContent,
                original_root_hash: original.root_hash.clone(),
                package_similarity: 1.0,
                title_similarity: title_similarity(&candidate.title, &original.title),
                description_similarity: description_similarity(&candidate.description, &original.description),
                reason: "The release content is identical to an existing product".into(),
            });
        }
        let package = package_similarity(candidate, original);
        let title = title_similarity(&candidate.title, &original.title);
        let description = description_similarity(&candidate.description, &original.description);
        let cover_match = candidate.cover_sha256.is_some()
            && candidate.cover_sha256 == original.cover_sha256;
        let metadata = if candidate.cover_sha256.is_some() && original.cover_sha256.is_some() {
            0.45 * title + 0.35 * description + 0.20 * if cover_match { 1.0 } else { 0.0 }
        } else {
            0.60 * title + 0.40 * description
        };
        let shared_executable = shared_executable(candidate, original);
        let modified_executable = modified_executable(candidate, original);
        let (kind, reason) = if package >= config.duplicate_package_threshold {
            (
                DuplicateKind::PackageMatch,
                "The package files and their hashes match an existing product",
            )
        } else if package >= 0.5 && metadata >= config.duplicate_metadata_threshold {
            (
                DuplicateKind::MetadataMatch,
                "The package, metadata, and cover are highly similar to an existing product",
            )
        } else if shared_executable
            || modified_executable
            || (package >= 0.25 && title >= config.similar_title_threshold)
        {
            (
                DuplicateKind::PossibleFork,
                "Shared code or resources suggest a possible fork or modification",
            )
        } else if title >= config.similar_title_threshold
            || description >= config.similar_description_threshold
            || cover_match
        {
            (
                DuplicateKind::SimilarOnly,
                "Only metadata is similar; this is not enough to limit the product",
            )
        } else {
            continue;
        };
        let assessment = DuplicateAssessment {
            kind,
            original_root_hash: original.root_hash.clone(),
            package_similarity: package,
            title_similarity: title,
            description_similarity: description,
            reason: reason.into(),
        };
        if best.as_ref().is_none_or(|(current, _)| kind > *current) {
            best = Some((kind, assessment));
        }
    }
    best.map(|(_, assessment)| assessment)
}

fn package_similarity(candidate: &ProductFingerprint, original: &ProductFingerprint) -> f64 {
    if candidate.files.is_empty() || original.files.is_empty() {
        return 0.0;
    }
    let original_files: HashMap<_, _> = original
        .files
        .iter()
        .map(|file| (file.path.as_str(), file.sha256.as_str()))
        .collect();
    let shared = candidate
        .files
        .iter()
        .filter(|file| original_files.get(file.path.as_str()) == Some(&file.sha256.as_str()))
        .count();
    shared as f64 / candidate.files.len().max(original.files.len()) as f64
}

fn shared_executable(candidate: &ProductFingerprint, original: &ProductFingerprint) -> bool {
    let original_hashes: HashSet<_> = original
        .files
        .iter()
        .filter(|file| file.executable)
        .map(|file| file.sha256.as_str())
        .collect();
    candidate.files.iter().any(|file| {
        file.executable && original_hashes.contains(file.sha256.as_str())
    })
}

fn modified_executable(candidate: &ProductFingerprint, original: &ProductFingerprint) -> bool {
    candidate.files.iter().any(|file| {
        file.executable
            && original.files.iter().any(|other| {
                other.executable && other.path == file.path && other.sha256 != file.sha256
            })
    })
}

fn title_similarity(left: &str, right: &str) -> f64 {
    let left = normalize(left);
    let right = normalize(right);
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    let distance = damerau_levenshtein(&left, &right);
    1.0 - distance as f64 / left.len().max(right.len()) as f64
}

fn description_similarity(left: &str, right: &str) -> f64 {
    let left_tokens = tokens(left);
    let right_tokens = tokens(right);
    if left_tokens.is_empty() || right_tokens.is_empty() {
        return 0.0;
    }
    let intersection = left_tokens.intersection(&right_tokens).count();
    let union = left_tokens.union(&right_tokens).count();
    intersection as f64 / union as f64
}

fn normalize(value: &str) -> Vec<char> {
    value
        .chars()
        .flat_map(char::to_lowercase)
        .filter(|character| character.is_alphanumeric())
        .collect()
}

fn tokens(value: &str) -> HashSet<String> {
    value
        .split(|character: char| !character.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(|token| token.to_lowercase())
        .collect()
}

fn damerau_levenshtein(left: &[char], right: &[char]) -> usize {
    let mut matrix = vec![vec![0_usize; right.len() + 1]; left.len() + 1];
    for (index, row) in matrix.iter_mut().enumerate() {
        row[0] = index;
    }
    for (index, value) in matrix[0].iter_mut().enumerate() {
        *value = index;
    }
    for i in 1..=left.len() {
        for j in 1..=right.len() {
            let cost = usize::from(left[i - 1] != right[j - 1]);
            let mut value = (matrix[i - 1][j] + 1)
                .min(matrix[i][j - 1] + 1)
                .min(matrix[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && left[i - 1] == right[j - 2] && left[i - 2] == right[j - 1] {
                value = value.min(matrix[i - 2][j - 2] + 1);
            }
            matrix[i][j] = value;
        }
    }
    matrix[left.len()][right.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn similar_title_is_not_duplicate_content() {
        assert!(title_similarity("Example Game", "Example Game!") > 0.9);
        assert!(title_similarity("Example Game", "Another Game") < 0.7);
    }
}
