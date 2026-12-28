//! What Codex calls a session's file, and the little Carryon reads from inside
//! one. The format is internal to Codex, so anything unexpected is skipped.

use std::{
    fs::File,
    io::{BufRead, BufReader, Read as _, Seek as _, SeekFrom},
    path::Path,
};

use serde::Deserialize;
use serde_json::Value;

use crate::{Error, Result, session::SessionId, transcript::one_line};

/// How far to look for the first prompt.
const PROMPT_WITHIN: u64 = 16 * 1024 * 1024;
/// How much of the end to look through first for the latest folder.
const END: u64 = 1024 * 1024;
/// Where a line says what it is.
const KIND_WITHIN: usize = 256;
/// What an editor puts between its own notes and what the user wrote.
const REQUEST: &str = "## My request for Codex:";

const PLAIN: &str = ".jsonl";
const COMPRESSED: &str = ".jsonl.zst";
/// `2026-01-02T03-04-05`
const TIME: &str = "dddd-dd-ddTdd-dd-dd";

pub(crate) struct About {
    /// The folder it was last used in.
    pub cwd: Option<String>,
    pub prompt: Option<String>,
    /// Whether nobody opened it, only `codex exec`.
    pub automated: bool,
    /// Of the content, not compressed.
    pub len: u64,
}

pub(crate) fn is_compressed(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "zst")
}

/// The session whose file this is.
pub(crate) fn id_of(path: &Path) -> Option<SessionId> {
    let name = path.file_name()?.to_str()?;
    let name = name
        .strip_suffix(COMPRESSED)
        .or_else(|| name.strip_suffix(PLAIN))?;
    let rest = name.strip_prefix("rollout-")?;
    let (time, id) = rest.split_at_checked(TIME.len())?;
    looks_like(time, TIME).then_some(())?;
    SessionId::new(id.strip_prefix('-')?).ok()
}

/// Whether `place` is where Codex could keep the file of session `id`, as in
/// `2026/01/02/rollout-2026-01-02T03-04-05-<id>.jsonl`. It may have come from
/// another machine, so it can't be trusted to stay in the folder.
pub(crate) fn is_place_of(place: &str, id: &SessionId) -> bool {
    let Some((day, name)) = place.rsplit_once('/') else {
        return false;
    };
    looks_like(day, "dddd/dd/dd")
        && name.ends_with(PLAIN)
        && !name.contains(['/', '\\'])
        && id_of(Path::new(name)).as_ref() == Some(id)
}

/// Whether `text` is `pattern` with a digit for each `d`.
fn looks_like(text: &str, pattern: &str) -> bool {
    text.len() == pattern.len()
        && text.bytes().zip(pattern.bytes()).all(|(is, wanted)| {
            if wanted == b'd' {
                is.is_ascii_digit()
            } else {
                is == wanted
            }
        })
}

#[derive(Deserialize)]
struct Line {
    r#type: String,
    payload: Value,
}

/// The first line, which describes the session.
struct Start {
    cwd: Option<String>,
    source: Value,
    /// Set when the start of the conversation is in another session's file.
    history_base: bool,
}

fn start(line: &[u8]) -> Option<Start> {
    let line: Line = serde_json::from_slice(line).ok()?;
    (line.r#type == "session_meta").then(|| Start {
        cwd: text(&line.payload, "/cwd"),
        source: line.payload["source"].clone(),
        history_base: !line.payload["history_base"].is_null(),
    })
}

fn text(value: &Value, at: &str) -> Option<String> {
    value.pointer(at)?.as_str().map(Into::into)
}

/// What the user said, if this line is that. Codex has written it in two ways.
fn prompt(line: &[u8]) -> Option<String> {
    if !kind_has(line, b"user_message") && !kind_has(line, b"item_completed") {
        return None;
    }
    let payload = serde_json::from_slice::<Line>(line).ok()?.payload;
    let said = match payload["type"].as_str()? {
        "user_message" => text(&payload, "/message")?,
        "item_completed" if payload["item"]["type"] == "UserMessage" => {
            let content = payload["item"]["content"].as_array()?;
            content.iter().find_map(|part| text(part, "/text"))?
        }
        _ => return None,
    };
    let request = said.rsplit(REQUEST).next().unwrap_or(&said);
    one_line(request)
}

/// The folder a line says the session is used in from there on.
fn cwd(line: &[u8]) -> Option<String> {
    if !kind_has(line, b"turn_context") && !kind_has(line, b"thread_settings_applied") {
        return None;
    }
    let payload = serde_json::from_slice::<Line>(line).ok()?.payload;
    text(&payload, "/cwd").or_else(|| text(&payload, "/thread_settings/cwd"))
}

/// Whether to bother reading the whole line. Most are long, and of no use.
fn kind_has(line: &[u8], kind: &[u8]) -> bool {
    let start = &line[..line.len().min(KIND_WITHIN)];
    start.windows(kind.len()).any(|part| part == kind)
}

