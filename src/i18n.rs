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
fn needs_host_translator(template: &str, params: &[(&str, &str)]) -> bool {
    template.find('{').is_none()
        || params.iter().any(|(_, value)| value.contains('{'))
}

fn render(template: &str, params: &[(&str, &str)]) -> String {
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

/// The host translator's own spelling, reached only for the templates and
/// braced values the local renderer leaves alone.
fn host_tr(ctx: &Context, key: &str, params: &[(&str, &str)]) -> String {
    let owned: Vec<(&str, String)> = params
        .iter()
        .map(|(name, value)| (*name, (*value).to_owned()))
        .collect();
    ctx.tr(key, &owned)
}

#[must_use]
pub fn tr(ctx: &Context, key: &str, params: &[(&str, &str)]) -> String {
    if params.is_empty() {
        return ctx.tr(key, &[]);
    }
    let template = lookup_template(ctx, key);
    if needs_host_translator(template, params) {
        return host_tr(ctx, key, params);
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
        let params: &[(&str, &str)] = &[
            ("duration", "1h 5m"),
            ("time", "12:34"),
            ("message", "wake up"),
            ("count", "3"),
        ];
        let owned: Vec<(&str, String)> = params
            .iter()
            .map(|(name, value)| (*name, (*value).to_owned()))
            .collect();
        for (key, _) in TRANSLATIONS {
            assert_eq!(tr(&ctx, key, params), ctx.tr(key, &owned), "{key}");
        }
    }

    #[test]
    fn tr_preserves_sequential_substitution_for_braced_values() {
        let ctx = test_context::empty("render");
        let params: &[(&str, &str)] =
            &[("duration", "{message}"), ("message", "wake up")];
        let owned: Vec<(&str, String)> = params
            .iter()
            .map(|(name, value)| (*name, (*value).to_owned()))
            .collect();
        assert_eq!(
            tr(&ctx, "launcher.message", params),
            ctx.tr("launcher.message", &owned)
        );
    }
}
