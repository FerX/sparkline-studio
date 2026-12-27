//! Shared pure GRBL word syntax and bounded blocking-command metadata.
// Lexer/group rules extracted unchanged from external G-code review.
pub(crate) mod motion;

pub const MAX_SERIAL_LINE_BYTES: usize = 127;
pub(crate) const MAX_DWELL_SECONDS: f64 = 3_600.0;

#[derive(Clone, Debug)]
pub(crate) struct Word {
    pub(crate) letter: char,
    pub(crate) value: f64,
    pub(crate) source: String,
}
#[derive(Clone, Debug)]
pub(crate) struct Block {
    pub(crate) line: usize,
    pub(crate) canonical: String,
    pub(crate) words: Vec<Word>,
}
pub(crate) fn lex_line(line_number: usize, raw: &str) -> Result<Option<Block>, String> {
    let mut visible = String::new();
    let mut comment = false;
    for character in raw.chars() {
        match character {
            ';' if !comment => break,
            '(' => {
                if comment {
                    return Err(format!(
                        "Line {line_number}: Nested comments are not supported"
                    ));
                }
                comment = true;
            }
            ')' => {
                if !comment {
                    return Err(format!(
                        "Line {line_number}: Unexpected comment closing parenthesis"
                    ));
                }
                comment = false;
            }
            _ if !comment => visible.push(character.to_ascii_uppercase()),
            _ => {}
        }
    }
    if comment {
        return Err(format!(
            "Line {line_number}: Close the comment on the same line"
        ));
    }
    if !visible.is_ascii() {
        return Err(format!(
            "Line {line_number}: G-code command words must be ASCII"
        ));
    }
    let bytes = visible.as_bytes();
    let mut words = vec![];
    let mut cursor = 0;
    while cursor < bytes.len() {
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor == bytes.len() {
            break;
        }
        let letter = bytes[cursor] as char;
        if !letter.is_ascii_uppercase() {
            return Err(format!(
                "Line {line_number}: Unsupported command syntax or realtime/system command"
            ));
        }
        if !matches!(
            letter,
            'N' | 'G' | 'M' | 'X' | 'Y' | 'I' | 'J' | 'R' | 'F' | 'S' | 'P'
        ) {
            return Err(format!(
                "Line {line_number}: Unsupported axis or command word"
            ));
        }
        let start = cursor;
        cursor += 1;
        let number_start = cursor;
        if cursor < bytes.len() && matches!(bytes[cursor], b'+' | b'-') {
            cursor += 1;
        }
        let integer_start = cursor;
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            cursor += 1;
        }
        let mut digits = cursor - integer_start;
        if cursor < bytes.len() && bytes[cursor] == b'.' {
            cursor += 1;
            let fraction_start = cursor;
            while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
                cursor += 1;
            }
            digits += cursor - fraction_start;
        }
        if digits == 0 {
            return Err(format!("Line {line_number}: Command word needs a number"));
        }
        let source = &visible[start..cursor];
        let value = visible[number_start..cursor]
            .parse::<f64>()
            .map_err(|_| format!("Line {line_number}: Invalid command number"))?;
        words.push(Word {
            letter,
            value,
            source: source.to_string(),
        });
    }
    if words.is_empty() {
        return Ok(None);
    }
    if words.first().is_some_and(|word| word.letter == 'N') {
        let first = &words[0];
        if first.value.fract() != 0.0 || !(0.0..=100_000_000.0).contains(&first.value) {
            return Err(format!("Line {line_number}: Invalid line number"));
        }
        words.remove(0);
    }
    if words.iter().any(|word| word.letter == 'N') {
        return Err(format!(
            "Line {line_number}: Line number must occur once at the beginning"
        ));
    }
    if words.is_empty() {
        return Ok(None);
    }
    let canonical = words
        .iter()
        .map(|word| word.source.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    if canonical.len() + 1 > MAX_SERIAL_LINE_BYTES {
        return Err(format!(
            "Line {line_number}: Command exceeds the supported serial line length"
        ));
    }
    Ok(Some(Block {
        line: line_number,
        canonical,
        words,
    }))
}

