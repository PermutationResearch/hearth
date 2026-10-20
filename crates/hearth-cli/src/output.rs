//! The terminal boundary. Everything the CLI prints for a person goes through
//! these macros, so names, titles, errors and ids that came from the server, a
//! repository or a model cannot inject terminal control sequences: controls
//! other than newline and tab are printed as visible `\u{…}` escapes. JSON
//! keeps its exact values (see [`json`]). SSH tunnel bytes (`hearth proxy`)
//! are protocol data and never pass through here.

use serde_json::Value;

use crate::threads::escape_controls;

/// `print!` for human-readable output.
macro_rules! out {
    ($($arg:tt)*) => {
        $crate::output::stdout(&format!($($arg)*))
    };
}

/// `println!` for human-readable output.
macro_rules! outln {
    () => {
        $crate::output::stdout("\n")
    };
    ($($arg:tt)*) => {
        $crate::output::stdout(&format!("{}\n", format_args!($($arg)*)))
    };
}

/// `eprintln!` for human-readable output.
macro_rules! errln {
    ($($arg:tt)*) => {
        $crate::output::stderr(&format!("{}\n", format_args!($($arg)*)))
    };
}

pub fn stdout(text: &str) {
    print!("{}", escape_controls(text));
}

pub fn stderr(text: &str) {
    eprint!("{}", escape_controls(text));
}

/// Pretty JSON with every control character escaped. serde_json escapes the
/// C0 range inside strings but writes DEL and the C1 range (U+007F–U+009F,
/// which includes the 8-bit CSI U+009B) raw. Outside strings the pretty
/// printer only emits spaces and newlines, so every remaining control is
/// inside a string, where `\u00XX` is the same value.
pub fn json(value: &Value) -> String {
    let text = serde_json::to_string_pretty(value).unwrap_or_default();
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() && c != '\n' {
            out.push_str(&format!("\\u{:04x}", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::json;
    use serde_json::{Value, json as value};

    #[test]
    fn json_escapes_c1_and_del_and_keeps_values() {
        let original = value!({"k\u{9b}": "a\u{7f}b\u{9b}c\u{1b}d\n"});
        let text = json(&original);
        assert!(
            text.chars().all(|c| !c.is_control() || c == '\n'),
            "{text:?}"
        );
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), original);
    }
}
