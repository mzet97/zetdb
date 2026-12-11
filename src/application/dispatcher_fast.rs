use crate::application::dispatcher_borrowed::dispatch_borrowed_to_buffer;
use crate::domain::parsed_command::ParsedCommand;
use crate::domain::value::ValueEntry;
use crate::storage::dashmap_engine::DashMapEngine;
use crate::storage::engine::KvEngine;
use bytes::{Bytes, BytesMut};

fn write_invalid_key_error(buf: &mut BytesMut) {
    buf.extend_from_slice(b"-ERR key must be valid UTF-8\r\n");
}

/// Dispatch the common inline commands without bypassing storage semantics.
#[inline(always)]
pub fn dispatch_fast(engine: &DashMapEngine, cmd: ParsedCommand<'_>, buf: &mut BytesMut) {
    match cmd {
        ParsedCommand::Get { key } => {
            let Ok(key) = std::str::from_utf8(key) else {
                write_invalid_key_error(buf);
                return;
            };
            match engine.get(key) {
                Ok(Some(entry)) => {
                    buf.extend_from_slice(b"+");
                    buf.extend_from_slice(&entry.data);
                    buf.extend_from_slice(b"\r\n");
                }
                Ok(None) => buf.extend_from_slice(b"$-1\r\n"),
                Err(_) => buf.extend_from_slice(b"-ERR internal\r\n"),
            }
        }
        ParsedCommand::Set { key, value, ttl } => {
            let Ok(key) = std::str::from_utf8(key) else {
                write_invalid_key_error(buf);
                return;
            };
            let data = Bytes::copy_from_slice(value);
            let entry = match ttl {
                Some(ttl) => ValueEntry::with_ttl(data, ttl),
                None => ValueEntry::new(data),
            };
            match engine.set(key.to_owned(), entry) {
                Ok(()) => buf.extend_from_slice(b"+OK\r\n"),
                Err(_) => buf.extend_from_slice(b"-ERR out of memory\r\n"),
            }
        }
        command => {
            dispatch_borrowed_to_buffer(engine, command, buf, false);
        }
    }
}
