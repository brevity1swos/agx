//! Semantic search over session steps — opt-in via `--features embedding-search`.
//!
//! The TUI search prompt treats a leading `//` as a semantic query: the rest
//! of the string is embedded, every step's `label + detail` is embedded, and
//! steps are ranked by cosine similarity. The top matches populate the
//! existing `search_matches` vec and flow through the same jump / highlight
//! path that string-match search already uses.
//!
//! # Why feature-gated
//!
//! `fastembed` pulls in `ort` (ONNX Runtime) + `tokenizers` + `hf-hub` for
//! the first-run model download. That's tens of MB of binary and a one-time
//! ~90MB model fetch to `~/.cache/fastembed/`. Users who just want to
//! browse traces shouldn't pay that cost. Gating on a Cargo feature keeps
//! the default binary lean (the core budget is <5MB per ROADMAP phase 4
//! acceptance) and lets power users opt in.
//!
//! # Fallback behavior
//!
//! Without the feature:
//! - `rank(..)` returns `Ok(None)` immediately (no deps pulled, no work done).
//! - The TUI reads `FEATURE_DISABLED_MESSAGE` into `status_msg`, which
//!   tells users exactly how to rebuild agx to enable semantic search.
//!
//! With the feature:
//! - `rank(..)` returns `Ok(Some(Vec<usize>))` containing original step indices
//!   sorted by similarity (descending), capped at `MAX_RESULTS`.
//! - First call triggers model load (one-time, may block the UI for a
//!   few seconds on cold cache).
//!
//! The public API is identical across both builds — callers never need a
//! `cfg!(feature = ...)` check.

use crate::timeline::Step;

/// Maximum number of matches returned for a semantic query. Keeps the
/// match-list UX readable; users who want broader recall can widen the
/// threshold in a follow-up.
#[allow(dead_code)] // used only behind the `embedding-search` feature gate
pub(crate) const MAX_RESULTS: usize = 30;

/// User-facing message shown when `//query` is entered but the feature is
/// off. Mentions both the cargo install path and the build path so users
/// can pick whichever matches their workflow.
pub const FEATURE_DISABLED_MESSAGE: &str = "semantic search not compiled in — rebuild with `cargo install agx-tui --features embedding-search` or `cargo build --release --features embedding-search`";

/// Rank steps by semantic similarity to `query`.
///
/// Returns:
/// - `Ok(Some(indices))` when the feature is on. Indices are into `steps`
///   (original order), sorted most-similar-first, capped at `MAX_RESULTS`.
///   `Ok(Some(vec![]))` (empty) when nothing cleared the similarity threshold.
/// - `Ok(None)` when the feature is off. Callers should surface
///   `FEATURE_DISABLED_MESSAGE` in that case.
///
/// # Errors
/// The model can't be loaded (e.g. the first-run download failed) or an
/// embedding call fails. A later call retries the load.
#[cfg(not(feature = "embedding-search"))]
#[allow(clippy::unnecessary_wraps)] // same signature as the feature-on build
pub fn rank(_query: &str, _steps: &[Step]) -> anyhow::Result<Option<Vec<usize>>> {
    Ok(None)
}

#[cfg(feature = "embedding-search")]
pub fn rank(query: &str, steps: &[Step]) -> anyhow::Result<Option<Vec<usize>>> {
    real::rank(query, steps).map(Some)
}

#[cfg(feature = "embedding-search")]
mod real {
    use super::{MAX_RESULTS, Step};
    use anyhow::{Context, Result};
    use fastembed::{EmbeddingModel, InitOptions, TextEmbedding};
    use std::sync::{Mutex, PoisonError};

    /// Process-wide model handle. Initialized on first call, reused for the
    /// rest of the session. A failed load leaves it empty so the next
    /// call retries.
    static MODEL: Mutex<Option<TextEmbedding>> = Mutex::new(None);

    /// Produce one input string per step for the embedder. Labels are short
    /// and semantically dense; details include the full tool call / result
    /// body. Concatenate with a separator so the embedder has both signals.
    fn step_input(step: &Step) -> String {
        let mut s = String::with_capacity(step.label.len() + step.detail.len() + 2);
        s.push_str(&step.label);
        s.push('\n');
        s.push_str(&step.detail);
        s
    }

    /// Cosine similarity between two f32 vectors. fastembed normalizes
    /// embeddings to unit length by default, so a plain dot product is the
    /// cosine. We still guard against zero-norm inputs (shouldn't happen
    /// for non-empty strings, but a crashed embed can produce them).
    fn cosine(a: &[f32], b: &[f32]) -> f32 {
        if a.len() != b.len() {
            return 0.0;
        }
        let mut dot = 0.0;
        for i in 0..a.len() {
            dot += a[i] * b[i];
        }
        dot
    }

    pub(super) fn rank(query: &str, steps: &[Step]) -> Result<Vec<usize>> {
        let query = query.trim();
        if query.is_empty() || steps.is_empty() {
            return Ok(Vec::new());
        }
        let mut guard = MODEL.lock().unwrap_or_else(PoisonError::into_inner);
        let model = match &mut *guard {
            Some(m) => m,
            empty => empty.insert(
                TextEmbedding::try_new(InitOptions::new(EmbeddingModel::AllMiniLML6V2))
                    .context("loading the embedding model")?,
            ),
        };
        let q = model
            .embed(vec![query.to_string()], None)
            .context("embedding the query")?
            .into_iter()
            .next()
            .context("embedder returned nothing for the query")?;
        let inputs: Vec<String> = steps.iter().map(step_input).collect();
        let step_vecs = model.embed(inputs, None).context("embedding steps")?;

        let mut scored: Vec<(usize, f32)> = step_vecs
            .into_iter()
            .enumerate()
            .map(|(i, v)| (i, cosine(&q, &v)))
            .collect();
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        // Threshold: cosine below 0.25 is noise for MiniLM-L6 on short
        // strings. Drop them rather than presenting arbitrary ranked junk
        // when nothing actually matches.
        Ok(scored
            .into_iter()
            .filter(|(_, s)| *s >= 0.25)
            .take(MAX_RESULTS)
            .map(|(i, _)| i)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feature_disabled_message_mentions_rebuild_hint() {
        assert!(FEATURE_DISABLED_MESSAGE.contains("--features embedding-search"));
    }

    #[cfg(not(feature = "embedding-search"))]
    #[test]
    fn rank_returns_none_without_feature() {
        use crate::timeline::user_text_step;
        let steps = vec![user_text_step("hello"), user_text_step("world")];
        assert!(rank("hello", &steps).unwrap().is_none());
    }

    #[cfg(not(feature = "embedding-search"))]
    #[test]
    fn rank_ignores_empty_inputs_without_feature() {
        // Even with empty inputs the feature-off stub returns None —
        // there's no "fast path" that leaks differences in behavior
        // between empty vs non-empty inputs.
        assert!(rank("", &[]).unwrap().is_none());
        assert!(rank("q", &[]).unwrap().is_none());
    }
}
