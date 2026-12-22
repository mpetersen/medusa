//! AI agents for text work (summaries of links). One backend is active:
//!
//! * `openai`: an OpenAI-compatible chat completions API — local models via
//!   Ollama (`http://localhost:11434/v1`), MLX (`mlx_lm.server`,
//!   `http://localhost:8080/v1`), LM Studio, llama.cpp; or OpenAI, or
//!   GitHub Models (`https://models.github.ai/inference`, the models of
//!   GitHub Copilot, with a GitHub token).
//! * `anthropic`: the Claude API.
//! * `command`: a local program that reads the prompt on stdin and writes
//!   the answer to stdout, e.g. Claude Code (`claude -p`) or the GitHub
//!   Copilot CLI.
//!
//! The API key is read from the environment variable `api_key_env` if set,
//! else from `~/.medusa/secrets/ai_api_key`.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

use crate::config::AiConfig;
use crate::paths::MedusaHome;

pub const BACKENDS: &[&str] = &["", "openai", "anthropic", "command"];

/// The API key for the configured backend, if any.
pub fn api_key(home: &MedusaHome, config: &AiConfig) -> Option<String> {
    let from_env = config.api_key_env.trim();
    let key = if from_env.is_empty() {
        std::fs::read_to_string(home.secret_file("ai_api_key")).unwrap_or_default()
    } else {
        std::env::var(from_env).unwrap_or_default()
    };
    let key = key.trim().to_string();
    (!key.is_empty()).then_some(key)
}

/// What is missing for the configured backend; `None` if it is ready.
pub fn setup_problem(home: &MedusaHome, config: &AiConfig) -> Option<String> {
    problem(config, api_key(home, config).is_some())
}

fn problem(config: &AiConfig, has_key: bool) -> Option<String> {
    match config.backend.as_str() {
        "" => Some("no AI is set up (Settings → AI)".into()),
        "openai" if config.base_url.trim().is_empty() => Some("the AI needs a URL".into()),
        "openai" | "anthropic" if config.model.trim().is_empty() => {
            Some("the AI needs a model".into())
        }
        "anthropic" if !has_key => Some("the Claude API needs an API key".into()),
        "command" if config.command.trim().is_empty() => Some("the AI needs a command".into()),
        "openai" | "anthropic" | "command" => None,
        other => Some(format!("unknown AI backend {other:?}")),
    }
}

/// A short description of the backend, e.g. `ollama · llama3.2`.
pub fn label(config: &AiConfig) -> String {
    match config.backend.as_str() {
        "openai" => {
            let host = config
                .base_url
                .split("://")
                .nth(1)
                .unwrap_or(&config.base_url)
                .split('/')
                .next()
                .unwrap_or_default();
            let name = if host.contains(":11434") {
                "Ollama"
            } else if host.contains("models.github.ai") {
                "GitHub Models"
            } else if host.contains("api.openai.com") {
                "OpenAI"
            } else {
                host
            };
            format!("{name} · {}", config.model.trim())
        }
        "anthropic" => format!("Claude API · {}", config.model.trim()),
        "command" => config
            .command
            .split_whitespace()
            .next()
            .unwrap_or("command")
            .to_string(),
        _ => String::new(),
    }
}

/// What the AI produced so far, reported while it works: its reasoning
/// ("thinking", if the model shows it) and the answer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Progress {
    pub thinking: String,
    pub answer: String,
}

/// Asks the AI: `system` are the instructions, `prompt` the task with its
/// content. Returns the answer (Markdown). `on_progress` is called with
/// everything received so far while the answer streams in.
pub fn complete(
    home: &MedusaHome,
    config: &AiConfig,
    system: &str,
    prompt: &str,
    on_progress: &dyn Fn(&Progress),
) -> Result<String> {
    complete_with_key(
        api_key(home, config).as_deref(),
        config,
        system,
        prompt,
        on_progress,
    )
}

