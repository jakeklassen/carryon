//! The little Carryon reads from inside a transcript. The format is internal
//! to Claude, so anything unexpected is skipped.

use std::io::BufRead;

use serde::{Deserialize, de::IgnoredAny};

use crate::{Result, error::Error, path::claude_folder};

/// As much of a prompt as is useful in a list.
const PROMPT_CHARS: usize = 120;

#[derive(Deserialize)]
struct Line {
    cwd: Option<String>,
}

/// The real path of the project whose sessions are in `folder`.
///
/// The folder name alone is ambiguous (`a-b` and `a/b` give the same one), and
/// a session that has moved between hosts mentions several paths, so this
/// looks for the one that `folder` was named after.
pub fn project_path(transcript: impl BufRead, folder: &str) -> Result<Option<String>> {
    for line in transcript.split(b'\n') {
        let line = line.map_err(Error::io(folder))?;
        let Ok(Line { cwd: Some(cwd) }) = serde_json::from_slice(&line) else {
            continue;
        };
        if claude_folder(&cwd).is_ok_and(|name| name == folder) {
            return Ok(Some(cwd));
        }
    }
    Ok(None)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Title {
    custom_title: Option<String>,
    ai_title: Option<String>,
}

/// The session's title, from the end of its transcript, where Claude repeats
/// it every turn. The user's own comes before Claude's.
pub fn title(end: &[u8]) -> Option<String> {
    let mut generated = None;
    for line in end.rsplit(|byte| *byte == b'\n') {
        let Ok(title) = serde_json::from_slice::<Title>(line) else {
            continue;
        };
        if title.custom_title.is_some() {
            return title.custom_title;
        }
        generated = generated.or(title.ai_title);
    }
    generated
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Branch {
    git_branch: String,
}

/// The Git branch the session was last on, from the end of its transcript.
/// `None` when it was on none.
pub fn branch(end: &[u8]) -> Option<String> {
    end.rsplit(|byte| *byte == b'\n')
        .find_map(|line| serde_json::from_slice::<Branch>(line).ok())
        .map(|line| line.git_branch)
        // What Claude writes when a commit is checked out instead.
        .filter(|branch| !branch.is_empty() && branch != "HEAD")
}

#[derive(Deserialize)]
struct Started {
    entrypoint: Option<String>,
}

/// Whether nobody opened this session: `claude -p` wrote all of these parts of
/// it. Claude notes how it was started beside each message. Anything else,
/// such as an editor, or no note at all, counts as opened by someone.
pub fn is_automated<'a>(parts: impl IntoIterator<Item = &'a [u8]>) -> bool {
    let mut automated = false;
    for line in parts
        .into_iter()
        .flat_map(|part| part.split(|byte| *byte == b'\n'))
    {
        let Ok(Started {
            entrypoint: Some(entrypoint),
        }) = serde_json::from_slice(line)
        else {
            continue;
        };
        if entrypoint != "sdk-cli" {
            return false;
        }
        automated = true;
    }
    automated
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Said {
    r#type: Option<String>,
    #[serde(default)]
    is_meta: bool,
    message: Option<Message>,
}

/// Whether nothing was said in this session, given all of its transcript: it
/// was opened, and perhaps a command such as /resume was used. What this
/// doesn't recognize counts as something.
pub fn is_empty(transcript: &[u8]) -> bool {
    transcript
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.trim_ascii().is_empty())
        .all(|line| {
            let Ok(said) = serde_json::from_slice::<Said>(line) else {
                return false;
            };
            match said.r#type.as_deref() {
                Some("assistant") => false,
                Some("user") => {
                    said.is_meta
                        || matches!(said.message, Some(Message { content: Content::Text(text) })
                            if ["<command-", "<local-command-"]
                                .iter()
                                .any(|note| text.trim_start().starts_with(note)))
                }
                _ => true,
            }
        })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Prompt {
    r#type: String,
    #[serde(default)]
    is_meta: bool,
    message: Message,
}

#[derive(Deserialize)]
struct Message {
    content: Content,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Blocks(Vec<Block>),
}

#[derive(Deserialize)]
struct Block {
    text: Option<String>,
}

/// The start of the first thing the user said, on one line. It stands in for
/// the title of a session without one, such as those from `claude -p`.
pub fn first_prompt(start: impl BufRead) -> Option<String> {
    start
        .split(b'\n')
        .map_while(std::result::Result::ok)
        .find_map(|line| {
            let prompt = serde_json::from_slice::<Prompt>(&line).ok()?;
            if prompt.r#type != "user" || prompt.is_meta {
                return None;
            }
            let text = match prompt.message.content {
                Content::Text(text) => text,
                Content::Blocks(blocks) => blocks.into_iter().find_map(|block| block.text)?,
            };
            // Claude's record of a command, such as `<command-name>/clear`.
            if text.trim_start().starts_with('<') {
                return None;
            }
            one_line(&text)
        })
}

