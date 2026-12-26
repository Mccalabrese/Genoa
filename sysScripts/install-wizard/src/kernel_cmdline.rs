//! Edits for /etc/kernel/cmdline. Keep byte offsets into the original file so
//! comments, whitespace, quoting and unrelated parameters survive a write.
use std::ops::Range;

pub struct Argument<'a> {
    pub range: Range<usize>,
    pub key: &'a str,
    pub value: Option<&'a str>,
}

impl<'a> Argument<'a> {
    // Accept one pair of double quotes around the whole argument or its value.
    // Linux and userspace can interpret shell-style quote fragments differently.
    fn parse_config(raw: &'a str, range: Range<usize>) -> Option<Self> {
        let whole_quoted = raw.starts_with('"');
        let text = if whole_quoted { unquote(raw)? } else { raw };
        let (key, value) = match text.split_once('=') {
            Some((key, value)) if !whole_quoted => (key, Some(unquote(value)?)),
            Some((key, value)) => (key, Some(value)),
            None => (text, None),
        };
        if key.is_empty()
            || key.contains(['"', '\''])
            || key.bytes().any(|b| b.is_ascii_whitespace())
        {
            return None;
        }
        Some(Self { range, key, value })
    }

    fn is_separator(&self) -> bool {
        self.key == "--" && self.value.is_none()
    }

    fn comparison_value(&self) -> Option<&str> {
        // The DRM modeset parameter is a kernel bool. A bare bool means true.
        if self.value.is_none() && same_key(self.key, "nvidia-drm.modeset") {
            Some("1")
        } else {
            self.value
        }
    }
}

fn unquote(text: &str) -> Option<&str> {
    if let Some(rest) = text.strip_prefix('"') {
        let inner = rest.strip_suffix('"')?;
        return (!inner.contains('"')).then_some(inner);
    }
    (!text.contains(['"', '\''])).then_some(text)
}

/// mkinitcpio can pass indented comments through as arguments. Only a hash
/// in column zero reliably starts a comment in /etc/kernel/cmdline.
pub fn config_arguments(content: &str) -> Option<Vec<Argument<'_>>> {
    let mut args = Vec::new();
    let mut offset = 0;
    for line in content.split_inclusive('\n') {
        let base = offset;
        offset += line.len();
        if line.starts_with('#') {
            continue;
        }
        if line.trim_start().starts_with('#') {
            return None;
        }
        if args.last().is_some_and(Argument::is_separator) {
            continue;
        }
        for (start, raw) in tokens(line) {
            let start = base + start;
            let arg = Argument::parse_config(raw, start..start + raw.len())?;
            let end = arg.is_separator();
            args.push(arg);
            if end {
                break;
            }
        }
    }
    Some(args)
}

/// /proc/cmdline has no comments or shell quoting. Preserve ambiguous
/// fragments so they can't look like a known root device during migration.
pub fn live_arguments(content: &str) -> impl Iterator<Item = Argument<'_>> {
    tokens(content).map(|(start, raw)| {
        let whole_quoted = raw.starts_with('"');
        let text = if whole_quoted {
            unquote(raw).unwrap_or(raw)
        } else {
            raw
        };
        let (key, value) = match text.split_once('=') {
            Some((key, value)) if !whole_quoted => (key, Some(unquote(value).unwrap_or(value))),
            Some((key, value)) => (key, Some(value)),
            None => (text, None),
        };
        Argument {
            range: start..start + raw.len(),
            key,
            value,
        }
    })
}

pub fn live_has_quiet(content: &str) -> bool {
    live_arguments(content)
        .take_while(|arg| !arg.is_separator())
        .any(|arg| arg.key == "quiet")
}

/// Split only on unquoted ASCII whitespace. Each separator is one byte, so
/// the offsets still refer to the original text even with UTF-8 values.
fn tokens(line: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut quoted = false;
    let mut offset = 0;
    line.split(move |ch: char| {
        if ch == '"' {
            quoted = !quoted;
        }
        !quoted && ch.is_ascii_whitespace()
    })
    .filter_map(move |raw| {
        let start = offset;
        offset += raw.len() + 1;
        (!raw.is_empty()).then_some((start, raw))
    })
}