/// Like [`complete`], with the API key given (e.g. typed in the settings
/// form, not saved yet).
pub fn complete_with_key(
    key: Option<&str>,
    config: &AiConfig,
    system: &str,
    prompt: &str,
    on_progress: &dyn Fn(&Progress),
) -> Result<String> {
    if let Some(problem) = problem(config, key.is_some()) {
        bail!("{problem}");
    }
    let timeout = Duration::from_secs(u64::from(config.timeout_seconds.max(10)));
    let mut stream = Stream::new(on_progress);
    match config.backend.as_str() {
        "openai" => openai(key, config, system, prompt, timeout, &mut stream)?,
        "anthropic" => anthropic(key, config, system, prompt, timeout, &mut stream)?,
        "command" => command(config, system, prompt, timeout, &mut stream)?,
        other => bail!("unknown AI backend {other:?}"),
    }
    let answer = stream.progress().answer;
    if answer.trim().is_empty() {
        bail!("the AI answered with an empty text");
    }
    Ok(answer.trim().to_string())
}

/// Collects a streamed answer. Reasoning arrives either separately (e.g.
/// `reasoning_content`) or inline as `<think>…</think>` in the text (Ollama,
/// MLX and others); both end up in `thinking`.
struct Stream<'a> {
    on_progress: &'a dyn Fn(&Progress),
    /// Reasoning sent separately.
    reasoning: String,
    /// The text as sent, possibly with `<think>` blocks.
    text: String,
}

impl<'a> Stream<'a> {
    fn new(on_progress: &'a dyn Fn(&Progress)) -> Self {
        Self {
            on_progress,
            reasoning: String::new(),
            text: String::new(),
        }
    }

    fn thinking(&mut self, chunk: &str) {
        if !chunk.is_empty() {
            self.reasoning.push_str(chunk);
            (self.on_progress)(&self.progress());
        }
    }

    fn text(&mut self, chunk: &str) {
        if !chunk.is_empty() {
            self.text.push_str(chunk);
            (self.on_progress)(&self.progress());
        }
    }

    fn progress(&self) -> Progress {
        let (inline_thinking, answer) = split_thinking(&self.text);
        let mut thinking = self.reasoning.clone();
        if !inline_thinking.is_empty() {
            if !thinking.is_empty() {
                thinking.push('\n');
            }
            thinking.push_str(&inline_thinking);
        }
        Progress {
            thinking,
            answer: answer.trim_start().to_string(),
        }
    }
}

/// Splits `<think>…</think>` blocks (also an unfinished one, or a partial
/// `<think` tag at the end while streaming) from the text.
fn split_thinking(text: &str) -> (String, String) {
    let mut thinking = String::new();
    let mut answer = String::new();
    let mut rest = text;
    loop {
        match rest.find("<think>") {
            Some(start) => {
                answer.push_str(&rest[..start]);
                let inner = &rest[start + "<think>".len()..];
                match inner.find("</think>") {
                    Some(end) => {
                        thinking.push_str(inner[..end].trim());
                        thinking.push('\n');
                        rest = &inner[end + "</think>".len()..];
                    }
                    None => {
                        thinking.push_str(inner.trim_start());
                        rest = "";
                    }
                }
            }
            None => {
                // A tag being streamed: not part of the answer yet.
                let partial = ["<think", "<thin", "<thi", "<th", "<t", "<"]
                    .iter()
                    .find(|p| rest.ends_with(*p))
                    .map_or(0, |p| p.len());
                answer.push_str(&rest[..rest.len() - partial]);
                break;
            }
        }
    }
    (thinking.trim().to_string(), answer)
}

/// Reads a server-sent events stream: calls `on_data` with each `data:`
/// payload (the event name, if any, as well).
fn read_events(
    reader: impl Read,
    mut on_data: impl FnMut(&str, &str) -> Result<bool>,
) -> Result<()> {
    use std::io::BufRead;
    let mut event = String::new();
    for line in std::io::BufReader::new(reader).lines() {
        let line = line.context("reading the AI's answer")?;
        if let Some(name) = line.strip_prefix("event:") {
            event = name.trim().to_string();
        } else if let Some(data) = line.strip_prefix("data:") {
            if !on_data(&event, data.trim())? {
                break;
            }
        } else if line.is_empty() {
            event.clear();
        }
    }
    Ok(())
}

