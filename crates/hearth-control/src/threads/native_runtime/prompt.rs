//! Preserve the current request while fitting durable context to the native profile.
use std::io::{self, Write};

const MAX_BYTES: usize = 60 * 1024;
const PREFIX: &str = "Hearth-owned durable thread context:\n";
const REQUEST: &str = "\n\nCurrent human request:\n";
const EMPTY_VIEW: &str = "<chat>\n</chat>";
const EMPTY_PARAMS_BYTES: usize = br#"{"prompt":[{"type":"text","text":""}]}"#.len();

struct Bytes(usize);
impl Write for Bytes {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self.0.saturating_add(bytes.len());
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// JSON string contents, without allocating an encoded copy or its quotes.
fn encoded_bytes(text: &str) -> serde_json::Result<usize> {
    let mut bytes = Bytes(0);
    serde_json::to_writer(&mut bytes, text)?;
    Ok(bytes.0 - 2)
}

pub(super) fn view_budget(request: &str) -> serde_json::Result<Option<usize>> {
    let fixed = (EMPTY_PARAMS_BYTES + encoded_bytes(PREFIX)? + encoded_bytes(REQUEST)?)
        .saturating_add(encoded_bytes(request)?);
    let Some(room) = MAX_BYTES.checked_sub(fixed) else {
        return Ok(None);
    };
    if room < encoded_bytes(EMPTY_VIEW)? {
        return Ok(None);
    }
    // ponytail: worst-case JSON escaping reserves six bytes per view byte;
    // use exact escaped-view fitting if native context density becomes limiting.
    Ok(Some(room / 6))
}

pub(super) fn render(view: &str, request: &str) -> String {
    format!("{PREFIX}{view}{REQUEST}{request}")
}

pub(super) fn fits(text: &str) -> serde_json::Result<bool> {
    Ok(EMPTY_PARAMS_BYTES.saturating_add(encoded_bytes(text)?) <= MAX_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hearth_optchat::{Limits, LogEntry, MessageKind, Node, Tree};
    use serde_json::json;
    use std::collections::HashMap;

    #[test]
    fn restored_native_context_fits_without_dropping_the_current_request() {
        let mut tree = Tree::new(Limits::default());
        let mut log = Vec::new();
        let mut nodes: HashMap<_, Node> = HashMap::new();
        for i in 0..256 {
            let entry = LogEntry::new(
                MessageKind::Tool,
                format!("file {i}: {}", "x".repeat(380)),
                i,
            );
            log.push(entry.clone());
            tree.push(entry);
        }
        for resolved in tree.plan(4, &Default::default()).verbatim {
            nodes.insert(resolved.part, resolved.node);
        }
        let state = tree.state();
        let mut tree = Tree::restore(log.clone(), nodes.clone(), state, Limits::default()).unwrap();
        let request = "Review the workspace.\nKeep the full request: \"résumé\" 🦀";
        assert!(!fits(&render(&tree.render().unwrap(), request)).unwrap());
        tree.constrain_view(view_budget(request).unwrap().unwrap());
        loop {
            let plan = tree.plan(4, &Default::default());
            for resolved in plan.verbatim {
                nodes.insert(resolved.part, resolved.node);
            }
            if plan.build.is_empty() || (tree.pending() == 0 && tree.view_target().is_none()) {
                break;
            }
            for part in plan.build {
                let resolved = tree.give_up(part);
                nodes.insert(resolved.part, resolved.node);
            }
        }
        let view = tree.render().unwrap();
        let text = render(&view, request);
        let encoded = serde_json::to_vec(&json!({"prompt":[{"type":"text","text":text}]})).unwrap();
        assert!(
            encoded.len() <= MAX_BYTES,
            "compacted native prompt exceeds its frame"
        );
        assert!(fits(&text).unwrap());
        assert!(
            text.ends_with(request),
            "the human request must never be truncated"
        );
        assert_eq!(tree.view().first().unwrap().start(), 0);
        assert_eq!(tree.view().last().unwrap().end(), 256);
        let restored = Tree::restore(log, nodes, tree.state(), Limits::default()).unwrap();
        assert_eq!(
            restored.render().unwrap(),
            view,
            "restore must preserve the compacted bytes"
        );
    }

    #[test]
    fn native_budget_accounts_for_json_escaping_and_utf8() {
        for request in ["plain", "\"\\\n\r\t\0", "résumé 🦀"] {
            let budget = view_budget(request).unwrap().unwrap();
            let text = render(&"\0".repeat(budget), request);
            let encoded =
                serde_json::to_vec(&json!({"prompt":[{"type":"text","text":text}]})).unwrap();
            assert!(
                encoded.len() <= MAX_BYTES,
                "native prompt budget must include JSON escaping"
            );
            assert!(fits(&text).unwrap());
            let overflow = render(&"\0".repeat(budget + 1), request);
            let encoded =
                serde_json::to_vec(&json!({"prompt":[{"type":"text","text":overflow}]})).unwrap();
            assert!(encoded.len() > MAX_BYTES);
            assert!(
                !fits(&overflow).unwrap(),
                "escaped prompt overflow must be refused"
            );
        }
    }

    #[test]
    fn an_oversized_request_is_refused_without_truncation_or_compaction() {
        let base =
            serde_json::to_vec(&json!({"prompt":[{"type":"text","text":render(EMPTY_VIEW, "")}]}))
                .unwrap()
                .len();
        let request = "x".repeat(MAX_BYTES - base);
        assert!(view_budget(&request).unwrap().is_some());
        assert!(fits(&render(EMPTY_VIEW, &request)).unwrap());
        let overflow = request + "x";
        assert_eq!(view_budget(&overflow).unwrap(), None);
        assert!(!fits(&render(EMPTY_VIEW, &overflow)).unwrap());
        assert_eq!(view_budget(&"\0".repeat(MAX_BYTES / 6)).unwrap(), None);
    }
}
