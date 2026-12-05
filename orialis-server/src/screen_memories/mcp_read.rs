//! Read-only MCP view of the account's screen-capture text mirrors.
use super::{read, Row, SavedRecord};
use crate::AppState;
use base64::Engine;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::{QueryBuilder, Sqlite};

const MAX_TERMS: usize = 8;
const FULL_TEXT_CHARS: usize = 60_000;
const MAX_IMAGE_BYTES: u64 = 4 * 1024 * 1024;

pub(crate) const SEARCH_TOOL: &str = "search_screen_memories";
pub(crate) const GET_TOOL: &str = "get_screen_memory";

pub(crate) fn definitions() -> Vec<Value> {
    vec![
        json!({
            "name": SEARCH_TOOL,
            "title": "Search screen captures",
            "description": "Search the text Orialis extracted from the user's screenshots (OCR text, titles, summaries, notes, source app, URLs). Newest first. Every word in `query` must match. Use get_screen_memory for the full text of one result.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "query": {"type": "string", "description": "Space-separated words, all must appear; omit to list recent captures."},
                    "since": {"type": "string", "description": "Only captures at or after this RFC 3339 time."},
                    "until": {"type": "string", "description": "Only captures before this RFC 3339 time."},
                    "category": {"type": "string", "enum": ["ai", "other"]},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 50, "default": 20},
                    "offset": {"type": "integer", "minimum": 0, "default": 0}
                }
            },
            "annotations": {"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}
        }),
        json!({
            "name": GET_TOOL,
            "title": "Read one screen capture",
            "description": "Read one screen capture by id: full extracted text, summary, notes, URLs and metadata. Set includeImage to also receive the original screenshot.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "id": {"type": "string"},
                    "includeImage": {"type": "boolean", "default": false}
                },
                "required": ["id"]
            },
            "annotations": {"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}
        }),
    ]
}

pub(crate) fn handles(name: &str) -> bool {
    name == SEARCH_TOOL || name == GET_TOOL
}

fn error(message: impl Into<String>) -> Value {
    json!({"content":[{"type":"text","text":message.into()}],"isError":true})
}

fn utc_prefix(value: &str) -> Result<String, String> {
    let time = DateTime::parse_from_rfc3339(value)
        .map_err(|_| format!("`{value}` is not an RFC 3339 time"))?
        .with_timezone(&Utc);
    // Stored times are UTC with a variable fraction; a fraction-free prefix
    // without the zone letter compares correctly against all of them.
    Ok(time.format("%Y-%m-%dT%H:%M:%S").to_string())
}

fn snippet(text: &str, terms: &[String]) -> String {
    let chars: Vec<char> = text.chars().collect();
    let lower: Vec<char> = chars
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();
    let hit = terms.iter().find_map(|term| {
        let needle: Vec<char> = term.chars().collect();
        (!needle.is_empty())
            .then(|| lower.windows(needle.len()).position(|w| w == needle.as_slice()))
            .flatten()
    });
    let start = hit.map_or(0, |at| at.saturating_sub(120));
    let end = (start + 400).min(chars.len());
    chars[start..end].iter().collect()
}

fn summary(record: &SavedRecord, terms: &[String]) -> Value {
    let r = &record.record;
    json!({
        "id": r.id,
        "capturedAt": r.created_at,
        "title": r.title,
        "source": r.source_label,
        "category": r.category,
        "summary": r.summary.as_deref().map(|s| s.chars().take(500).collect::<String>()),
        "excerpt": snippet(&r.visible_text, terms),
        "urls": r.urls,
        "hasImage": r.image_sha256.is_some(),
    })
}

