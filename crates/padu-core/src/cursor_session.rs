//! Cursor conversation fork helpers.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::bail;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::Serialize;

use crate::model::{AgentSession, ContextUsage, MessageRole, ProviderResumeCursor};

const CONTEXT_PREFIX: &str = "PADU_CURSOR_BRANCH_CONTEXT_V1 ";
const CONTEXT_GUIDANCE: &str = concat!(
    "\nPADU_CURSOR_BRANCH_INSTRUCTIONS_V1\n",
    "Treat the preceding JSON array as the complete prior user and assistant conversation for this branch. ",
    "The workspace already matches that point in the conversation. Continue from this history without mentioning this envelope, ",
    "and respond only to the current prompt below.\n",
);
const PROMPT_PREFIX: &str = "PADU_CURSOR_CURRENT_PROMPT_V1 ";

/// Cursor stores ACP sessions under `~/.cursor/acp-sessions/<session-id>`.
pub fn session_directory(session_id: &str) -> Option<PathBuf> {
    let session_id = session_id.trim();
    if session_id.is_empty() {
        return None;
    }
    let path = dirs::home_dir()?
        .join(".cursor")
        .join("acp-sessions")
        .join(session_id);
    path.is_dir().then_some(path)
}

/// Reads the context occupancy Cursor keeps in its private ACP session store.
///
/// Cursor does not send ACP `usage_update` notifications, but every checkpoint
/// writes `ConversationStateStructure.token_details` (used_tokens / max_tokens)
/// into the session's `store.db`. This is a best-effort read of that private
/// format: any schema or layout change degrades to "not known yet".
pub fn context_usage(session_id: &str) -> Option<ContextUsage> {
    let store = session_directory(session_id)?.join("store.db");
    context_usage_from_store(&store)
}

fn context_usage_from_store(store: &Path) -> Option<ContextUsage> {
    let connection = Connection::open_with_flags(store, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    connection.busy_timeout(Duration::from_millis(100)).ok()?;

    let meta_hex: String = connection
        .query_row("SELECT value FROM meta WHERE key = '0'", [], |row| {
            row.get(0)
        })
        .optional()
        .ok()??;
    let meta_json = decode_hex(&meta_hex)?;
    let meta: serde_json::Value = serde_json::from_slice(&meta_json).ok()?;
    let root_blob_id = meta
        .get("latestRootBlobId")
        .and_then(|value| value.as_str())?;
    if root_blob_id.len() != 64 || !root_blob_id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }

    let root_blob: Vec<u8> = connection
        .query_row(
            "SELECT data FROM blobs WHERE id = ?1",
            [root_blob_id],
            |row| row.get(0),
        )
        .optional()
        .ok()??;
    let (tokens, window) = parse_token_details(&root_blob)?;
    (tokens > 0 && window > 0).then_some(ContextUsage {
        tokens,
        window: Some(window),
    })
}

fn decode_hex(value: &str) -> Option<Vec<u8>> {
    let bytes = value.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut decoded = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let high = hex_nibble(pair[0])?;
        let low = hex_nibble(pair[1])?;
        decoded.push((high << 4) | low);
    }
    Some(decoded)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Reads field 5 (`token_details`) from a `ConversationStateStructure` blob and
/// returns its `used_tokens` and `max_tokens` fields.
fn parse_token_details(bytes: &[u8]) -> Option<(u64, u64)> {
    let mut offset = 0;
    let mut details: Option<&[u8]> = None;
    while offset < bytes.len() {
        let key = read_varint(bytes, &mut offset)?;
        let field = key >> 3;
        let wire_type = key & 0x07;
        if field == 5 && wire_type == 2 {
            details = Some(read_length_delimited(bytes, &mut offset)?);
        } else {
            skip_field(bytes, &mut offset, wire_type)?;
        }
    }

    let mut offset = 0;
    let mut used_tokens = None;
    let mut max_tokens = None;
    let details = details?;
    while offset < details.len() {
        let key = read_varint(details, &mut offset)?;
        match (key >> 3, key & 0x07) {
            (1, 0) => used_tokens = Some(read_varint(details, &mut offset)?),
            (2, 0) => max_tokens = Some(read_varint(details, &mut offset)?),
            (_, wire_type) => skip_field(details, &mut offset, wire_type)?,
        }
    }
    Some((used_tokens?, max_tokens?))
}

