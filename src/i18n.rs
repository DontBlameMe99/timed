//! String lookup with a single allocation for the common case.
//!
//! `Context::tr` clones the template and allocates a new string for every
//! parameter. Renders ask for the same small set of strings on every event, so
//! that work is measurable. This helper builds the final string in one pass
//! and falls back to the context's own substitution when a parameter value
//! contains a placeholder, which keeps the sequential replacement semantics.

use noctalia_rs::Context;
use serde_json::Value;

fn lookup_template<'a>(ctx: &'a Context, key: &'a str) -> &'a str {
    let root = ctx.translations();
    let mut parts = key.split('.');
    let mut value = parts.next().and_then(|first| root.get(first));
    for part in parts {
        value = value.and_then(|current| current.get(part));
    }
    value.and_then(Value::as_str).unwrap_or(key)
}

/// Whether the local renderer cannot do the job and the host's translator has
/// to.
///
/// That is a template with no `{` at all, or a value that brings its own
/// braces, which only the host replaces in sequence. The two checks are on the
/// literal brace rather than on a complete placeholder: a template whose only
/// brace is unmatched still goes through the local renderer, which copies it
/// through unchanged.
fn needs_host_translator(template: &str, params: &[(&str, String)]) -> bool {
    template.find('{').is_none()
        || params.iter().any(|(_, value)| value.contains('{'))
}

fn render(template: &str, params: &[(&str, String)]) -> String {
    let extra = params.iter().map(|(_, value)| value.len()).sum::<usize>();
    let capacity = template.len().saturating_add(extra);
    let mut out = String::with_capacity(capacity);
    let mut parts = template.split('{');
    out.push_str(parts.next().unwrap_or(""));
    for part in parts {
        let Some((name, rest)) = part.split_once('}') else {
            out.push('{');
            out.push_str(part);
            continue;
        };
        if let Some((_, value)) =
            params.iter().find(|(param, _)| *param == name)
        {
            out.push_str(value);
        } else {
            out.push('{');
            out.push_str(name);
            out.push('}');
        }
        out.push_str(rest);
    }
    out
}

#[must_use]
pub fn tr(ctx: &Context, key: &str, params: &[(&str, String)]) -> String {
    if params.is_empty() {
        return ctx.tr(key, params);
    }
    let template = lookup_template(ctx, key);
    if needs_host_translator(template, params) {
        return ctx.tr(key, params);
    }
    render(template, params)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_context;
    use crate::translations::TRANSLATIONS;

    #[test]
    fn tr_matches_the_context_for_every_template() {
        let ctx = test_context::empty("render");
        let params: &[(&str, String)] = &[
            ("duration", "1h 5m".to_owned()),
            ("time", "12:34".to_owned()),
            ("message", "wake up".to_owned()),
            ("count", "3".to_owned()),
        ];
        for (key, _) in TRANSLATIONS {
            assert_eq!(tr(&ctx, key, params), ctx.tr(key, params), "{key}");
        }
    }

    #[test]
    fn tr_preserves_sequential_substitution_for_braced_values() {
        let ctx = test_context::empty("render");
        let params: &[(&str, String)] = &[
            ("duration", "{message}".to_owned()),
            ("message", "wake up".to_owned()),
        ];
        assert_eq!(
            tr(&ctx, "launcher.message", params),
            ctx.tr("launcher.message", params)
        );
    }

    #[test]
    fn tr_falls_back_to_the_key_when_it_is_missing() {
        let ctx = test_context::context(
            "render",
            serde_json::json!({}),
            serde_json::json!({}),
            serde_json::json!({}),
        );
        let params: &[(&str, String)] = &[("duration", "5m".to_owned())];
        assert_eq!(
            tr(&ctx, "missing.key", params),
            ctx.tr("missing.key", params)
        );
    }

    #[test]
    fn tr_keeps_an_unmatched_brace() {
        let ctx = test_context::context(
            "render",
            serde_json::json!({}),
            serde_json::json!({}),
            serde_json::json!({}),
        );
        let params: &[(&str, String)] = &[("duration", "5m".to_owned())];
        let rendered = tr(&ctx, "missing {duration", params);
        assert_eq!(rendered, "missing {duration");
        assert_eq!(rendered, ctx.tr("missing {duration", params));
    }

    #[test]
    fn tr_substitutes_multiple_placeholders() {
        let ctx = test_context::context(
            "render",
            serde_json::json!({}),
            serde_json::json!({}),
            serde_json::json!({}),
        );
        let params: &[(&str, String)] = &[
            ("duration", "5m".to_owned()),
            ("message", "wake up".to_owned()),
        ];
        let rendered = tr(&ctx, "launcher.message", params);
        assert_eq!(rendered, "5m - wake up");
        assert_eq!(rendered, ctx.tr("launcher.message", params));
    }

    /// The local substitution must agree with the host translator for every
    /// template and parameter set (#22): renders ask for the same strings on
    /// every event, so a disagreement paints one text and caches another.
    #[test]
    fn tr_matches_the_host_for_arbitrary_templates_and_params() {
        use proptest::collection;
        use proptest::prelude::*;
        use proptest::test_runner::TestRunner;
        let ctx = test_context::context(
            "render",
            serde_json::json!({}),
            serde_json::json!({}),
            serde_json::json!({}),
        );
        let piece = prop::sample::select(vec![
            "launcher",
            "missing",
            "duration",
            "message",
            "",
            "{duration}",
            "{",
            "x",
        ]);
        let value_piece = prop::sample::select(vec![
            "5m",
            "{message}",
            "{duration}",
            "{}",
            "plain",
            "{",
            "wake up",
        ]);
        let param = (
            prop::sample::select(vec![
                "duration", "time", "message", "count", "", "x",
            ]),
            collection::vec(value_piece, 0..3)
                .prop_map(|pieces| pieces.concat()),
        );
        let strategy =
            (collection::vec(piece, 1..4), collection::vec(param, 0..4));
        TestRunner::default()
            .run(&strategy, |(key_pieces, params)| {
                let key = key_pieces.join(".");
                let owned: Vec<(&str, String)> = params
                    .iter()
                    .map(|(name, value)| (*name, value.clone()))
                    .collect();
                prop_assert_eq!(tr(&ctx, &key, &owned), ctx.tr(&key, &owned));
                Ok(())
            })
            .expect("tr equivalence property");
    }
}