pub(crate) fn modal_group(letter: char, value: f64) -> Result<(&'static str, f64), String> {
    let entry = if letter == 'G' {
        [
            (0.0, "G:motion"),
            (1.0, "G:motion"),
            (2.0, "G:motion"),
            (3.0, "G:motion"),
            (4.0, "G:nonmodal"),
            (17.0, "G:plane"),
            (20.0, "G:units"),
            (21.0, "G:units"),
            (40.0, "G:compensation"),
            (49.0, "G:length"),
            (54.0, "G:work"),
            (61.0, "G:path"),
            (90.0, "G:distance"),
            (91.0, "G:distance"),
            (91.1, "G:arc"),
            (92.1, "G:nonmodal"),
            (94.0, "G:feed"),
        ]
        .into_iter()
        .find(|(code, _)| (*code - value).abs() <= 1e-12)
    } else {
        [
            (2.0, "M:end"),
            (3.0, "M:power"),
            (4.0, "M:power"),
            (5.0, "M:power"),
            (30.0, "M:end"),
        ]
        .into_iter()
        .find(|(code, _)| (*code - value).abs() <= 1e-12)
    };
    entry
        .map(|(code, group)| (group, code))
        .ok_or_else(|| format!("Unsupported {letter}{value}"))
}

/// Extra ACK allowance for an explicit supported dwell; never rewrites bytes.
/// Unknown or malformed metadata receives no allowance.
pub(crate) fn dwell_wait_ms(line: &[u8]) -> u64 {
    if !line.iter().any(|byte| matches!(byte, b'P' | b'p')) {
        return 0;
    }
    let Some(block) = std::str::from_utf8(line)
        .ok()
        .and_then(|line| lex_line(1, line).ok().flatten())
    else {
        return 0;
    };
    let mut groups = std::collections::BTreeMap::new();
    let mut values = std::collections::BTreeMap::new();
    for word in block.words {
        if !word.value.is_finite() {
            return 0;
        }
        match word.letter {
            'G' | 'M' => {
                let Ok((group, code)) = modal_group(word.letter, word.value) else {
                    return 0;
                };
                if matches!(group, "G:motion" | "M:end") || groups.insert(group, code).is_some() {
                    return 0;
                }
            }
            'P' | 'F' | 'S' => {
                if values.insert(word.letter, word.value).is_some() {
                    return 0;
                }
            }
            _ => return 0,
        }
    }
    if groups.get("G:nonmodal") != Some(&4.0)
        || values.get(&'F').is_some_and(|value| *value <= 0.0)
        || values.get(&'S').is_some_and(|value| *value < 0.0)
    {
        return 0;
    }
    let Some(seconds) = values
        .get(&'P')
        .filter(|value| (0.0..=MAX_DWELL_SECONDS).contains(value))
    else {
        return 0;
    };
    (seconds * 1000.0).ceil() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dwell_allowance_uses_review_word_rules_and_finite_limits() {
        for line in [
            "G4 P7",
            "g04p+7.0",
            "N10 G4(comment)P7 ; tail",
            "G90 G21 G4 P7 F600 M5 S0",
        ] {
            assert_eq!(dwell_wait_ms(line.as_bytes()), 7000, "{line}");
        }
        assert_eq!(dwell_wait_ms(b"G4 P0.0001"), 1);
        assert_eq!(dwell_wait_ms(b"G4 P3600"), 3_600_000);
        for line in [
            "(G4 P3600) G1 X1",
            "G1 X1 ; G4 P3600",
            "G4 P-1",
            "G4 P3601",
            "G4 PNaN",
            "G4 P1 P2",
            "G4 P7 X1",
            "G4 P7 G1",
            "M117 G4 P7",
            "G4 P7 M2",
            "G90 G91 G4 P7",
            "G4",
            "G1 X1",
            "G4 P1e3",
        ] {
            assert_eq!(dwell_wait_ms(line.as_bytes()), 0, "{line}");
        }
    }
}
