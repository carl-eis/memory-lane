//! opencode as a chat's agent: `opencode acp`, which speaks the Agent Client Protocol
//! (<https://agentclientprotocol.com>), JSON-RPC a line at a time. Its models and efforts
//! come with the session; its questions are forms.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use memory_core::chats::{Choice, Offer, Permit, Question, Reply, input_summary, one_line};
use serde_json::{Value, json};

use super::agent::{Agent, CHAT_VARIABLE, Cost, Letter, Pen, Said, Start, Verdict, server};
use crate::extract::SERVER;

/// What is put over the user's own configuration: Memory Lane's tools, and what is asked
/// before it is done. The last rule that fits wins, so an `ask` here holds whatever the
/// user's file says. Where a chat may do something without asking there is no rule here:
/// what the user's file denies stays denied.
pub fn config(mlane: Option<&Path>, start: &Start) -> Value {
    let ask: &[&str] = match start.choice.mode {
        Permit::Ask => &["edit", "shell"],
        Permit::Edits | Permit::Plan => &["shell"],
        Permit::Auto => &[],
    };
    let mut config = json!({
        "permissions": ask.iter()
            .map(|action| json!({"action": action, "resource": "*", "effect": "ask"}))
            .collect::<Vec<_>>(),
    });
    if let Some(mlane) = mlane {
        let (words, environment) = server(mlane, start);
        // Given in `session/new` its tools would be behind another one.
        config["mcp"] = json!({"servers": {SERVER: {"type": "local", "command": words,
            "environment": environment, "codemode": false}}});
    }
    config
}

pub fn command(program: &Path, mlane: Option<&Path>, start: &Start) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir(&start.folder)
        .arg("acp")
        .env("OPENCODE_CONFIG_CONTENT", config(mlane, start).to_string())
        .env(CHAT_VARIABLE, start.chat.to_string());
    command
}

/// What an answer is waited for.
enum Sent {
    Hello,
    Session { resumed: bool },
    Option,
    Prompt,
}

/// What it asked, by the id its request has.
enum Asked {
    /// The way to say yes, and to say no.
    Permission { yes: Value, no: Value },
    /// Each question's field, whether it takes several, and the field for other words.
    Form(Vec<Field>),
}

struct Field {
    name: String,
    kind: String,
    multi: bool,
    other: Option<String>,
}

pub struct Opencode {
    pen: Pen,
    folder: PathBuf,
    /// The mode it was started with.
    permit: Permit,
    session: Option<String>,
    /// The session is there, and messages can be sent.
    ready: bool,
    /// Why it never will be.
    broken: Option<String>,
    /// Messages that wait for the session.
    outbox: Vec<(Letter, Choice)>,
    last: u64,
    sent: HashMap<u64, Sent>,
    asked: HashMap<String, (Value, Asked)>,
    /// What the session is set to: model, effort, mode.
    set: HashMap<String, String>,
    /// The choices of each, by its id.
    choices: HashMap<String, Vec<(String, String)>>,
    /// The message whose words come in.
    writing: Option<String>,
    /// The tool calls that run: name, whether each is a command, and what it says.
    tools: HashMap<String, (String, bool, String)>,
    /// Prompts that were ended: those give no answer of the turn that runs.
    stopped: bool,
}

impl Opencode {
    pub fn new(pen: Pen, start: &Start) -> Self {
        let mut opencode = Self {
            pen,
            folder: start.folder.clone(),
            permit: start.choice.mode,
            session: start.resume.clone(),
            ready: false,
            broken: None,
            outbox: Vec::new(),
            last: 0,
            sent: HashMap::new(),
            asked: HashMap::new(),
            set: HashMap::new(),
            choices: HashMap::new(),
            writing: None,
            tools: HashMap::new(),
            stopped: false,
        };
        opencode.request(
            "initialize",
            &json!({"protocolVersion": 1,
                "clientCapabilities": {"elicitation": {"form": {}}},
                "clientInfo": {"name": "memory-lane", "title": "Memory Lane",
                               "version": env!("CARGO_PKG_VERSION")}}),
            Sent::Hello,
        );
        opencode
    }

    fn write(&self, line: &Value) {
        let _ = self.pen.send(line.to_string());
    }

