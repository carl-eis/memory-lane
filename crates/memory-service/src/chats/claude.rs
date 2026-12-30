//! Claude Code as a chat's agent: `claude -p` with stream JSON both ways. It asks for
//! permission, and asks its questions, with `control_request` lines on the same stream.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::Command;

use memory_core::chats::{Choice, Permit, input_summary, one_line, questions_of};
use serde_json::{Value, json};

use super::agent::{Agent, CHAT_VARIABLE, Cost, Letter, Pen, Said, Start, Verdict, server};
use crate::extract::SERVER;

/// The tool it asks its questions with.
const QUESTIONS: &str = "AskUserQuestion";
/// The tool that shows a plan and asks to leave plan mode.
const PLAN: &str = "ExitPlanMode";

fn mode(permit: Permit) -> &'static str {
    match permit {
        // Said, so that a mode in the user's settings does not take its place.
        Permit::Ask => "manual",
        Permit::Edits => "acceptEdits",
        Permit::Auto => "auto",
        Permit::Plan => "plan",
    }
}

/// The `--mcp-config` of a chat.
pub fn config(mlane: &Path, start: &Start) -> Value {
    let (words, environment) = server(mlane, start);
    json!({"mcpServers": {SERVER: {
        "command": words[0], "args": words[1..], "env": environment,
    }}})
}

pub fn command(program: &Path, config: Option<&Path>, start: &Start) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir(&start.folder)
        .arg("-p")
        .args(["--input-format", "stream-json"])
        .args(["--output-format", "stream-json"])
        .args(["--verbose", "--include-partial-messages"])
        // Permissions are asked on the stream.
        .args(["--permission-prompt-tool", "stdio"])
        .args(["--permission-mode", mode(start.choice.mode)])
        .env(CHAT_VARIABLE, start.chat.to_string())
        // Set when the daemon was started by an agent itself.
        .env_remove("CLAUDECODE");
    if let Some(config) = config {
        command.arg("--mcp-config").arg(config);
    }
    if let Some(session) = &start.resume {
        command.args(["--resume", session]);
    }
    for (flag, value) in [
        ("--model", start.choice.model.trim()),
        ("--effort", start.choice.effort.trim()),
    ] {
        if !value.is_empty() {
            command.args([flag, value]);
        }
    }
    command
}

pub struct Claude {
    pen: Pen,
    choice: Choice,
    /// What it asked, with the call's input: an answer gives that back.
    asked: HashMap<String, Value>,
    /// The tool calls that may write a file, and the shell's.
    writing: HashMap<String, (String, String)>,
    shell: HashSet<String>,
    /// The user ended the turn: its error is no news.
    stopped: bool,
    asks: u64,
}

impl Claude {
    pub fn new(pen: Pen, choice: &Choice) -> Self {
        let mut claude = Self {
            pen,
            choice: choice.clone(),
            asked: HashMap::new(),
            writing: HashMap::new(),
            shell: HashSet::new(),
            stopped: false,
            asks: 0,
        };
        claude.ask_window();
        claude
    }

    fn write(&self, line: &Value) {
        let _ = self.pen.send(line.to_string());
    }

    fn control(&mut self, request: &Value) {
        self.asks += 1;
        self.write(&json!({"type": "control_request",
            "request_id": format!("memory-lane-{}", self.asks), "request": request}));
    }

    /// Ask how large the context is: it knows the model, the account and its settings.
    fn ask_window(&mut self) {
        self.control(&json!({"subtype": "get_context_usage"}));
    }

    fn block(&mut self, block: &Value, nested: bool, said: &mut Vec<Said>) {
        match block["type"].as_str() {
            // The words of a subagent are for the agent, not for the user.
            Some("text") if !nested => {
                let text = block["text"].as_str().unwrap_or("").trim();
                if !text.is_empty() {
                    said.push(Said::Text(text.into()));
                }
            }
            Some("tool_use") => {
                let id = block["id"].as_str().unwrap_or("").to_string();
                let name = block["name"].as_str().unwrap_or("tool").to_string();
                let input = &block["input"];
                let file = input["file_path"]
                    .as_str()
                    .or_else(|| input["notebook_path"].as_str());
                if matches!(
                    name.as_str(),
                    "Write" | "Edit" | "MultiEdit" | "NotebookEdit"
                ) && let Some(file) = file
                {
                    self.writing.insert(id.clone(), (file.into(), name.clone()));
                }
                if matches!(name.as_str(), "Bash" | "PowerShell") {
                    self.shell.insert(id.clone());
                }
                // Those are shown as cards of their own.
                if !matches!(name.as_str(), QUESTIONS | PLAN) {
                    let detail = input_summary(input);
                    said.push(Said::Tool { id, name, detail });
                }
            }
            _ => {}
        }
    }

