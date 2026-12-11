// Otimizado para ParsedCommand - zero alocação no hot path
use crate::domain::parsed_command::ParsedCommand;
use crate::protocol::parser::{eq_ignore_ascii_case, split_first_word, trim, ParseError};
use std::time::Duration;

/// Find the end of the first command (first \r\n after the command, including any trailing whitespace).
#[allow(dead_code)]
#[inline(always)]
fn find_command_end(buf: &[u8]) -> usize {
    // Find first \r\n
    for i in 0..buf.len().saturating_sub(1) {
        if buf[i] == b'\r' && buf[i + 1] == b'\n' {
            return i + 2; // Include \r\n
        }
    }
    // No \r\n found — return full buffer (should not happen for complete commands)
    buf.len()
}

/// Parse inline command into borrowed ParsedCommand (zero allocation).
/// Returns FrameResult with borrowed command or error.
/// Only parses the first complete command (up to first \r\n), leaving the rest for subsequent calls.
pub fn parse_inline_borrowed<'a>(
    original_input: &'a [u8],
) -> Result<FrameResultBorrowed<'a>, ParseError> {
    // Use memchr for fast \r\n scanning (SIMD-accelerated)
    let (pos, terminator_len) = match memchr::memchr2(b'\r', b'\n', original_input) {
        Some(p)
            if p + 1 < original_input.len()
                && original_input[p] == b'\r'
                && original_input[p + 1] == b'\n' =>
        {
            (p, 2)
        }
        Some(p) if original_input[p] == b'\n' => (p, 1), // Handle bare \n
        _ => {
            // No complete command yet - need more data
            return Ok(FrameResultBorrowed::Incomplete);
        }
    };

    // The terminator may be CRLF or a bare LF.
    let command_end = pos + terminator_len;
    let input = trim(&original_input[..pos]);

    if input.is_empty() {
        // Empty line (just \r\n), skip it
        return Ok(FrameResultBorrowed::Skip {
            consumed: command_end,
        });
    }

    let (verb, rest) = split_first_word(input);

    // Reordenado por frequência: GET/SET primeiro
    if eq_ignore_ascii_case(verb, b"GET") {
        return parse_get_borrowed(original_input, rest, command_end);
    }
    if eq_ignore_ascii_case(verb, b"SET") {
        return parse_set_borrowed(original_input, rest, command_end);
    }
    if eq_ignore_ascii_case(verb, b"PING") {
        return Ok(FrameResultBorrowed::Complete {
            consumed: command_end,
            command: ParsedCommand::Ping,
        });
    }
    if eq_ignore_ascii_case(verb, b"DEL") {
        return parse_del_borrowed(original_input, rest, command_end);
    }
    if eq_ignore_ascii_case(verb, b"INCR") {
        return parse_incr_borrowed(original_input, rest, command_end);
    }
    if eq_ignore_ascii_case(verb, b"INFO") {
        return Ok(FrameResultBorrowed::Complete {
            consumed: command_end,
            command: ParsedCommand::Info,
        });
    }
    if eq_ignore_ascii_case(verb, b"DBSIZE") {
        return Ok(FrameResultBorrowed::Complete {
            consumed: command_end,
            command: ParsedCommand::DbSize,
        });
    }
    if eq_ignore_ascii_case(verb, b"EXISTS") {
        return parse_single_key_borrowed(original_input, rest, command_end, |key| {
            ParsedCommand::Exists { key }
        });
    }
    if eq_ignore_ascii_case(verb, b"TTL") {
        return parse_single_key_borrowed(original_input, rest, command_end, |key| {
            ParsedCommand::Ttl { key }
        });
    }
    if eq_ignore_ascii_case(verb, b"EXPIRE") {
        return parse_expire_borrowed(original_input, rest, command_end);
    }
    if eq_ignore_ascii_case(verb, b"FLUSHDB") {
        let rest = trim(rest);
        if !rest.is_empty() {
            return Err(ParseError::SyntaxError("FLUSHDB takes no arguments".into()));
        }
        return Ok(FrameResultBorrowed::Complete {
            consumed: command_end,
            command: ParsedCommand::FlushDb,
        });
    }
    if eq_ignore_ascii_case(verb, b"KEYS") {
        let rest = trim(rest);
        if !rest.is_empty() {
            return Err(ParseError::SyntaxError("KEYS takes no arguments".into()));
        }
        return Ok(FrameResultBorrowed::Complete {
            consumed: command_end,
            command: ParsedCommand::Keys,
        });
    }
    if eq_ignore_ascii_case(verb, b"MGET") {
        return parse_mget_borrowed(original_input, rest, command_end);
    }
    if eq_ignore_ascii_case(verb, b"MSET") {
        return parse_mset_borrowed(original_input, rest, command_end);
    }

    Err(ParseError::UnknownCommand(
        String::from_utf8_lossy(verb).into_owned(),
    ))
}