/// The start of a prompt, on one line. `None` when there is nothing in it.
pub(crate) fn one_line(text: &str) -> Option<String> {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = words.chars().take(PROMPT_CHARS).collect();
    (!short.is_empty()).then_some(short)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    r#type: String,
    subtype: Option<String>,
    uuid: Option<IgnoredAny>,
    #[serde(default)]
    is_meta: bool,
    /// Only Codex has this.
    payload: Option<Payload>,
}

#[derive(Deserialize)]
struct Payload {
    r#type: Option<String>,
}

/// Whether a line is part of the conversation. Claude also adds lines just for
/// opening a session: costs, settings, the title again. Codex adds its
/// settings. Those alone aren't worth moving, or asking the user about. A line this doesn't recognize
/// counts as conversation.
pub(crate) fn is_conversation(line: &[u8]) -> bool {
    if line.is_empty() {
        return false;
    }
    let Ok(record) = serde_json::from_slice::<Record>(line) else {
        return true;
    };
    if let Some(payload) = record.payload {
        return record.r#type != "world_state"
            && payload.r#type.as_deref() != Some("thread_settings_applied");
    }
    // What is said is linked together by these.
    if record.uuid.is_none() {
        return false;
    }
    match &*record.r#type {
        // Claude's notes about a command such as /exit.
        "user" => !record.is_meta,
        // Comes with a message, or from a hook that runs on opening.
        "attachment" => false,
        "system" => record.subtype.as_deref() == Some("compact_boundary"),
        _ => true,
    }
}

#[derive(Deserialize)]
struct Timed {
    timestamp: String,
}

/// When something was last said, in seconds since 1970, given the end of a
/// transcript. A file's own date won't do: it changes when the file is copied.
pub(crate) fn last_said(end: &[u8]) -> Option<u64> {
    end.rsplit(|byte| *byte == b'\n')
        .filter(|line| is_conversation(line))
        .find_map(|line| seconds_at(&serde_json::from_slice::<Timed>(line).ok()?.timestamp))
}