    fn request(&mut self, method: &str, params: &Value, what: Sent) {
        self.last += 1;
        self.sent.insert(self.last, what);
        self.write(&json!({"jsonrpc": "2.0", "id": self.last,
            "method": method, "params": params}));
    }

    fn respond(&self, id: &Value, result: &Value) {
        self.write(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    fn open_session(&mut self) {
        let mut params = json!({"cwd": self.folder, "mcpServers": []});
        let resumed = self.session.is_some();
        if let Some(session) = &self.session {
            params["sessionId"] = json!(session);
        }
        let method = if resumed {
            "session/resume"
        } else {
            "session/new"
        };
        self.request(method, &params, Sent::Session { resumed });
    }

    /// Take in the session's options, and say what is new for the user.
    fn options(&mut self, options: &Value, said: &mut Vec<Said>) {
        let Some(options) = options.as_array() else {
            return;
        };
        for option in options {
            let Some(id) = option["id"].as_str() else {
                continue;
            };
            let choices = option["options"].as_array().into_iter().flatten();
            // They may come in groups.
            let choices: Vec<(String, String)> = choices
                .flat_map(|one| match one["options"].as_array() {
                    Some(group) => group.iter().collect(),
                    None => vec![one],
                })
                .filter_map(|one| {
                    let value = one["value"].as_str()?;
                    let name = one["name"].as_str().unwrap_or(value);
                    Some((value.to_string(), name.to_string()))
                })
                .collect();
            self.choices.insert(id.into(), choices);
            if let Some(now) = option["currentValue"].as_str() {
                self.set.insert(id.into(), now.into());
            }
        }
        said.push(Said::Offer(Offer {
            models: self.choices.get("model").cloned().unwrap_or_default(),
            efforts: self
                .choices
                .get("effort")
                .into_iter()
                .flatten()
                .map(|(value, _)| value.clone())
                .filter(|value| value != "default")
                .collect(),
        }));
        said.push(Said::Session {
            id: None,
            model: self.set.get("model").cloned(),
        });
    }

    fn choose(&mut self, option: &str, value: &str) {
        if self.set.get(option).is_some_and(|now| now == value) {
            return;
        }
        self.set.insert(option.into(), value.into());
        let params = json!({"sessionId": self.session, "configId": option, "value": value});
        self.request("session/set_config_option", &params, Sent::Option);
    }

    fn prompt(&mut self, letter: Letter, choice: &Choice) {
        let model = choice.model.trim();
        if !model.is_empty() {
            self.choose("model", model);
        }
        let effort = choice.effort.trim();
        if !effort.is_empty() {
            self.choose("effort", effort);
        } else if self.set.contains_key("effort") {
            self.choose("effort", "default");
        }
        let has = |mode: &str| {
            let modes = self.choices.get("mode");
            modes.is_some_and(|all| all.iter().any(|(value, _)| value == mode))
        };
        let plans = self.set.get("mode").is_some_and(|mode| mode == "plan");
        if choice.mode == Permit::Plan && has("plan") {
            self.choose("mode", "plan");
        } else if choice.mode != Permit::Plan && plans && has("build") {
            self.choose("mode", "build");
        }
        let mut prompt: Vec<Value> = letter
            .images
            .into_iter()
            .map(|(kind, data)| json!({"type": "image", "mimeType": kind, "data": data}))
            .collect();
        if !letter.text.is_empty() {
            prompt.push(json!({"type": "text", "text": letter.text}));
        }
        let params = json!({"sessionId": self.session, "prompt": prompt});
        self.request("session/prompt", &params, Sent::Prompt);
    }

    /// An answer to one of our requests.
    fn answered(&mut self, id: u64, message: &Value, said: &mut Vec<Said>) {
        let Some(what) = self.sent.remove(&id) else {
            return;
        };
        let error = message.get("error").map(|error| {
            let details = error["data"]["message"]
                .as_str()
                .or_else(|| error["data"]["details"].as_str());
            let text = error["message"].as_str().unwrap_or("an error");
            one_line(
                &details.map_or_else(|| text.to_string(), |more| format!("{text}: {more}")),
                400,
            )
        });
        let result = &message["result"];
        match (what, error) {
            (Sent::Hello, None) => self.open_session(),
            (Sent::Session { resumed: true }, Some(why)) => {
                said.push(Said::Note(format!(
                    "opencode could not go on with this conversation ({why}). It starts anew and \
                     does not know what was said above."
                )));
                self.session = None;
                self.open_session();
            }
            (Sent::Hello | Sent::Session { .. }, Some(why)) => {
                self.broken = Some(why.clone());
                if !self.outbox.is_empty() {
                    self.outbox.clear();
                    said.push(Said::Over { error: Some(why) });
                }
            }
            (Sent::Session { .. }, None) => {
                if let Some(session) = result["sessionId"].as_str() {
                    self.session = Some(session.into());
                }
                said.push(Said::Session {
                    id: self.session.clone(),
                    model: None,
                });
                self.options(&result["configOptions"], said);
                self.ready = true;
                for (letter, choice) in std::mem::take(&mut self.outbox) {
                    self.prompt(letter, &choice);
                }
            }
            (Sent::Option, None) => self.options(&result["configOptions"], said),
            (Sent::Option, Some(why)) => {
                said.push(Said::Note(format!(
                    "opencode did not take a setting: {why}"
                )));
            }
            (Sent::Prompt, error) => {
                self.writing = None;
                self.tools.clear();
                let stopped = std::mem::take(&mut self.stopped);
                let error = error.filter(|_| !stopped).or_else(|| {
                    let why = match result["stopReason"].as_str()? {
                        "max_tokens" => "The answer reached the model's limit of tokens.",
                        "max_turn_requests" => "The turn took too many steps.",
                        "refusal" => "The model refused to go on.",
                        _ => return None,
                    };
                    Some(why.to_string())
                });
                said.push(Said::Over { error });
            }
        }
    }

    fn update(&mut self, params: &Value, said: &mut Vec<Said>) {
        let update = &params["update"];
        // What a subagent says is for the agent.
        let nested = params["sessionId"].as_str() != self.session.as_deref()
            || !update["_meta"]["opencode/child-session"].is_null();
        match update["sessionUpdate"].as_str().unwrap_or("") {
            "agent_message_chunk" if !nested => {
                let message = update["messageId"].as_str().map(str::to_string);
                if message != self.writing {
                    said.push(Said::Cut);
                    self.writing = message;
                }
                if let Some(text) = update["content"]["text"].as_str() {
                    said.push(Said::More(text.into()));
                }
            }
            "tool_call" | "tool_call_update" => self.tool(update, said),
            "usage_update" if !nested => said.push(Said::Usage {
                tokens: update["used"].as_u64(),
                window: update["size"].as_u64(),
                cost: update["cost"]["amount"].as_f64().map(Cost::Session),
            }),
            "config_option_update" => self.options(&update["configOptions"], said),
            _ => {}
        }
    }

    fn tool(&mut self, update: &Value, said: &mut Vec<Said>) {
        let id = update["toolCallId"].as_str().unwrap_or("").to_string();
        let known = self.tools.entry(id.clone()).or_default();
        if let Some(name) = update["name"].as_str() {
            known.0 = named(name);
        }
        if let Some(kind) = update["kind"].as_str() {
            known.1 = kind == "execute";
        }
        let input = input_summary(&update["rawInput"]);
        let detail = if input.is_empty() {
            // The title is only the tool's name until more is known.
            let title = update["title"].as_str().unwrap_or("");
            Some(one_line(title, 160)).filter(|t| !t.is_empty() && named(t) != known.0)
        } else {
            Some(input)
        };
        if let Some(detail) = detail {
            known.2 = detail;
        }
        let (name, ran, detail) = known.clone();
        // Its questions are a card of their own.
        if name == "question" {
            return;
        }
        let status = update["status"].as_str().unwrap_or("");
        if !matches!(status, "completed" | "failed") {
            said.push(Said::Tool { id, name, detail });
            return;
        }
        let exit = update["rawOutput"]["metadata"]["exit"].as_i64();
        let ok = status == "completed" && exit.unwrap_or(0) == 0;
        let writes = matches!(name.as_str(), "write" | "edit" | "patch" | "multiedit");
        let wrote = update["locations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|_| ok && writes)
            .filter_map(|at| Some((at["path"].as_str()?.to_string(), name.clone())))
            .collect();
        self.tools.remove(&id);
        said.push(Said::ToolDone { id, ok, wrote, ran });
    }

    /// Something it asks of us.
    fn requested(&mut self, id: &Value, method: &str, params: &Value, said: &mut Vec<Said>) {
        let ask = id.to_string();
        match method {
            "session/request_permission" => {
                let options = params["options"].as_array().cloned().unwrap_or_default();
                let of = |kind: &str| {
                    options.iter().find(|o| o["kind"] == kind).map(|o| {
                        json!({"outcome": {"outcome": "selected",
                                                    "optionId": o["optionId"]}})
                    })
                };
                let cancelled = json!({"outcome": {"outcome": "cancelled"}});
                let yes = of("allow_once").or_else(|| of("allow_always"));
                let no = of("reject_once").or_else(|| of("reject_always"));
                let (yes, no) = (
                    yes.unwrap_or_else(|| cancelled.clone()),
                    no.unwrap_or(cancelled),
                );
                let call = &params["toolCall"];
                let tool = named(call["name"].as_str().unwrap_or("tool"));
                if tool == "question" {
                    // The questions themselves come next.
                    self.respond(id, &yes);
                    return;
                }
                let input = &call["rawInput"];
                let detail = match input["command"].as_str() {
                    Some(command) => command.trim().to_string(),
                    None => Some(input_summary(input))
                        .filter(|text| !text.is_empty())
                        .unwrap_or_else(|| call["title"].as_str().unwrap_or("").into()),
                };
                said.push(Said::Ask {
                    ask: ask.clone(),
                    tool,
                    detail,
                    plan: false,
                    edits: call["kind"] == "edit",
                });
                self.asked
                    .insert(ask, (id.clone(), Asked::Permission { yes, no }));
            }
            "elicitation/create" if params["requestedSchema"]["properties"].is_object() => {
                let (fields, questions) = form(params);
                said.push(Said::Questions {
                    ask: ask.clone(),
                    questions,
                });
                self.asked.insert(ask, (id.clone(), Asked::Form(fields)));
            }
            _ => self.write(&json!({"jsonrpc": "2.0", "id": id,
                "error": {"code": -32601, "message": "not supported"}})),
        }
    }
}

/// A tool's name as Claude Code writes it, for Memory Lane's own.
fn named(name: &str) -> String {
    match name
        .strip_prefix(SERVER)
        .and_then(|rest| rest.strip_prefix('_'))
    {
        Some(tool) => format!("mcp__{SERVER}__{tool}"),
        None => name.to_string(),
    }
}

/// The questions of a form, and the field each answer goes to.
fn form(params: &Value) -> (Vec<Field>, Vec<Question>) {
    let mut fields: Vec<Field> = Vec::new();
    let mut questions = Vec::new();
    let empty = serde_json::Map::new();
    let schema = params["requestedSchema"]["properties"]
        .as_object()
        .unwrap_or(&empty);
    let text = |value: &Value| value.as_str().unwrap_or("").trim().to_string();
    for (name, field) in schema {
        // `q0_custom` takes the user's own words for `q0`.
        if let Some(of) = name.strip_suffix("_custom")
            && schema.contains_key(of)
        {
            continue;
        }
        let multi = field["type"] == "array";
        let from = if multi { &field["items"] } else { field };
        let named = from["oneOf"]
            .as_array()
            .or_else(|| from["anyOf"].as_array());
        let options = match named {
            Some(all) => all
                .iter()
                .map(|o| (text(&o["const"]), text(&o["description"])))
                .collect(),
            None => from["enum"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|o| (text(o), String::new()))
                .collect(),
        };
        let (title, about) = (text(&field["title"]), text(&field["description"]));
        let question = [&about, &title, &text(&params["message"]), name]
            .into_iter()
            .find(|t| !t.is_empty())
            .cloned()
            .unwrap_or_default();
        questions.push(Question {
            header: if about.is_empty() {
                String::new()
            } else {
                title
            },
            text: question,
            options,
            multi,
        });
        let other = format!("{name}_custom");
        fields.push(Field {
            name: name.clone(),
            kind: text(&field["type"]),
            multi,
            other: schema.contains_key(&other).then_some(other),
        });
    }
    (fields, questions)
}

/// The form filled in with the user's answers.
fn filled(fields: &[Field], replies: Vec<Reply>) -> Value {
    let mut content = serde_json::Map::new();
    for (field, reply) in fields.iter().zip(replies) {
        let typed = reply.typed.trim().to_string();
        let mut picked = reply.picked;
        if !typed.is_empty() {
            match &field.other {
                Some(other) => {
                    content.insert(other.clone(), json!(typed));
                }
                None => picked.push(typed),
            }
        }
        let value = if field.multi {
            json!(picked)
        } else {
            let Some(text) = picked.into_iter().next() else {
                continue;
            };
            match field.kind.as_str() {
                "number" | "integer" | "boolean" => {
                    serde_json::from_str(&text).unwrap_or(json!(text))
                }
                _ => json!(text),
            }
        };
        content.insert(field.name.clone(), value);
    }
    json!({"action": "accept", "content": content})
}

impl Agent for Opencode {
    fn restart_for(&self, choice: &Choice) -> bool {
        // What is asked for is in its configuration; the rest is set on the way.
        choice.mode != self.permit || self.broken.is_some()
    }

    fn steers(&self) -> bool {
        // One prompt at a time.
        false
    }

    fn send(&mut self, letter: Letter, choice: &Choice) {
        self.stopped = false;
        if self.ready {
            self.prompt(letter, choice);
        } else {
            self.outbox.push((letter, choice.clone()));
        }
    }

    fn answer(&mut self, ask: &str, verdict: Verdict) {
        let Some((id, asked)) = self.asked.remove(ask) else {
            return;
        };
        let result = match (asked, verdict) {
            (Asked::Permission { yes, .. }, Verdict::Allow) => yes,
            (Asked::Permission { no, .. }, _) => no,
            (Asked::Form(fields), Verdict::Answers(replies)) => filled(&fields, replies),
            (Asked::Form(_), _) => json!({"action": "decline"}),
        };
        self.respond(&id, &result);
    }

    fn interrupt(&mut self) {
        self.stopped = true;
        if self.ready {
            self.write(&json!({"jsonrpc": "2.0", "method": "session/cancel",
                "params": {"sessionId": self.session}}));
        }
    }

    fn hear(&mut self, line: &str) -> Vec<Said> {
        let mut said = Vec::new();
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            return said;
        };
        let params = &message["params"];
        match (message["method"].as_str(), message.get("id")) {
            (Some(method), Some(id)) => self.requested(id, method, params, &mut said),
            (Some("session/update"), None) => self.update(params, &mut said),
            (Some(_), None) => {}
            (None, Some(id)) => {
                if let Some(id) = id.as_u64() {
                    self.answered(id, &message, &mut said);
                }
            }
            (None, None) => {}
        }
        said
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, channel};

    fn start(mode: Permit, resume: Option<&str>) -> Start {
        Start {
            chat: 1,
            folder: "/p".into(),
            own: "/own".into(),
            db: "/memory.db".into(),
            resume: resume.map(str::to_string),
            choice: Choice {
                mode,
                ..Choice::default()
            },
        }
    }

    fn written(ink: &Receiver<String>) -> Vec<Value> {
        ink.try_iter()
            .map(|line| serde_json::from_str(&line).unwrap())
            .collect()
    }

    fn update(update: Value) -> String {
        json!({"jsonrpc": "2.0", "method": "session/update",
            "params": {"sessionId": "ses", "update": update}})
        .to_string()
    }

    /// One that has its session.
    fn opencode() -> (Opencode, Receiver<String>) {
        let (pen, ink) = channel();
        let mut agent = Opencode::new(pen, &start(Permit::Ask, None));
        agent.hear(r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}"#);
        assert_eq!(written(&ink)[1]["method"], "session/new");
        let said = agent.hear(
            &json!({"jsonrpc": "2.0", "id": 2, "result": {"sessionId": "ses", "configOptions": [
                {"id": "model", "currentValue": "p/m", "options": [
                    {"value": "p/m", "name": "M"}, {"value": "p/n", "name": "N"}]},
                {"id": "effort", "currentValue": "default", "options": [
                    {"value": "low", "name": "Low"}, {"value": "default", "name": "Default"}]},
                {"id": "mode", "currentValue": "build", "options": [
                    {"value": "build", "name": "Build"}, {"value": "plan", "name": "Plan"}]},
            ]}})
            .to_string(),
        );
        assert!(said.contains(&Said::Session {
            id: Some("ses".into()),
            model: None
        }));
        assert!(
            said.iter().any(
                |s| matches!(s, Said::Offer(o) if o.models.len() == 2 && o.efforts == ["low"])
            )
        );
        (agent, ink)
    }

    #[test]
    fn what_is_asked_first_is_said_in_its_configuration() {
        let asks = |mode| {
            config(None, &start(mode, None))["permissions"]
                .as_array()
                .unwrap()
                .len()
        };
        assert_eq!(asks(Permit::Ask), 2);
        assert_eq!(asks(Permit::Edits), 1);
        assert_eq!(asks(Permit::Auto), 0);
        let config = config(Some(Path::new("mlane")), &start(Permit::Ask, None));
        assert_eq!(config["mcp"]["servers"]["memory-lane"]["codemode"], false);
    }

    #[test]
    fn a_message_waits_for_the_session_and_goes_with_its_choice() {
        let (pen, ink) = channel();
        let mut agent = Opencode::new(pen, &start(Permit::Ask, Some("old")));
        let choice = Choice {
            model: "p/n".into(),
            ..Choice::default()
        };
        let letter = Letter {
            text: "Hello".into(),
            images: vec![("image/png".into(), "AA==".into())],
        };
        agent.send(letter, &choice);
        agent.hear(r#"{"id":1,"result":{}}"#);
        let lines = written(&ink);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1]["method"], "session/resume");
        // The conversation is gone: another one, and the user is told.
        let said = agent.hear(r#"{"id":2,"error":{"code":-32602,"message":"no session"}}"#);
        assert!(matches!(&said[0], Said::Note(text) if text.contains("no session")));
        agent.hear(r#"{"id":3,"result":{"sessionId":"ses"}}"#);
        let lines = written(&ink);
        let methods: Vec<&Value> = lines.iter().map(|l| &l["method"]).collect();
        assert_eq!(
            methods,
            ["session/new", "session/set_config_option", "session/prompt"]
        );
        assert_eq!(lines[1]["params"]["value"], "p/n");
        assert_eq!(lines[2]["params"]["prompt"][1]["text"], "Hello");
        assert_eq!(lines[2]["params"]["prompt"][0]["mimeType"], "image/png");
    }

    /// Lines as opencode 2.4.5 wrote them, shortened.
    #[test]
    fn a_turn_becomes_what_was_said() {
        let (mut agent, ink) = opencode();
        agent.send(
            Letter {
                text: "Write".into(),
                images: Vec::new(),
            },
            &Choice::default(),
        );
        written(&ink);
        let call = |status: &str| {
            update(
                json!({"sessionUpdate": "tool_call_update", "toolCallId": "c",
                "status": status, "locations": [{"path": "/p/hi.txt"}]}),
            )
        };
        agent.hear(&update(
            json!({"sessionUpdate": "tool_call", "toolCallId": "c",
            "name": "write", "title": "write", "kind": "edit", "status": "pending",
            "rawInput": {}}),
        ));
        let said = agent.hear(&update(json!({"sessionUpdate": "tool_call_update",
            "toolCallId": "c", "status": "in_progress", "rawInput": {"path": "hi.txt"}})));
        assert_eq!(
            said,
            [Said::Tool {
                id: "c".into(),
                name: "write".into(),
                detail: "hi.txt".into()
            }]
        );
        let asked = agent.hear(
            &json!({"id": 0, "method": "session/request_permission", "params": {
                "sessionId": "ses", "toolCall": {"toolCallId": "c", "name": "write",
                    "kind": "edit", "title": "hi.txt", "rawInput": {"path": "hi.txt"}},
                "options": [{"optionId": "once", "kind": "allow_once"},
                    {"optionId": "reject", "kind": "reject_once"}]}})
            .to_string(),
        );
        assert!(matches!(&asked[0], Said::Ask { ask, edits: true, .. } if ask == "0"));
        agent.answer("0", Verdict::Allow);
        assert_eq!(
            written(&ink)[0]["result"]["outcome"],
            json!({"outcome": "selected", "optionId": "once"})
        );
        let done = agent.hear(&call("completed"));
        assert_eq!(
            done,
            [Said::ToolDone {
                id: "c".into(),
                ok: true,
                wrote: vec![("/p/hi.txt".into(), "write".into())],
                ran: false
            }]
        );
        let chunk = |message: &str, text: &str| {
            update(
                json!({"sessionUpdate": "agent_message_chunk", "messageId": message,
                "content": {"type": "text", "text": text}}),
            )
        };
        assert_eq!(
            agent.hear(&chunk("m1", "All ")),
            [Said::Cut, Said::More("All ".into())]
        );
        assert_eq!(
            agent.hear(&chunk("m1", "done")),
            [Said::More("done".into())]
        );
        assert_eq!(agent.hear(&chunk("m2", "x"))[0], Said::Cut);
        let over = agent.hear(r#"{"id":3,"result":{"stopReason":"end_turn"}}"#);
        assert_eq!(over, [Said::Over { error: None }]);
        // Memory Lane's own tools have the name that Claude Code gives them.
        let ours = agent.hear(&update(
            json!({"sessionUpdate": "tool_call", "toolCallId": "d",
            "name": "memory-lane_task_list", "title": "memory-lane_task_list", "kind": "other",
            "status": "pending", "rawInput": {}}),
        ));
        assert!(matches!(&ours[0], Said::Tool { name, detail, .. }
            if name == "mcp__memory-lane__task_list" && detail.is_empty()));
    }

    #[test]
    fn a_form_is_a_card_of_questions() {
        let (mut agent, ink) = opencode();
        written(&ink);
        let said = agent.hear(
            &json!({"id": 3, "method": "elicitation/create", "params": {
                "mode": "form", "sessionId": "ses", "message": "Questions",
                "requestedSchema": {"type": "object", "properties": {
                    "q0": {"type": "string", "title": "Colour", "description": "Red or blue?",
                        "oneOf": [{"const": "Red", "title": "Red", "description": "r"},
                                  {"const": "Blue", "title": "Blue"}]},
                    "q0_custom": {"type": "string", "title": "Colour (other)"},
                    "q1": {"type": "array", "description": "Which?",
                        "items": {"anyOf": [{"const": "A"}, {"const": "B"}]}},
                    "q2": {"type": "integer", "title": "How many?"}}}}})
            .to_string(),
        );
        let Said::Questions { ask, questions } = &said[0] else {
            panic!("{said:?}");
        };
        assert_eq!(questions.len(), 3);
        assert_eq!(questions[0].header, "Colour");
        assert_eq!(questions[0].options[0], ("Red".into(), "r".into()));
        assert!(questions[1].multi && questions[2].options.is_empty());
        let reply = |picked: &[&str], typed: &str| Reply {
            picked: picked.iter().map(|p| (*p).to_string()).collect(),
            typed: typed.into(),
        };
        agent.answer(
            ask,
            Verdict::Answers(vec![
                reply(&[], "green"),
                reply(&["A", "B"], ""),
                reply(&[], "4"),
            ]),
        );
        assert_eq!(
            written(&ink)[0]["result"],
            json!({"action": "accept",
                "content": {"q0_custom": "green", "q1": ["A", "B"], "q2": 4}})
        );
        // Its own permission to ask is given without a word.
        let said = agent.hear(
            &json!({"id": 4, "method": "session/request_permission", "params": {
                "toolCall": {"name": "question"},
                "options": [{"optionId": "once", "kind": "allow_once"}]}})
            .to_string(),
        );
        assert!(said.is_empty());
        assert_eq!(written(&ink)[0]["id"], 4);
    }

    #[test]
    fn a_stop_cancels_and_a_failed_start_ends_the_turn() {
        let (mut agent, ink) = opencode();
        agent.send(Letter::default(), &Choice::default());
        agent.interrupt();
        assert_eq!(written(&ink).last().unwrap()["method"], "session/cancel");
        let over = agent.hear(r#"{"id":3,"result":{"stopReason":"cancelled"}}"#);
        assert_eq!(over, [Said::Over { error: None }]);

        let (pen, _ink) = channel();
        let mut agent = Opencode::new(pen, &start(Permit::Ask, None));
        agent.send(Letter::default(), &Choice::default());
        let said = agent.hear(r#"{"id":1,"error":{"message":"no","data":{"message":"x"}}}"#);
        assert_eq!(
            said,
            [Said::Over {
                error: Some("no: x".into())
            }]
        );
        assert!(agent.restart_for(&Choice::default()));
    }
}