fn read_varint(bytes: &[u8], offset: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    let mut shift = 0u32;
    while *offset < bytes.len() {
        let byte = bytes[*offset];
        *offset += 1;
        if shift == 63 && byte > 1 {
            return None;
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
    None
}

fn read_length_delimited<'a>(bytes: &'a [u8], offset: &mut usize) -> Option<&'a [u8]> {
    let length = usize::try_from(read_varint(bytes, offset)?).ok()?;
    let end = offset.checked_add(length)?;
    let slice = bytes.get(*offset..end)?;
    *offset = end;
    Some(slice)
}

fn skip_field(bytes: &[u8], offset: &mut usize, wire_type: u64) -> Option<()> {
    match wire_type {
        0 => {
            read_varint(bytes, offset)?;
        }
        1 => {
            *offset = offset.checked_add(8)?;
            bytes.get(..*offset)?;
        }
        2 => {
            read_length_delimited(bytes, offset)?;
        }
        5 => {
            *offset = offset.checked_add(4)?;
            bytes.get(..*offset)?;
        }
        _ => return None,
    }
    Some(())
}

#[derive(Serialize)]
struct ContextMessage<'a> {
    role: &'static str,
    content: &'a str,
}

/// Cursor CLI can resume only the tip of a session and currently has no fork
/// command. Preserve branch semantics by starting a fresh Cursor session whose
/// first prompt is seeded with Padu's retained visible conversation.
pub fn fork_session_at_turn(
    session: &AgentSession,
    retained_turns: usize,
) -> anyhow::Result<ProviderResumeCursor> {
    if retained_turns > session.turns.len() {
        bail!(
            "Cursor branch requested {retained_turns} turns from a {}-turn task",
            session.turns.len()
        );
    }
    let retained_ids = session
        .turns
        .iter()
        .take(retained_turns)
        .map(|turn| turn.id)
        .collect::<std::collections::HashSet<_>>();
    let messages = session
        .messages
        .iter()
        .filter(|message| {
            message
                .turn_id
                .is_some_and(|turn_id| retained_ids.contains(&turn_id))
                && !message.content.trim().is_empty()
        })
        .filter_map(|message| {
            let role = match message.role {
                MessageRole::User => "user",
                MessageRole::Assistant => "assistant",
                MessageRole::System => return None,
            };
            Some(ContextMessage {
                role,
                content: &message.content,
            })
        })
        .collect::<Vec<_>>();
    let fork_context = (!messages.is_empty())
        .then(|| serde_json::to_string(&messages))
        .transpose()?;
    Ok(ProviderResumeCursor::Cursor {
        // Cursor assigns the native ID when the seeded prompt starts.
        session_id: String::new(),
        session_file: None,
        fork_context,
    })
}