fn openai(
    key: Option<&str>,
    config: &AiConfig,
    system: &str,
    prompt: &str,
    timeout: Duration,
    stream: &mut Stream,
) -> Result<()> {
    let url = format!(
        "{}/chat/completions",
        config.base_url.trim().trim_end_matches('/')
    );
    let body = json!({
        "model": config.model.trim(),
        "messages": [
            { "role": "system", "content": system },
            { "role": "user", "content": prompt },
        ],
        "temperature": 0.2,
        "stream": true,
    });
    let mut request = crate::atlassian::agent_with_timeout(timeout)
        .post(&url)
        .header("Content-Type", "application/json");
    if let Some(key) = key {
        request = request.header("Authorization", &format!("Bearer {key}"));
    }
    let mut response = send(request, &body, &url)?;
    let streamed = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.contains("event-stream"));
    if !streamed {
        // A server that ignores `stream`: one JSON answer.
        let v = read_json(&mut response)?;
        let message = &v["choices"][0]["message"];
        stream.thinking(
            message["reasoning_content"]
                .as_str()
                .or_else(|| message["reasoning"].as_str())
                .unwrap_or_default(),
        );
        let text = message["content"]
            .as_str()
            .ok_or_else(|| anyhow!("the AI's answer has no text ({})", short(&v.to_string())))?;
        stream.text(text);
        return Ok(());
    }
    read_events(response.body_mut().as_reader(), |_, data| {
        if data == "[DONE]" {
            return Ok(false);
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return Ok(true);
        };
        if let Some(message) = v["error"]["message"]
            .as_str()
            .or_else(|| v["error"].as_str())
        {
            bail!("the AI reported an error: {message}");
        }
        let delta = &v["choices"][0]["delta"];
        stream.thinking(
            delta["reasoning_content"]
                .as_str()
                .or_else(|| delta["reasoning"].as_str())
                .unwrap_or_default(),
        );
        stream.text(delta["content"].as_str().unwrap_or_default());
        Ok(true)
    })
}

fn anthropic(
    key: Option<&str>,
    config: &AiConfig,
    system: &str,
    prompt: &str,
    timeout: Duration,
    stream: &mut Stream,
) -> Result<()> {
    let base = if config.base_url.trim().is_empty() {
        "https://api.anthropic.com"
    } else {
        config.base_url.trim().trim_end_matches('/')
    };
    let url = format!("{base}/v1/messages");
    let key = key.context("the Claude API needs an API key")?;
    let body = json!({
        "model": config.model.trim(),
        "max_tokens": 2000,
        "system": system,
        "messages": [{ "role": "user", "content": prompt }],
        "stream": true,
    });
    let request = crate::atlassian::agent_with_timeout(timeout)
        .post(&url)
        .header("Content-Type", "application/json")
        .header("x-api-key", key)
        .header("anthropic-version", "2023-06-01");
    let mut response = send(request, &body, &url)?;
    read_events(response.body_mut().as_reader(), |event, data| {
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return Ok(true);
        };
        match (event, v["type"].as_str().unwrap_or_default()) {
            (_, "error") => bail!(
                "the AI reported an error: {}",
                v["error"]["message"].as_str().unwrap_or("unknown")
            ),
            (_, "content_block_delta") => {
                let delta = &v["delta"];
                match delta["type"].as_str() {
                    Some("text_delta") => stream.text(delta["text"].as_str().unwrap_or_default()),
                    Some("thinking_delta") => {
                        stream.thinking(delta["thinking"].as_str().unwrap_or_default())
                    }
                    _ => {}
                }
                Ok(true)
            }
            (_, "message_stop") => Ok(false),
            _ => Ok(true),
        }
    })
}

/// Sends a JSON request; errors carry the API's message.
fn send(
    request: ureq::RequestBuilder<ureq::typestate::WithBody>,
    body: &Value,
    url: &str,
) -> Result<ureq::http::Response<ureq::Body>> {
    let mut response = request
        .send_json(body)
        .map_err(|e| anyhow!("cannot reach the AI at {url}: {e} (is it running?)"))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        let text = response.body_mut().read_to_string().unwrap_or_default();
        let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let message = value["error"]["message"]
            .as_str()
            .or_else(|| value["error"].as_str())
            .or_else(|| value["message"].as_str())
            .map(str::to_string)
            .unwrap_or_else(|| short(&text));
        bail!("the AI answered with status {status}: {message}");
    }
    Ok(response)
}

fn read_json(response: &mut ureq::http::Response<ureq::Body>) -> Result<Value> {
    let text = response.body_mut().read_to_string().unwrap_or_default();
    serde_json::from_str(&text)
        .map_err(|_| anyhow!("the AI sent an unreadable answer: {}", short(&text)))
}