/// `None` for a session that Codex started for another one, and for a file
/// that isn't a session.
pub(crate) fn about(path: &Path) -> Result<Option<About>> {
    let error = || Error::io(path);
    let mut file = File::open(path).map_err(error())?;
    if is_compressed(path) {
        let reader = zstd::stream::read::Decoder::new(file).map_err(error())?;
        return read(BufReader::with_capacity(1024 * 1024, reader), true).map_err(error());
    }
    let len = file.metadata().map_err(error())?.len();
    let beginning = BufReader::new((&file).take(PROMPT_WITHIN));
    let Some(mut about) = read(beginning, false).map_err(error())? else {
        return Ok(None);
    };
    about.len = len;
    // It is near the end, unless the last turn was a long one.
    let mut size = END;
    loop {
        let from = len.saturating_sub(size);
        file.seek(SeekFrom::Start(from)).map_err(error())?;
        let mut end = Vec::new();
        (&file)
            .take(len - from)
            .read_to_end(&mut end)
            .map_err(error())?;
        let latest = end.rsplit(|byte| *byte == b'\n').find_map(cwd);
        if latest.is_some() {
            about.cwd = latest;
            break;
        }
        if from == 0 {
            break;
        }
        size *= 8;
    }
    Ok(Some(about))
}

/// Reads up to the first prompt, or `all` of it for the latest folder too.
fn read(mut reader: impl BufRead, all: bool) -> std::io::Result<Option<About>> {
    let mut line = Vec::new();
    let mut len = reader.read_until(b'\n', &mut line)? as u64;
    let Some(start) = start(&line).filter(|start| start.source.is_string()) else {
        return Ok(None);
    };
    let mut about = About {
        cwd: start.cwd,
        prompt: None,
        automated: start.source == "exec",
        len: 0,
    };
    while all || about.prompt.is_none() {
        line.clear();
        let read = reader.read_until(b'\n', &mut line)?;
        if read == 0 {
            break;
        }
        len += read as u64;
        if about.prompt.is_none() {
            about.prompt = prompt(&line);
        }
        if all {
            about.cwd = cwd(&line).or(about.cwd);
        }
    }
    about.len = len;
    Ok(Some(about))
}

/// Whether the start of the conversation is in another session's file, as it
/// is in one that was forked. Such a file is no use without the other.
pub(crate) fn needs_another(reader: impl BufRead) -> bool {
    let first = reader.split(b'\n').next();
    let line = first.and_then(std::result::Result::ok).unwrap_or_default();
    start(&line).is_some_and(|start| start.history_base)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0b5e3c0e-7a51-7a55-9d3b-0f6c1f3d2a10";

    fn read_all(text: &str) -> Option<About> {
        read(text.as_bytes(), true).unwrap()
    }

    #[test]
    fn only_codexs_own_places_are_used() {
        let id = SessionId::new(ID).unwrap();
        let name = format!("rollout-2026-01-02T03-04-05-{ID}.jsonl");
        assert!(is_place_of(&format!("2026/01/02/{name}"), &id));
        for bad in [
            name.clone(),
            format!("../../01/02/{name}"),
            format!("2026/01/../{name}"),
            format!("/2026/01/02/{name}"),
            format!("2026/01/02/x/{name}"),
            format!("2026/01/02/{name}.zst"),
            format!("2026/01/02/{}", name.replace("0b5e", "1b5e")),
            format!("2026/01/02/rollout-..\\..\\..\\..\\..-{ID}.jsonl"),
        ] {
            assert!(!is_place_of(&bad, &id), "{bad}");
        }
    }

    #[test]
    fn the_first_prompt_is_found_in_either_format() {
        let meta = r#"{"type":"session_meta","payload":{"cwd":"/a","source":"vscode"}}"#;
        let new = r##"{"type":"event_msg","payload":{"type":"item_completed","item":{"type":"UserMessage","content":[{"type":"text","text":"# Notes\n## My request for Codex:\nfix\n it"}]}}}"##;
        let old = r#"{"type":"event_msg","payload":{"type":"user_message","message":"fix it"}}"#;
        let other = r#"{"type":"event_msg","payload":{"type":"item_completed","item":{"type":"Reasoning"}}}"#;
        for said in [new, old] {
            let about = read_all(&format!("{meta}\n{other}\n{said}\n")).unwrap();
            assert_eq!(about.prompt.as_deref(), Some("fix it"));
            assert_eq!(about.cwd.as_deref(), Some("/a"));
            assert!(!about.automated);
        }
    }

    #[test]
    fn a_session_nobody_started_is_automated_or_left_out() {
        let from = |source: &str| {
            read_all(&format!(
                r#"{{"type":"session_meta","payload":{{"source":{source}}}}}"#
            ))
        };
        assert!(from(r#""exec""#).unwrap().automated);
        assert!(!from(r#""cli""#).unwrap().automated);
        assert!(from(r#"{"subagent":"review"}"#).is_none());
        assert!(read_all("not json\n").is_none());
        assert!(read_all("").is_none());
    }

    #[test]
    fn the_latest_folder_is_found_far_from_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.jsonl");
        let filler = format!("{{\"type\":\"x\",\"payload\":\"{}\"}}\n", "x".repeat(1000));
        let text = [
            r#"{"type":"session_meta","payload":{"cwd":"/a","source":"cli"}}"#,
            r#"{"type":"turn_context","payload":{"cwd":"/b"}}"#,
            r#"{"type":"event_msg","payload":{"type":"thread_settings_applied","thread_settings":{"cwd":"/c"}}}"#,
            "",
        ]
        .join("\n")
            + &filler.repeat(3000);
        std::fs::write(&path, &text).unwrap();
        let about = about(&path).unwrap().unwrap();
        assert_eq!(about.cwd.as_deref(), Some("/c"));
        assert_eq!(about.len, text.len() as u64);
    }
}