#[derive(Debug)]
pub enum FrameResultBorrowed<'a> {
    Complete {
        consumed: usize,
        command: ParsedCommand<'a>,
    },
    Incomplete,
    Skip {
        consumed: usize,
    },
}

fn parse_get_borrowed<'a>(
    _original_input: &'a [u8],
    rest: &'a [u8],
    command_end: usize,
) -> Result<FrameResultBorrowed<'a>, ParseError> {
    let rest_trimmed = trim(rest);
    if rest_trimmed.is_empty() {
        return Err(ParseError::SyntaxError(
            "GET requires exactly 1 argument: GET <key>".into(),
        ));
    }
    let (key, trailing) = split_first_word(rest_trimmed);
    validate_key_utf8(key)?;
    let trailing = trim(trailing);
    if !trailing.is_empty() {
        return Err(ParseError::SyntaxError(
            "GET requires exactly 1 argument: GET <key>".into(),
        ));
    }
    Ok(FrameResultBorrowed::Complete {
        consumed: command_end,
        command: ParsedCommand::Get { key },
    })
}

fn parse_set_borrowed<'a>(
    _original_input: &'a [u8],
    rest: &'a [u8],
    command_end: usize,
) -> Result<FrameResultBorrowed<'a>, ParseError> {
    let rest_trimmed = trim(rest);
    if rest_trimmed.is_empty() {
        return Err(ParseError::SyntaxError(
            "SET requires at least 2 arguments: SET <key> <value>".into(),
        ));
    }
    let (key, value_part) = split_first_word(rest_trimmed);
    if key.is_empty() {
        return Err(ParseError::SyntaxError(
            "SET requires at least 2 arguments: SET <key> <value>".into(),
        ));
    }
    validate_key_utf8(key)?;
    let value_part = trim(value_part);
    if value_part.is_empty() {
        return Err(ParseError::SyntaxError(
            "SET requires at least 2 arguments: SET <key> <value>".into(),
        ));
    }
    // In pipelined mode, value_part may contain "\r\nSET ..." from subsequent commands.
    // We must only take the first token as the value, just like the original parser.
    let (value, trailing) = split_first_word(value_part);
    let trailing = trim(trailing);
    // Match the owned parser's Redis-style EX/PX TTL suffix.
    let ttl = if trailing.is_empty() {
        None
    } else {
        let (option, value) = split_first_word(trailing);
        let value = trim(value);
        if value.is_empty() || !trim(split_first_word(value).1).is_empty() {
            return Err(ParseError::SyntaxError(
                "SET requires [EX seconds | PX milliseconds]".into(),
            ));
        }
        let amount = parse_u64_ascii(value)
            .ok_or_else(|| ParseError::SyntaxError("SET TTL must be a positive integer".into()))?;
        let ttl = if eq_ignore_ascii_case(option, b"EX") {
            Duration::from_secs(amount)
        } else if eq_ignore_ascii_case(option, b"PX") {
            Duration::from_millis(amount)
        } else {
            return Err(ParseError::SyntaxError("SET: unknown TTL option".into()));
        };
        if std::time::Instant::now().checked_add(ttl).is_none()
            || std::time::SystemTime::now().checked_add(ttl).is_none()
        {
            return Err(ParseError::SyntaxError("SET TTL is too large".into()));
        }
        Some(ttl)
    };
    Ok(FrameResultBorrowed::Complete {
        consumed: command_end,
        command: ParsedCommand::Set { key, value, ttl },
    })
}