    fn asks(&mut self, event: &Value, said: &mut Vec<Said>) {
        let request = &event["request"];
        let id = event["request_id"].as_str().unwrap_or("").to_string();
        if request["subtype"] != "can_use_tool" {
            // Something this version of Memory Lane does not know: an answer, so that it
            // does not wait for ever.
            self.write(&json!({"type": "control_response", "response": {
                "subtype": "error", "request_id": id, "error": "not supported"}}));
            return;
        }
        let tool = request["tool_name"].as_str().unwrap_or("tool").to_string();
        let input = request["input"].clone();
        let questions = if tool == QUESTIONS {
            questions_of(&input)
        } else {
            Vec::new()
        };
        said.push(if !questions.is_empty() {
            Said::Questions {
                ask: id.clone(),
                questions,
            }
        } else {
            let plan = (tool == PLAN).then(|| input["plan"].as_str()).flatten();
            let detail = match (plan, input["command"].as_str()) {
                (Some(plan), _) => plan.trim().to_string(),
                // A command whole, however long: that is what is allowed.
                (None, Some(command)) => command.trim().to_string(),
                (None, None) => input_summary(&input),
            };
            Said::Ask {
                ask: id.clone(),
                detail,
                plan: plan.is_some(),
                edits: matches!(
                    tool.as_str(),
                    "Write" | "Edit" | "MultiEdit" | "NotebookEdit"
                ),
                tool,
            }
        });
        self.asked.insert(id, input);
    }
}

impl Agent for Claude {
    fn restart_for(&self, choice: &Choice) -> bool {
        // It takes them on its command line.
        *choice != self.choice
    }

    fn steers(&self) -> bool {
        true
    }

    fn send(&mut self, letter: Letter, _choice: &Choice) {
        self.stopped = false;
        let mut content: Vec<Value> = letter
            .images
            .into_iter()
            .map(|(kind, data)| {
                json!({"type": "image",
                    "source": {"type": "base64", "media_type": kind, "data": data}})
            })
            .collect();
        if !letter.text.is_empty() {
            content.push(json!({"type": "text", "text": letter.text}));
        }
        self.write(&json!({"type": "user", "message": {"role": "user", "content": content}}));
    }

    fn answer(&mut self, ask: &str, verdict: Verdict) {
        let Some(mut input) = self.asked.remove(ask) else {
            return;
        };
        let response = match verdict {
            Verdict::Deny(why) => json!({"behavior": "deny", "message": why}),
            Verdict::Allow => json!({"behavior": "allow", "updatedInput": input}),
            Verdict::Answers(replies) => {
                let answers: serde_json::Map<String, Value> = questions_of(&input)
                    .into_iter()
                    .zip(replies)
                    .map(|(question, reply)| (question.text, reply.text().into()))
                    .collect();
                input["answers"] = answers.into();
                json!({"behavior": "allow", "updatedInput": input})
            }
        };
        self.write(&json!({"type": "control_response", "response": {
            "subtype": "success", "request_id": ask, "response": response}}));
    }

    fn interrupt(&mut self) {
        self.stopped = true;
        self.control(&json!({"subtype": "interrupt"}));
    }