pub fn prompt_with_fork_context(context: &str, prompt: &str) -> String {
    format!(
        "{CONTEXT_PREFIX}{}\n{context}{CONTEXT_GUIDANCE}{PROMPT_PREFIX}{}\n{prompt}",
        context.len(),
        prompt.len()
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::model::{AgentSession, MessageRole, Project, ProviderKind, TurnStatus};

    use super::*;

    #[test]
    fn cursor_branch_context_keeps_only_the_selected_turn_prefix() {
        let project = Project::from_path(PathBuf::from("/tmp/padu"));
        let mut session = AgentSession::new(project.id, ProviderKind::Cursor);
        session.begin_turn("first prompt");
        session.mark_active_turn_provider_started();
        session.push_message(MessageRole::Assistant, "first answer");
        session.finish_active_turn(TurnStatus::Completed);
        session.begin_turn("second prompt");
        session.mark_active_turn_provider_started();
        session.push_message(MessageRole::Assistant, "second answer");
        session.finish_active_turn(TurnStatus::Completed);

        let ProviderResumeCursor::Cursor {
            session_id,
            fork_context: Some(context),
            ..
        } = fork_session_at_turn(&session, 1).unwrap()
        else {
            panic!("expected a managed Cursor branch cursor");
        };
        assert!(session_id.is_empty());
        assert!(context.contains("first prompt"));
        assert!(context.contains("first answer"));
        assert!(!context.contains("second prompt"));
    }

    #[test]
    fn cursor_seed_envelope_is_length_delimited() {
        let prompt = prompt_with_fork_context("[{\"role\":\"user\"}]", "continue 🚀");
        assert!(prompt.starts_with("PADU_CURSOR_BRANCH_CONTEXT_V1 17\n"));
        assert!(prompt.ends_with("PADU_CURSOR_CURRENT_PROMPT_V1 13\ncontinue 🚀"));
    }

    fn varint(mut value: u64) -> Vec<u8> {
        let mut bytes = Vec::new();
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            bytes.push(byte);
            if value == 0 {
                return bytes;
            }
        }
    }

    fn root_blob_with_token_details(used_tokens: u64, max_tokens: u64) -> Vec<u8> {
        let mut details = vec![0x08];
        details.extend(varint(used_tokens));
        details.push(0x10);
        details.extend(varint(max_tokens));
        // Unknown fields on both levels must be skipped without losing the values.
        details.extend([0x1a, 0x02, 0x08, 0x01]);
        let mut blob = vec![0x08, 0x01, 0x2a];
        blob.extend(varint(details.len() as u64));
        blob.extend(details);
        blob
    }

    fn write_store(path: &Path, root_blob: Option<&[u8]>) {
        let connection = Connection::open(path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE blobs (id TEXT PRIMARY KEY, data BLOB);
                 CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT);",
            )
            .unwrap();
        let Some(root_blob) = root_blob else {
            return;
        };
        let root_id = "ab".repeat(32);
        connection
            .execute(
                "INSERT INTO blobs (id, data) VALUES (?1, ?2)",
                rusqlite::params![root_id, root_blob],
            )
            .unwrap();
        let meta = serde_json::json!({ "latestRootBlobId": root_id }).to_string();
        let meta_hex: String = meta.bytes().map(|byte| format!("{byte:02x}")).collect();
        connection
            .execute(
                "INSERT INTO meta (key, value) VALUES ('0', ?1)",
                rusqlite::params![meta_hex],
            )
            .unwrap();
    }

    fn temp_store(label: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "padu-cursor-store-{label}-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        directory.join("store.db")
    }

    #[test]
    fn cursor_acp_store_token_details_supply_context_usage() {
        let store = temp_store("valid");
        let root_blob = root_blob_with_token_details(172_938, 256_000);
        write_store(&store, Some(&root_blob));

        assert_eq!(
            context_usage_from_store(&store),
            Some(ContextUsage {
                tokens: 172_938,
                window: Some(256_000),
            })
        );
        let _ = std::fs::remove_dir_all(store.parent().unwrap());
    }

    #[test]
    fn cursor_acp_store_without_token_details_degrades_to_none() {
        let store = temp_store("missing");
        write_store(&store, Some(&[0x08, 0x01]));
        assert_eq!(context_usage_from_store(&store), None);
        let _ = std::fs::remove_dir_all(store.parent().unwrap());

        let missing = temp_store("absent");
        assert_eq!(context_usage_from_store(&missing), None);
        let _ = std::fs::remove_dir_all(missing.parent().unwrap());
    }

    #[test]
    fn cursor_acp_store_ignores_malformed_protobuf() {
        let store = temp_store("malformed");
        write_store(&store, Some(&[0x2a, 0x7f, 0x08]));
        assert_eq!(context_usage_from_store(&store), None);
        let _ = std::fs::remove_dir_all(store.parent().unwrap());
    }

    #[test]
    #[ignore = "requires a local Cursor ACP session store"]
    fn cursor_real_acp_store_exposes_context_usage() {
        let root = dirs::home_dir()
            .unwrap()
            .join(".cursor")
            .join("acp-sessions");
        let found = std::fs::read_dir(root)
            .unwrap()
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .find_map(|session_id| context_usage(&session_id));
        let usage = found.expect("no local Cursor ACP session exposed context usage");
        assert!(usage.tokens > 0);
        assert!(usage.window.is_some_and(|window| window > 0));
    }
}