fn parse_del_borrowed<'a>(
    _original_input: &'a [u8],
    rest: &'a [u8],
    command_end: usize,
) -> Result<FrameResultBorrowed<'a>, ParseError> {
    let rest = trim(rest);
    if rest.is_empty() {
        return Err(ParseError::SyntaxError(
            "DEL requires exactly 1 argument: DEL <key>".into(),
        ));
    }
    let (key, trailing) = split_first_word(rest);
    validate_key_utf8(key)?;
    let trailing = trim(trailing);
    if !trailing.is_empty() {
        return Err(ParseError::SyntaxError(
            "DEL requires exactly 1 argument: DEL <key>".into(),
        ));
    }
    Ok(FrameResultBorrowed::Complete {
        consumed: command_end,
        command: ParsedCommand::Del { key },
    })
}

fn parse_incr_borrowed<'a>(
    _original_input: &'a [u8],
    rest: &'a [u8],
    command_end: usize,
) -> Result<FrameResultBorrowed<'a>, ParseError> {
    let rest = trim(rest);
    if rest.is_empty() {
        return Err(ParseError::SyntaxError(
            "INCR requires exactly 1 argument: INCR <key>".into(),
        ));
    }
    let (key, trailing) = split_first_word(rest);
    validate_key_utf8(key)?;
    let trailing = trim(trailing);
    if !trailing.is_empty() {
        return Err(ParseError::SyntaxError(
            "INCR requires exactly 1 argument: INCR <key>".into(),
        ));
    }
    Ok(FrameResultBorrowed::Complete {
        consumed: command_end,
        command: ParsedCommand::Incr { key },
    })
}

fn parse_single_key_borrowed<'a>(
    _original_input: &'a [u8],
    rest: &'a [u8],
    command_end: usize,
    constructor: fn(&'a [u8]) -> ParsedCommand<'a>,
) -> Result<FrameResultBorrowed<'a>, ParseError> {
    let rest = trim(rest);
    if rest.is_empty() {
        return Err(ParseError::SyntaxError(
            "Command requires exactly 1 argument".into(),
        ));
    }
    let (key, trailing) = split_first_word(rest);
    validate_key_utf8(key)?;
    let trailing = trim(trailing);
    if !trailing.is_empty() {
        return Err(ParseError::SyntaxError(
            "Command requires exactly 1 argument".into(),
        ));
    }
    Ok(FrameResultBorrowed::Complete {
        consumed: command_end,
        command: constructor(key),
    })
}

fn parse_expire_borrowed<'a>(
    _original_input: &'a [u8],
    rest: &'a [u8],
    command_end: usize,
) -> Result<FrameResultBorrowed<'a>, ParseError> {
    let rest = trim(rest);
    if rest.is_empty() {
        return Err(ParseError::SyntaxError(
            "EXPIRE requires exactly 2 arguments: EXPIRE <key> <seconds>".into(),
        ));
    }
    let (key, seconds_part) = split_first_word(rest);
    validate_key_utf8(key)?;
    let seconds_part = trim(seconds_part);
    if seconds_part.is_empty() {
        return Err(ParseError::SyntaxError(
            "EXPIRE requires exactly 2 arguments: EXPIRE <key> <seconds>".into(),
        ));
    }
    let seconds = parse_u64_ascii(seconds_part).ok_or_else(|| {
        ParseError::SyntaxError("EXPIRE: seconds must be a positive integer".into())
    })?;
    let ttl = Duration::from_secs(seconds);
    if std::time::Instant::now().checked_add(ttl).is_none()
        || std::time::SystemTime::now().checked_add(ttl).is_none()
    {
        return Err(ParseError::SyntaxError("EXPIRE TTL is too large".into()));
    }
    Ok(FrameResultBorrowed::Complete {
        consumed: command_end,
        command: ParsedCommand::Expire { key, seconds },
    })
}