/// Runs the command (`sh -c`), the prompt on stdin; its output streams in as
/// the answer (`<think>` blocks as thinking), stderr counts as thinking
/// (progress messages of agents).
fn command(
    config: &AiConfig,
    system: &str,
    prompt: &str,
    timeout: Duration,
    stream: &mut Stream,
) -> Result<()> {
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(config.command.trim())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("starting {:?}", config.command.trim()))?;
    let input = format!("{system}\n\n{prompt}\n");
    let mut stdin = child.stdin.take().context("no stdin")?;
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
    });
    // Both outputs are read by threads and sent here as they arrive.
    enum Chunk {
        Out(String),
        Err(String),
    }
    let (tx, rx) = std::sync::mpsc::channel::<Chunk>();
    let pump = |mut reader: Box<dyn Read + Send>, wrap: fn(String) -> Chunk| {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let mut pending: Vec<u8> = Vec::new();
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                pending.extend_from_slice(&buf[..n]);
                // Only whole UTF-8 characters.
                let valid = match std::str::from_utf8(&pending) {
                    Ok(s) => s.len(),
                    Err(e) => e.valid_up_to(),
                };
                if valid > 0 {
                    let text = String::from_utf8_lossy(&pending[..valid]).into_owned();
                    pending.drain(..valid);
                    if tx.send(wrap(text)).is_err() {
                        break;
                    }
                }
            }
        })
    };
    let out = pump(
        Box::new(child.stdout.take().context("no stdout")?),
        Chunk::Out,
    );
    let err = pump(
        Box::new(child.stderr.take().context("no stderr")?),
        Chunk::Err,
    );
    drop(tx);
    let started = Instant::now();
    let mut stderr = String::new();
    let status = loop {
        while let Ok(chunk) = rx.try_recv() {
            match chunk {
                Chunk::Out(text) => stream.text(&text),
                Chunk::Err(text) => {
                    stderr.push_str(&text);
                    stream.thinking(&text);
                }
            }
        }
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            bail!(
                "{:?} did not answer within {} seconds",
                config.command.trim(),
                timeout.as_secs()
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let _ = writer.join();
    let _ = out.join();
    let _ = err.join();
    for chunk in rx.try_iter() {
        match chunk {
            Chunk::Out(text) => stream.text(&text),
            Chunk::Err(text) => {
                stderr.push_str(&text);
                stream.thinking(&text);
            }
        }
    }
    if !status.success() {
        let hint = if status.code() == Some(127) {
            " — not found: the service may not see your PATH; use the full path or set PATH in ~/.medusa/medusa.env"
        } else {
            ""
        };
        bail!(
            "{:?} failed ({status}){hint}: {}",
            config.command.trim(),
            short(stderr.trim())
        );
    }
    Ok(())
}

fn short(s: &str) -> String {
    let s = s.trim();
    if s.chars().count() > 300 {
        format!("{}…", s.chars().take(300).collect::<String>())
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(backend: &str) -> AiConfig {
        AiConfig {
            backend: backend.into(),
            ..Default::default()
        }
    }

    #[test]
    fn setup_and_labels() {
        let dir = tempfile::tempdir().unwrap();
        let home = MedusaHome::at(dir.path());
        assert!(setup_problem(&home, &config("")).is_some());
        let mut c = config("openai");
        c.base_url = "http://localhost:11434/v1".into();
        c.model = "llama3.2".into();
        assert_eq!(setup_problem(&home, &c), None);
        assert_eq!(label(&c), "Ollama · llama3.2");
        let mut c = config("anthropic");
        c.model = "claude-sonnet-5-5".into();
        assert!(setup_problem(&home, &c).unwrap().contains("API key"));
        std::fs::create_dir_all(home.secrets_dir()).unwrap();
        std::fs::write(home.secret_file("ai_api_key"), "sk-test\n").unwrap();
        assert_eq!(setup_problem(&home, &c), None);
        assert_eq!(api_key(&home, &c).as_deref(), Some("sk-test"));
        assert_eq!(
            split_thinking("<think>hmm</think>\n\nSummary"),
            ("hmm".into(), "\n\nSummary".into())
        );
        assert_eq!(
            split_thinking("<think>still going"),
            ("still going".into(), String::new())
        );
        assert_eq!(
            split_thinking("Answer so far <thi"),
            (String::new(), "Answer so far ".into())
        );
    }

    /// A one-shot HTTP server answering with `body` as an event stream;
    /// returns its URL.
    fn serve_events(body: &'static str) -> String {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
            }
            let mut request = vec![0; length];
            reader.read_exact(&mut request).unwrap();
            let request = String::from_utf8(request).unwrap();
            let request: Value = serde_json::from_str(&request).unwrap();
            assert_eq!(request["stream"], true, "{request}");
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        url
    }

    #[test]
    fn streams_openai_compatible_answers() {
        // Reasoning separately and inline (<think>), as Ollama and MLX send it.
        let url = serve_events(concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Let me see.\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"<think>more\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\" thoughts</think>The **answer**\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\" is here.\"}}]}\n\n",
            "data: [DONE]\n\n",
        ));
        let mut c = config("openai");
        c.base_url = format!("{url}/v1");
        c.model = "m".into();
        let seen = std::cell::RefCell::new(Vec::new());
        let answer =
            complete_with_key(None, &c, "s", "p", &|p| seen.borrow_mut().push(p.clone())).unwrap();
        assert_eq!(answer, "The **answer** is here.");
        let seen = seen.into_inner();
        assert_eq!(seen[0].thinking, "Let me see.");
        assert_eq!(seen[1].answer, "", "inside <think>");
        let last = seen.last().unwrap();
        assert_eq!(last.thinking, "Let me see.\nmore thoughts");
    }

    #[test]
    fn streams_claude_answers() {
        let url = serve_events(concat!(
            "event: message_start\ndata: {\"type\":\"message_start\"}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"Hmm.\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Short \"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"summary.\"}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        ));
        let mut c = config("anthropic");
        c.base_url = url;
        c.model = "claude-sonnet-5-5".into();
        let last = std::cell::RefCell::new(Progress::default());
        let answer = complete_with_key(Some("key"), &c, "s", "p", &|p| {
            *last.borrow_mut() = p.clone()
        })
        .unwrap();
        assert_eq!(answer, "Short summary.");
        assert_eq!(last.into_inner().thinking, "Hmm.");
        // Errors in the stream are reported.
        let url = serve_events(
            "event: error\ndata: {\"type\":\"error\",\"error\":{\"message\":\"overloaded\"}}\n\n",
        );
        c.base_url = url;
        let e = complete_with_key(Some("key"), &c, "s", "p", &|_| {})
            .unwrap_err()
            .to_string();
        assert!(e.contains("overloaded"), "{e}");
    }

    #[test]
    fn runs_commands() {
        let dir = tempfile::tempdir().unwrap();
        let home = MedusaHome::at(dir.path());
        let mut c = config("command");
        // The prompt arrives on stdin.
        c.command = "tr a-z A-Z".into();
        assert_eq!(
            complete(&home, &c, "sys", "hello", &|_| {}).unwrap(),
            "SYS\n\nHELLO"
        );
        c.command = "echo oops >&2; exit 3".into();
        let e = complete(&home, &c, "s", "p", &|_| {})
            .unwrap_err()
            .to_string();
        assert!(e.contains("oops"), "{e}");
        c.command = "no-such-program-medusa".into();
        let e = complete(&home, &c, "s", "p", &|_| {})
            .unwrap_err()
            .to_string();
        assert!(e.contains("PATH"), "{e}");
        c.command = "cat >/dev/null; echo done".into();
        assert_eq!(complete(&home, &c, "s", "p", &|_| {}).unwrap(), "done");
        // Output streams in; stderr counts as thinking (agents' progress).
        c.command = "cat >/dev/null; echo working >&2; printf 'part '; sleep 0.3; echo two".into();
        let seen = std::cell::RefCell::new(Vec::new());
        let answer = complete(&home, &c, "s", "p", &|p| seen.borrow_mut().push(p.clone())).unwrap();
        assert_eq!(answer, "part two");
        let seen = seen.into_inner();
        assert!(seen.iter().any(|p| p.answer == "part "), "{seen:?}");
        assert!(
            seen.iter()
                .all(|p| p.thinking.is_empty() || p.thinking.trim() == "working")
        );
    }
}