    fn hear(&mut self, line: &str) -> Vec<Said> {
        let mut said = Vec::new();
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            return said;
        };
        let nested = !event["parent_tool_use_id"].is_null();
        let content = || event["message"]["content"].as_array().into_iter().flatten();
        let usage = |tokens, window, cost| Said::Usage {
            tokens,
            window,
            cost,
        };
        match event["type"].as_str().unwrap_or("") {
            "system" => match event["subtype"].as_str().unwrap_or("") {
                "init" => said.push(Said::Session {
                    id: event["session_id"].as_str().map(str::to_string),
                    model: event["model"].as_str().map(str::to_string),
                }),
                "background_tasks_changed" => {
                    said.push(Said::Jobs(event["tasks"].as_array().map_or(0, Vec::len)));
                }
                _ => {}
            },
            "stream_event" if !nested => {
                let event = &event["event"];
                if event["type"] == "content_block_delta"
                    && let Some(text) = event["delta"]["text"].as_str()
                {
                    said.push(Said::More(text.into()));
                }
            }
            "assistant" => {
                if !nested {
                    // It also begins a turn by itself, when something in the background ends.
                    said.push(Said::Working);
                    let used = &event["message"]["usage"];
                    let tokens: u64 = [
                        "input_tokens",
                        "cache_read_input_tokens",
                        "cache_creation_input_tokens",
                    ]
                    .iter()
                    .filter_map(|key| used[*key].as_u64())
                    .sum();
                    if tokens > 0 {
                        said.push(usage(Some(tokens), None, None));
                    }
                }
                for block in content() {
                    self.block(block, nested, &mut said);
                }
            }
            "user" => {
                for block in content().filter(|b| b["type"] == "tool_result") {
                    let id = block["tool_use_id"].as_str().unwrap_or("").to_string();
                    let ok = !block["is_error"].as_bool().unwrap_or(false);
                    let wrote = self.writing.remove(&id).filter(|_| ok);
                    said.push(Said::ToolDone {
                        ok,
                        wrote: wrote.into_iter().collect(),
                        ran: self.shell.remove(&id),
                        id,
                    });
                }
            }
            "control_request" => self.asks(&event, &mut said),
            "control_cancel_request" => {
                let ask = event["request_id"].as_str().unwrap_or("").to_string();
                self.asked.remove(&ask);
                said.push(Said::Withdrawn { ask });
            }
            "control_response" => {
                let answer = &event["response"]["response"];
                let window = answer["maxTokens"]
                    .as_u64()
                    .or_else(|| answer["rawMaxTokens"].as_u64());
                if window.is_some() {
                    said.push(usage(answer["totalTokens"].as_u64(), window, None));
                }
            }
            "result" => {
                if let Some(cost) = event["total_cost_usd"].as_f64() {
                    said.push(usage(None, None, Some(Cost::Process(cost))));
                }
                self.writing.clear();
                self.shell.clear();
                let subtype = event["subtype"].as_str().unwrap_or("");
                let failed =
                    event["is_error"].as_bool().unwrap_or(false) || subtype.starts_with("error");
                let error = (failed && !std::mem::take(&mut self.stopped)).then(|| {
                    let why = event["result"]
                        .as_str()
                        .or_else(|| event["errors"][0].as_str())
                        .unwrap_or("Claude Code reported an error.");
                    one_line(why, 400)
                });
                said.push(Said::Over { error });
                // It can change with the turn: another model, a setting.
                self.ask_window();
            }
            _ => {}
        }
        said
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use memory_core::chats::Reply;
    use std::sync::mpsc::{Receiver, channel};

    fn claude() -> (Claude, Receiver<String>) {
        let (pen, ink) = channel();
        (Claude::new(pen, &Choice::default()), ink)
    }

    fn written(ink: &Receiver<String>) -> Vec<Value> {
        ink.try_iter()
            .map(|line| serde_json::from_str(&line).unwrap())
            .collect()
    }

    #[test]
    fn the_command_says_the_mode_and_goes_on_with_the_session() {
        let start = Start {
            chat: 7,
            folder: ".".into(),
            own: ".".into(),
            db: "memory.db".into(),
            resume: Some("abc".into()),
            choice: Choice {
                model: "opus".into(),
                effort: String::new(),
                mode: Permit::Ask,
            },
        };
        let command = command(Path::new("claude"), Some(Path::new("mcp.json")), &start);
        let line = format!("{command:?}");
        for part in [
            r#""--permission-mode" "manual""#,
            r#""--permission-prompt-tool" "stdio""#,
            r#""--resume" "abc""#,
            r#""--model" "opus""#,
            r#""--mcp-config" "mcp.json""#,
        ] {
            assert!(line.contains(part), "{part} in {line}");
        }
        assert!(!line.contains("--effort"));
        let config = config(Path::new("mlane"), &start);
        assert_eq!(config["mcpServers"]["memory-lane"]["args"][2], "mcp");
    }