/// Reads `2026-01-02T03:04:05.678Z`, which both programs write.
fn seconds_at(time: &str) -> Option<u64> {
    let (date, clock) = time.strip_suffix('Z')?.split_once('T')?;
    let numbers = |text: &str, between| {
        let parts = text.split(between).map(|part| part.parse::<u64>().ok());
        <[u64; 3]>::try_from(parts.collect::<Option<Vec<_>>>()?).ok()
    };
    let [year, month, day] = numbers(date, '-')?;
    let clock = clock.split_once('.').map_or(clock, |(whole, _)| whole);
    let [hour, minute, second] = numbers(clock, ':')?;
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Counted from March, so a leap day is the last of its year.
    let (year, month) = if month > 2 {
        (year, month - 3)
    } else {
        (year - 1, month + 9)
    };
    let days = year * 365 + year / 4 - year / 100 + year / 400 + (month * 153 + 2) / 5 + day - 1;
    // 719468 days from 1 March of year 0 to 1970.
    Some((days - 719_468) * 86400 + hour * 3600 + minute * 60 + second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_read() {
        assert_eq!(seconds_at("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(seconds_at("2000-02-29T00:00:00.5Z"), Some(951_782_400));
        assert_eq!(seconds_at("2026-12-29T17:10:06.603Z"), Some(1_798_564_206));
        for bad in ["", "2026-12-29", "2026-13-01T00:00:00Z", "2026-1T1:1:1Z"] {
            assert_eq!(seconds_at(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_what_was_said_has_a_time_that_counts() {
        let line = |kind: &str, day: u32| {
            format!(
                "{{\"type\":\"event_msg\",\"timestamp\":\"1970-01-{day:02}T00:00:00Z\",\
                 \"payload\":{{\"type\":\"{kind}\"}}}}\n"
            )
        };
        let end = "cut of\n".to_string()
            + &line("agent_message", 2)
            + &line("thread_settings_applied", 3);
        assert_eq!(last_said(end.as_bytes()), Some(86400));
        assert_eq!(last_said(b""), None);
    }

    #[test]
    fn a_session_someone_opened_is_not_automated() {
        let (print, opened) = (
            &br#"{"entrypoint":"sdk-cli"}"#[..],
            &br#"{"entrypoint":"cli"}"#[..],
        );
        assert!(is_automated([print, b"{\"type\":\"mode\"}\ncut of"]));
        assert!(!is_automated([print, opened]));
        assert!(!is_automated([opened, print]));
        assert!(!is_automated([&br#"{"entrypoint":"new"}"#[..]]));
        assert!(!is_automated([&b"{}"[..]]));
    }

    #[test]
    fn a_session_with_only_commands_is_empty() {
        let opened = r#"{"type":"mode"}
{"type":"user","isMeta":true,"message":{"content":"note"}}
{"type":"user","message":{"content":"<command-name>/resume</command-name>"}}
{"type":"system","subtype":"local_command","content":"cancelled"}
"#;
        assert!(is_empty(opened.as_bytes()));
        for line in [
            r#"{"type":"user","message":{"content":"list"}}"#,
            r#"{"type":"user","message":{"content":"<bash-input>ls</bash-input>"}}"#,
            r#"{"type":"user","message":{"content":[{"type":"image"}]}}"#,
            r#"{"type":"user","message":{"new":1}}"#,
            r#"{"type":"assistant","message":{"content":[]}}"#,
            r#"{"cut of"#,
        ] {
            assert!(!is_empty(format!("{opened}{line}").as_bytes()), "{line}");
        }
    }

    #[test]
    fn the_branch_is_the_last_one() {
        let on = |branch: &str| format!("{{\"gitBranch\":\"{branch}\"}}\n");
        let text = on("main") + &on("feat/x") + "{\"type\":\"mode\"}\n";
        assert_eq!(branch(text.as_bytes()).as_deref(), Some("feat/x"));
        assert_eq!(branch((on("main") + &on("HEAD")).as_bytes()), None);
        assert_eq!(branch(on("").as_bytes()), None);
        assert_eq!(branch(b"{}"), None);
    }

    #[test]
    fn the_first_prompt_is_what_the_user_said() {
        let text = r#"{"type":"user","isMeta":true,"message":{"content":"note"}}
{"type":"user","message":{"content":"<command-name>/clear</command-name>"}}
{"type":"user","message":{"content":[{"type":"tool_result","content":"x"}]}}
{"type":"assistant","message":{"content":[{"type":"text","text":"hi"}]}}
{"type":"user","message":{"content":[{"type":"text","text":"review\n  1871"}]}}
{"type":"user","message":{"content":"later"}}
"#;
        assert_eq!(
            first_prompt(text.as_bytes()).as_deref(),
            Some("review 1871")
        );
        assert_eq!(first_prompt(&b"{\"type\":\"mode\"}\n"[..]), None);
        let long = format!(
            r#"{{"type":"user","message":{{"content":"{}"}}}}"#,
            "é".repeat(500)
        );
        let prompt = first_prompt(long.as_bytes()).unwrap();
        assert_eq!(prompt.chars().count(), PROMPT_CHARS);
    }

    #[test]
    fn opening_a_session_is_not_conversation() {
        for line in [
            r#"{"type":"cost-state","totalCostUSD":0}"#,
            r#"{"type":"custom-title","customTitle":"x"}"#,
            r#"{"type":"system","subtype":"local_command","uuid":"1"}"#,
            r#"{"type":"user","isMeta":true,"uuid":"1"}"#,
            r#"{"type":"attachment","uuid":"1"}"#,
            r#"{"type":"event_msg","payload":{"type":"thread_settings_applied"}}"#,
            r#"{"type":"world_state","payload":{"full":false}}"#,
        ] {
            assert!(!is_conversation(line.as_bytes()), "{line}");
        }
        for line in [
            r#"{"type":"user","uuid":"1"}"#,
            r#"{"type":"assistant","uuid":"1"}"#,
            r#"{"type":"system","subtype":"compact_boundary","uuid":"1"}"#,
            r#"{"type":"something-new","uuid":"1"}"#,
            r#"{"type":"response_item","payload":{"type":"message"}}"#,
            r#"{"type":"compacted","payload":{}}"#,
            r#"{"unknown":1}"#,
            r#"{"cut of"#,
        ] {
            assert!(is_conversation(line.as_bytes()), "{line}");
        }
    }

    #[test]
    fn the_users_title_wins_and_then_the_latest() {
        let ai = "half a line\"}\n{\"aiTitle\":\"Old\"}\n{\"aiTitle\":\"New\"}\n{}\n";
        assert_eq!(title(ai.as_bytes()).unwrap(), "New");
        let custom = format!("{{\"customTitle\":\"Mine\"}}\n{ai}");
        assert_eq!(title(custom.as_bytes()).unwrap(), "Mine");
        assert_eq!(title(b"{}\n"), None);
    }

    #[test]
    fn finds_the_path_the_folder_was_named_after() {
        let text = concat!(
            "{\"type\":\"mode\"}\n",
            "not json\n",
            "{\"cwd\":\"D:\\\\code\\\\a-b\"}\n",
            "{\"cwd\":\"/home/you/code/a/b\"}\n",
        );
        let find = |folder| project_path(text.as_bytes(), folder).unwrap();
        assert_eq!(find("-home-you-code-a-b").unwrap(), "/home/you/code/a/b");
        assert_eq!(find("D--code-a-b").unwrap(), r"D:\code\a-b");
        assert_eq!(find("-elsewhere"), None);
    }
}