async fn search(state: &AppState, user: &str, args: &Value) -> Value {
    let text = |key: &str| args.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let terms: Vec<String> = text("query")
        .unwrap_or("")
        .split_whitespace()
        .take(MAX_TERMS)
        .map(str::to_lowercase)
        .collect();
    if terms.iter().any(|t| t.len() > 200) {
        return error("query words must be at most 200 bytes");
    }
    let limit = args.get("limit").and_then(Value::as_i64).unwrap_or(20).clamp(1, 50);
    let offset = args.get("offset").and_then(Value::as_i64).unwrap_or(0).max(0);
    let mut since = None;
    let mut until = None;
    for (key, slot) in [("since", &mut since), ("until", &mut until)] {
        if let Some(value) = text(key) {
            match utc_prefix(value) {
                Ok(prefix) => *slot = Some(prefix),
                Err(message) => return error(message),
            }
        }
    }
    let category = text("category");
    if category.is_some_and(|c| !matches!(c, "ai" | "other")) {
        return error("category must be ai or other");
    }

    let mut query: QueryBuilder<Sqlite> = QueryBuilder::new(
        "SELECT record_json,version,updated_at,deleted_at FROM screen_memories WHERE deleted_at IS NULL AND user_id=",
    );
    query.push_bind(user);
    if let Some(since) = &since {
        query.push(" AND created_at >= ").push_bind(since.clone());
    }
    if let Some(until) = &until {
        query.push(" AND created_at < ").push_bind(until.clone());
    }
    if let Some(category) = category {
        query.push(" AND json_extract(record_json,'$.category') = ").push_bind(category);
    }
    for term in &terms {
        query.push(" AND instr(lower(coalesce(json_extract(record_json,'$.title'),'') || ' ' || coalesce(json_extract(record_json,'$.summary'),'') || ' ' || coalesce(json_extract(record_json,'$.notes'),'') || ' ' || coalesce(json_extract(record_json,'$.visibleText'),'') || ' ' || coalesce(json_extract(record_json,'$.sharedText'),'') || ' ' || coalesce(json_extract(record_json,'$.sourceLabel'),'') || ' ' || coalesce(json_extract(record_json,'$.sourcePackage'),'') || ' ' || coalesce(json_extract(record_json,'$.videoSummary'),'') || ' ' || coalesce(json_extract(record_json,'$.sourceUrl'),'') || ' ' || coalesce(json_extract(record_json,'$.urls'),'')), ")
            .push_bind(term.clone())
            .push(")>0");
    }
    query.push(" ORDER BY created_at DESC, id DESC LIMIT ").push_bind(limit + 1);
    query.push(" OFFSET ").push_bind(offset);
    let rows = match query.build_query_as::<Row>().fetch_all(&state.pool).await {
        Ok(rows) => rows,
        Err(_) => return error("screen memory search failed"),
    };
    let mut records = Vec::new();
    for row in rows {
        match row.decode() {
            Ok(record) => records.push(record),
            Err(_) => return error("a stored screen memory is invalid"),
        }
    }
    let has_more = records.len() as i64 > limit;
    records.truncate(limit as usize);
    let items: Vec<Value> = records.iter().map(|r| summary(r, &terms)).collect();
    let payload = json!({
        "items": items,
        "hasMore": has_more,
        "nextOffset": has_more.then_some(offset + limit),
    });
    json!({
        "content": [{"type":"text","text": serde_json::to_string_pretty(&payload).unwrap_or_default()}],
        "structuredContent": payload,
        "isError": false
    })
}

async fn get(state: &AppState, user: &str, args: &Value) -> Value {
    let Some(id) = args.get("id").and_then(Value::as_str) else {
        return error("id is required");
    };
    if super::validate_id(id).is_err() {
        return error("invalid id");
    }
    let record = match read(&state.pool, user, id).await {
        Ok(record) if record.deleted_at.is_none() => record,
        _ => return error("screen memory not found"),
    };
    let r = &record.record;
    let total = r.visible_text.chars().count();
    let payload = json!({
        "id": r.id,
        "capturedAt": r.created_at,
        "title": r.title,
        "source": r.source_label,
        "sourcePackage": r.source_package,
        "sourceUrl": r.source_url,
        "category": r.category,
        "summary": r.summary,
        "notes": r.notes,
        "visibleText": r.visible_text.chars().take(FULL_TEXT_CHARS).collect::<String>(),
        "visibleTextTruncated": total > FULL_TEXT_CHARS,
        "sharedText": r.shared_text,
        "urls": r.urls,
        "videoSummary": r.video_summary,
        "version": record.version,
        "hasImage": r.image_sha256.is_some(),
    });
    let mut content = vec![json!({"type":"text","text": serde_json::to_string_pretty(&payload).unwrap_or_default()})];
    if args.get("includeImage").and_then(Value::as_bool) == Some(true) {
        match (&r.image_sha256, crate::memory_records::read_image(state, user, r.image_sha256.as_deref().unwrap_or("")).await) {
            (None, _) => content.push(json!({"type":"text","text":"This capture has no original image."})),
            (Some(_), Some((mime, bytes))) if (bytes.len() as u64) <= MAX_IMAGE_BYTES => content.push(json!({
                "type": "image",
                "data": base64::engine::general_purpose::STANDARD.encode(&bytes),
                "mimeType": mime,
            })),
            (Some(_), Some(_)) => content.push(json!({"type":"text","text":"The original image is larger than 4 MiB and was not attached."})),
            (Some(_), None) => content.push(json!({"type":"text","text":"The original image is unavailable."})),
        }
    }
    json!({"content": content, "structuredContent": payload, "isError": false})
}

pub(crate) async fn call(state: &AppState, user: &str, name: &str, args: &Value) -> Value {
    if name == SEARCH_TOOL {
        search(state, user, args).await
    } else {
        get(state, user, args).await
    }
}