    /// Lines as Claude Code 2.1.358 wrote them, shortened.
    #[test]
    fn a_turn_becomes_what_was_said() {
        let (mut claude, ink) = claude();
        let mut hear = |line: Value| claude.hear(&line.to_string());
        assert_eq!(
            hear(json!({"type": "system", "subtype": "init", "session_id": "s", "model": "m"})),
            [Said::Session {
                id: Some("s".into()),
                model: Some("m".into())
            }]
        );
        assert_eq!(
            hear(
                json!({"type": "stream_event", "parent_tool_use_id": null, "event":
                {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "Do"}}})
            ),
            [Said::More("Do".into())]
        );
        let said = hear(
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {
            "usage": {"input_tokens": 2, "cache_read_input_tokens": 100},
            "content": [{"type": "text", "text": "Done."},
                {"type": "tool_use", "id": "w", "name": "Write",
                 "input": {"file_path": "/p/a.txt", "content": "hi"}}]}}),
        );
        assert_eq!(said[0], Said::Working);
        assert_eq!(said[2], Said::Text("Done.".into()));
        assert!(matches!(&said[3], Said::Tool { detail, .. } if detail == "/p/a.txt"));
        let done = hear(json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "w", "content": "ok"}]}}));
        let wrote = vec![("/p/a.txt".to_string(), "Write".to_string())];
        assert!(matches!(&done[0], Said::ToolDone { ok: true, wrote: w, .. } if *w == wrote));
        // A subagent's words are not the agent's.
        let nested = hear(json!({"type": "assistant", "parent_tool_use_id": "t",
            "message": {"content": [{"type": "text", "text": "inner"}]}}));
        assert!(nested.is_empty());
        let over = hear(
            json!({"type": "result", "subtype": "success", "is_error": false,
            "total_cost_usd": 0.5}),
        );
        assert_eq!(over[1], Said::Over { error: None });
        written(&ink);
    }

    #[test]
    fn it_asks_and_the_answer_goes_back_with_what_it_gave() {
        let (mut claude, ink) = claude();
        written(&ink);
        let said = claude.hear(
            &json!({"type": "control_request", "request_id": "r1", "request": {
                "subtype": "can_use_tool", "tool_name": "Bash",
                "input": {"command": "cargo test\ncargo clippy"}}})
            .to_string(),
        );
        assert!(
            matches!(&said[0], Said::Ask { detail, plan: false, edits: false, .. }
                if detail.contains('\n')),
            "a command is shown whole"
        );
        claude.answer("r1", Verdict::Allow);
        claude.answer("r1", Verdict::Allow);
        let lines = written(&ink);
        assert_eq!(lines.len(), 1, "answered once");
        let response = &lines[0]["response"];
        assert_eq!(response["request_id"], "r1");
        assert_eq!(
            response["response"]["updatedInput"]["command"],
            "cargo test\ncargo clippy"
        );

        let asked = json!({"questions": [{"question": "Red or blue?", "header": "Colour",
            "options": [{"label": "Red", "description": ""}], "multiSelect": false}]});
        let said = claude.hear(
            &json!({"type": "control_request", "request_id": "r2", "request": {
                "subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": asked}})
            .to_string(),
        );
        assert!(matches!(&said[0], Said::Questions { questions, .. } if questions.len() == 1));
        let reply = Reply {
            picked: Vec::new(),
            typed: "green".into(),
        };
        claude.answer("r2", Verdict::Answers(vec![reply]));
        let answer = &written(&ink)[0]["response"]["response"]["updatedInput"];
        assert_eq!(answer["answers"]["Red or blue?"], "green");
        assert_eq!(answer["questions"], asked["questions"]);

        let said = claude.hear(
            &json!({"type": "control_request", "request_id": "r3", "request": {
                "subtype": "can_use_tool", "tool_name": "ExitPlanMode",
                "input": {"plan": "# Plan\n1. a"}}})
            .to_string(),
        );
        assert!(
            matches!(&said[0], Said::Ask { plan: true, detail, .. } if detail.starts_with('#'))
        );
        let said = claude.hear(r#"{"type":"control_cancel_request","request_id":"r3"}"#);
        assert_eq!(said, [Said::Withdrawn { ask: "r3".into() }]);
    }

    #[test]
    fn a_stop_is_no_error() {
        let (mut claude, ink) = claude();
        let failed = json!({"type": "result", "subtype": "error_during_execution",
            "is_error": true, "errors": ["boom"]})
        .to_string();
        assert_eq!(
            claude.hear(&failed),
            [Said::Over {
                error: Some("boom".into())
            }]
        );
        claude.interrupt();
        let subtypes: Vec<Value> = written(&ink)
            .iter()
            .map(|line| line["request"]["subtype"].clone())
            .collect();
        assert!(subtypes.contains(&json!("interrupt")));
        assert_eq!(claude.hear(&failed), [Said::Over { error: None }]);
    }
}
