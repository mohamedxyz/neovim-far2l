//! What gets typed into PowerShell.

use crate::screen::MARKER_OSC;

/// PSReadLine redraws the whole line as it grows; keep it sane.
const MAX_LINE: usize = 8000;

/// Every character PowerShell reads as a single quote. Doubling one inside a
/// single-quoted string yields that character.
pub fn is_quote(c: u32) -> bool {
    matches!(c, 0x27 | 0x2018..=0x201B)
}

pub fn quote(arg: &str) -> String {
    let mut out = String::from("'");
    for c in arg.chars() {
        out.push(c);
        if is_quote(c.into()) {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

/// Whether `line` can sit between the braces as it is: nothing that could close
/// them, leave the parser waiting for more, or comment out the rest.
fn is_plain(line: &str) -> bool {
    const KEYWORDS: [&str; 30] = [
        "begin",
        "break",
        "catch",
        "class",
        "clean",
        "continue",
        "data",
        "do",
        "dynamicparam",
        "else",
        "elseif",
        "end",
        "enum",
        "exit",
        "filter",
        "finally",
        "for",
        "foreach",
        "from",
        "function",
        "if",
        "param",
        "process",
        "return",
        "switch",
        "throw",
        "trap",
        "try",
        "using",
        "while",
    ];
    line.chars().all(|c| c.is_alphanumeric() || " -_.\\/:=+,%*?~".contains(c))
        // The stop-parsing token takes the closing brace with it.
        && !line.contains("--%")
        && line
            .split_whitespace()
            .next()
            .is_some_and(|word| !KEYWORDS.iter().any(|k| word.eq_ignore_ascii_case(k)))
}

/// What to type so that `line` runs in `dir` or not at all. It is a single
/// physical line whatever `line` holds.
pub fn command_line(dir: &str, line: &str) -> Result<Vec<u8>, &'static str> {
    let line = line.replace("\r\n", "\n");
    if dir.chars().any(char::is_control) {
        return Err("the directory name has control characters");
    }
    if line.chars().any(|c| c.is_control() && c != '\n') {
        return Err("the command has control characters");
    }
    let mut out = format!(" Set-Location -LiteralPath {}", quote(dir));
    if !line.trim().is_empty() {
        let body = if is_plain(&line) {
            line
        } else if line.contains('\n') {
            let parts: Vec<_> = line.split('\n').map(quote).collect();
            format!("Invoke-Expression (({}) -join [char]10)", parts.join(","))
        } else {
            format!("Invoke-Expression {}", quote(&line))
        };
        out += &format!("; if ($?) {{ {body} }}");
    }
    if out.len() > MAX_LINE {
        return Err("the line is too long");
    }
    out.push('\r');
    Ok(out.into_bytes())
}

pub fn launch_line(name: &str) -> Option<String> {
    (!name.chars().any(char::is_control)).then(|| format!("& {}", quote(&format!(".\\{name}"))))
}

/// Run after the profile: wraps whatever `prompt` it left so that each prompt
/// also prints an invisible marker with the current directory. `$?` is restored for prompts that show the
/// last result. No double quotes, which keeps the command line simple.
pub fn hook(token: &str) -> String {
    format!(
        "$global:__nfarPrompt = $function:prompt; \
         function global:prompt {{ \
         $nfarOk = $global:?; \
         if (-not $nfarOk) {{ Write-Error 'nfar' -ErrorAction Ignore }}; \
         $nfarText = -join @(& $global:__nfarPrompt); \
         if (-not $nfarText) {{ $nfarText = 'PS> ' }}; \
         $nfarDir = ''; \
         if ($PWD.Provider.Name -eq 'FileSystem') {{ $nfarDir = $PWD.ProviderPath }}; \
         [string][char]27 + ']{MARKER_OSC};{token};' + $nfarDir + [char]7 + $nfarText }}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(dir: &str, l: &str) -> Result<String, &'static str> {
        command_line(dir, l).map(|b| String::from_utf8(b).unwrap())
    }

    #[test]
    fn quoting_doubles_every_kind_of_quote() {
        assert_eq!(quote("it's"), "'it''s'");
        assert_eq!(quote("\u{2018}\u{2019}\u{201a}\u{201b}"), {
            "'\u{2018}\u{2018}\u{2019}\u{2019}\u{201a}\u{201a}\u{201b}\u{201b}'"
        });
        assert_eq!(quote("$x `y` \"z\" \u{201c}"), "'$x `y` \"z\" \u{201c}'");
        assert_eq!(launch_line("a'b.exe").unwrap(), "& '.\\a''b.exe'");
        assert!(launch_line("a\nb").is_none());
    }

    #[test]
    fn command_lines() {
        let at = " Set-Location -LiteralPath 'C:\\a b'";
        assert_eq!(line("C:\\a b", " ").unwrap(), format!("{at}\r"));
        assert_eq!(
            line("C:\\a b", "git status").unwrap(),
            format!("{at}; if ($?) {{ git status }}\r")
        );
        for odd in ["a; b", "}; b; {", "a `", "'x", "a # b", "a | b", "a \u{2013}x", "cmd --% x"] {
            let want = format!("{at}; if ($?) {{ Invoke-Expression {} }}\r", quote(odd));
            assert_eq!(line("C:\\a b", odd).unwrap(), want);
        }
        assert!(line("C:\\a b", "Foreach x").unwrap().contains("Invoke-Expression"));
        assert_eq!(
            line("C:\\a b", "a\r\nb'").unwrap(),
            format!("{at}; if ($?) {{ Invoke-Expression (('a','b''') -join [char]10) }}\r")
        );
        assert!(line("C:\\a\nb", "x").is_err());
        assert!(line("C:\\a", "x\ty").is_err());
        assert!(line("C:\\a", &"x".repeat(9000)).is_err());
    }

    #[test]
    fn hook_is_one_line_without_double_quotes() {
        let hook = hook("t");
        assert!(!hook.contains(['"', '\n']) && hook.contains("]7791;t"));
    }
}