fn parse_mget_borrowed<'a>(
    _original_input: &'a [u8],
    rest: &'a [u8],
    command_end: usize,
) -> Result<FrameResultBorrowed<'a>, ParseError> {
    let rest = trim(rest);
    if rest.is_empty() {
        return Err(ParseError::SyntaxError(
            "MGET requires at least 1 key".into(),
        ));
    }
    // Collect all keys
    let mut keys = Vec::new();
    let mut remaining = rest;
    while !remaining.is_empty() {
        let (key, trailing) = split_first_word(remaining);
        if !key.is_empty() {
            validate_key_utf8(key)?;
            keys.push(key);
        }
        remaining = trim(trailing);
    }
    if keys.is_empty() {
        return Err(ParseError::SyntaxError(
            "MGET requires at least 1 key".into(),
        ));
    }
    Ok(FrameResultBorrowed::Complete {
        consumed: command_end,
        command: ParsedCommand::Mget { keys },
    })
}

fn parse_mset_borrowed<'a>(
    _original_input: &'a [u8],
    rest: &'a [u8],
    command_end: usize,
) -> Result<FrameResultBorrowed<'a>, ParseError> {
    let rest = trim(rest);
    if rest.is_empty() {
        return Err(ParseError::SyntaxError(
            "MSET requires at least 2 arguments: MSET <key> <value>".into(),
        ));
    }
    // Collect all key-value pairs
    let mut pairs = Vec::new();
    let mut remaining = rest;
    while !remaining.is_empty() {
        let (key, trailing) = split_first_word(remaining);
        if key.is_empty() {
            break;
        }
        validate_key_utf8(key)?;
        remaining = trim(trailing);
        if remaining.is_empty() {
            return Err(ParseError::SyntaxError(
                "MSET requires even number of arguments".into(),
            ));
        }
        let (value, trailing) = split_first_word(remaining);
        pairs.push((key, value));
        remaining = trim(trailing);
    }
    if pairs.is_empty() {
        return Err(ParseError::SyntaxError(
            "MSET requires at least 2 arguments: MSET <key> <value>".into(),
        ));
    }
    Ok(FrameResultBorrowed::Complete {
        consumed: command_end,
        command: ParsedCommand::Mset { pairs },
    })
}

#[inline(always)]
fn parse_u64_ascii(buf: &[u8]) -> Option<u64> {
    if buf.is_empty() {
        return None;
    }
    let mut n: u64 = 0;
    for &b in buf {
        if !b.is_ascii_digit() {
            return None;
        }
        n = n.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
    }
    Some(n)
}

fn validate_key_utf8(key: &[u8]) -> Result<(), ParseError> {
    std::str::from_utf8(key)
        .map(|_| ())
        .map_err(|_| ParseError::SyntaxError("keys must be valid UTF-8".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_lf_terminator_keeps_the_full_command() {
        match parse_inline_borrowed(b"PING\n").unwrap() {
            FrameResultBorrowed::Complete {
                consumed,
                command: ParsedCommand::Ping,
            } => {
                assert_eq!(consumed, 5);
            }
            result => panic!("expected a complete PING frame, got {result:?}"),
        }
    }

    #[test]
    fn set_ttl_matches_inline_protocol_options() {
        match parse_inline_borrowed(b"SET key value PX 25\r\n").unwrap() {
            FrameResultBorrowed::Complete {
                command: ParsedCommand::Set { ttl, .. },
                ..
            } => assert_eq!(ttl, Some(Duration::from_millis(25))),
            result => panic!("expected SET with TTL, got {result:?}"),
        }
    }

    #[test]
    fn ttl_overflow_is_a_parse_error() {
        assert!(matches!(
            parse_inline_borrowed(b"SET key value EX 18446744073709551616\r\n"),
            Err(ParseError::SyntaxError(_))
        ));
    }

    #[test]
    fn ttl_outside_instant_range_is_a_parse_error() {
        assert!(matches!(
            parse_inline_borrowed(b"SET key value EX 18446744073709551615\r\n"),
            Err(ParseError::SyntaxError(_))
        ));
    }

    #[test]
    fn invalid_utf8_key_is_rejected_before_dispatch() {
        assert!(matches!(
            parse_inline_borrowed(b"GET \xff\r\n"),
            Err(ParseError::SyntaxError(_))
        ));
    }
}