fn same_key(left: &str, right: &str) -> bool {
    // Linux treats hyphens and underscores in parameter names as equivalent.
    let normalize = |b| if b == b'-' { b'_' } else { b };
    left.bytes().map(normalize).eq(right.bytes().map(normalize))
}

/// Only compare keys we manage. Repeated keys such as console= may be intentional.
pub fn append_defaults(content: &str, defaults: &[&str]) -> Result<Option<String>, String> {
    let Some(args) = config_arguments(content) else {
        return Err(
            "Ambiguous argument or indented comment in /etc/kernel/cmdline. Leaving it unchanged."
                .into(),
        );
    };
    let mut missing = Vec::new();
    for default in defaults {
        let (key, expects_value) = default
            .split_once('=')
            .map_or((*default, false), |(key, _)| (key, true));
        let mut matches = args.iter().filter(|arg| same_key(arg.key, key));
        if let Some(first) = matches.next() {
            let value = first.comparison_value();
            if expects_value && value.is_none_or(|v| v.trim().is_empty()) {
                return Err(format!(
                    "Expected a value for {key} in /etc/kernel/cmdline. Leaving it unchanged."
                ));
            }
            if !expects_value && value.is_some() {
                return Err(format!(
                    "Expected {key} without a value in /etc/kernel/cmdline. Leaving it unchanged."
                ));
            }
            if matches.any(|arg| arg.comparison_value() != value) {
                return Err(format!(
                    "Conflicting {key} settings in /etc/kernel/cmdline. Leaving it unchanged."
                ));
            }
        } else {
            missing.push(*default);
        }
    }
    if missing.is_empty() {
        return Ok(None);
    }
    let mut updated = content.to_owned();
    let flags = missing.join(" ");
    match args.last() {
        Some(arg) if arg.is_separator() => {
            updated.insert_str(arg.range.start, &format!("{flags} "))
        }
        Some(arg) => updated.insert_str(arg.range.end, &format!(" {flags}")),
        None => {
            if !updated.is_empty() && !updated.ends_with('\n') {
                updated.push('\n');
            }
            updated.push_str(&flags);
            updated.push('\n');
        }
    }
    Ok(Some(updated))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_values_compare_by_content_without_rewriting_the_source() {
        let input = r#""nvidia-drm.modeset=1" nvidia_drm.modeset="1" nvidia-drm.modeset=1"#;
        assert_eq!(append_defaults(input, &["nvidia-drm.modeset=1"]), Ok(None));
        assert!(
            append_defaults(
                &format!("{input} nvidia_drm.modeset=\"0\""),
                &["nvidia-drm.modeset=1"]
            )
            .is_err()
        );

        let args =
            config_arguments(r#""quiet" "root=LABEL=Arch Linux" empty="" tag="a # b""#).unwrap();
        assert_eq!(args[0].key, "quiet");
        assert_eq!(args[0].value, None);
        assert_eq!(args[1].value, Some("LABEL=Arch Linux"));
        assert_eq!(args[2].value, Some(""));
        assert_eq!(args[3].value, Some("a # b"));
    }

    #[test]
    fn unsupported_quote_fragments_stop_edits() {
        for input in [
            r#""nvidia-drm.modeset"="1""#,
            r#"k="a""b""#,
            r#"k=a"b""#,
            r#"k="a"b"#,
            r#"ro"ot"=other"#,
            "root=\"first\nsecond\"",
            "'root'=other",
        ] {
            assert!(append_defaults(input, &["quiet"]).is_err(), "{input}");
        }
    }

    #[test]
    fn only_config_files_have_comments() {
        assert!(config_arguments("# quiet\n").unwrap().is_empty());
        assert!(config_arguments("\t# quiet\n").is_none());
        for line in ["# quiet", "  # quiet"] {
            assert!(live_has_quiet(line));
        }
    }

    #[test]
    fn live_quotes_only_normalize_one_complete_pair() {
        for raw in [r#""root=foo""#, r#"root="foo""#, "root=foo"] {
            let arg = live_arguments(raw).next().unwrap();
            assert_eq!((arg.key, arg.value), ("root", Some("foo")));
        }
        for raw in [
            r#""root="foo"#,
            r#""root="foo"""#,
            r#"root=""foo"""#,
            r#"tag="a"b"#,
        ] {
            let arg = live_arguments(raw).next().unwrap();
            assert_eq!((arg.key, arg.value.unwrap()), raw.split_once('=').unwrap());
        }
    }

    #[test]
    fn live_arguments_use_kernel_quoting_without_shell_rules() {
        let live = "root=LABEL=O'Brien tag=\"a\"b quiet";
        assert!(config_arguments(live).is_none());
        assert!(live_has_quiet(live));
        assert!(live_has_quiet("label='a quiet b'"));
        assert!(live_has_quiet(r#""quiet=0""#));
        for line in [
            "'quiet'",
            r#""quiet"="0""#,
            r#"tag=prefix" quiet "suffix"#,
            r#"root=LABEL=O'Brien "--" quiet"#,
            "tag=\"unfinished quiet",
        ] {
            assert!(!live_has_quiet(line), "{line}");
        }
    }

    #[test]
    fn integer_settings_require_values_but_bare_modeset_means_true() {
        let defaults = [
            "loglevel=3",
            "nvidia-drm.modeset=1",
            "nvidia.NVreg_PreserveVideoMemoryAllocations=1",
        ];
        for input in [
            "loglevel",
            "loglevel=",
            "loglevel=\" \"",
            "nvidia_drm.modeset=",
            "nvidia-drm.modeset=\"\"",
            "nvidia.NVreg_PreserveVideoMemoryAllocations",
            "nvidia.NVreg_PreserveVideoMemoryAllocations=",
            "nvidia_drm.modeset nvidia-drm.modeset=0",
        ] {
            assert!(append_defaults(input, &defaults).is_err(), "{input}");
        }
        let valid = "loglevel=0 nvidia_drm.modeset nvidia-drm.modeset=1 nvidia.NVreg_PreserveVideoMemoryAllocations=0";
        assert_eq!(append_defaults(valid, &defaults), Ok(None));
    }

    #[test]
    fn edits_only_the_last_active_line_and_keeps_quoted_values() {
        let input = "# quiet\nroot=\"LABEL=Arch Linux\" x=\"a loglevel=6\"\n  rw\t \n# note\n";
        let output = append_defaults(input, &["quiet", "loglevel=3"])
            .unwrap()
            .unwrap();
        assert_eq!(output, input.replace("rw", "rw quiet loglevel=3"));
        assert_eq!(append_defaults(&output, &["quiet", "loglevel=3"]), Ok(None));
    }

    #[test]
    fn hash_within_an_argument_is_data_and_init_arguments_are_separate() {
        let input = "tag=a#b loglevel=5 -- quiet";
        assert_eq!(
            append_defaults(input, &["quiet", "loglevel=3"])
                .unwrap()
                .unwrap(),
            "tag=a#b loglevel=5 quiet -- quiet"
        );
        assert_eq!(
            append_defaults("# quiet", &["quiet"]).unwrap().unwrap(),
            "# quiet\nquiet\n"
        );
    }

    #[test]
    fn duplicate_managed_keys_and_invalid_quotes_are_checked_across_lines() {
        let defaults = ["nvidia-drm.modeset=1"];
        assert!(append_defaults("nvidia_drm.modeset=0\nnvidia-drm.modeset=1", &defaults).is_err());
        assert_eq!(
            append_defaults("nvidia_drm.modeset=0\nnvidia-drm.modeset=0", &defaults),
            Ok(None)
        );
        assert!(append_defaults("root=\"LABEL=broken", &defaults).is_err());
        assert!(
            append_defaults("console=tty0 console=tty1", &defaults)
                .unwrap()
                .is_some()
        );
    }
}
