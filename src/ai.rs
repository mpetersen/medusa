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

/// Asks the AI: `system` are the instructions, `prompt` the task with its
/// content. Returns the answer (Markdown).
pub fn complete(
    home: &MedusaHome,
    config: &AiConfig,
    system: &str,
    prompt: &str,
) -> Result<String> {
    complete_with_key(api_key(home, config).as_deref(), config, system, prompt)
}

/// Like [`complete`], with the API key given (e.g. typed in the settings
/// form, not saved yet).
pub fn complete_with_key(
    key: Option<&str>,
    config: &AiConfig,
    system: &str,
    prompt: &str,
) -> Result<String> {
    if let Some(problem) = problem(config, key.is_some()) {
        bail!("{problem}");
    }
    let timeout = Duration::from_secs(u64::from(config.timeout_seconds.max(10)));
    let answer = match config.backend.as_str() {
        "openai" => openai(key, config, system, prompt, timeout)?,
        "anthropic" => anthropic(key, config, system, prompt, timeout)?,
        "command" => command(config, system, prompt, timeout)?,
        other => bail!("unknown AI backend {other:?}"),
    };
    let answer = strip_thinking(&answer);
    if answer.trim().is_empty() {
        bail!("the AI answered with an empty text");
    }
    Ok(answer.trim().to_string())
}

fn openai(
    key: Option<&str>,
    config: &AiConfig,
    system: &str,
    prompt: &str,
    timeout: Duration,
) -> Result<String> {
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
        "stream": false,
    });
    let mut request = crate::atlassian::agent_with_timeout(timeout)
        .post(&url)
        .header("Content-Type", "application/json");
    if let Some(key) = key {
        request = request.header("Authorization", &format!("Bearer {key}"));
    }
    let v = send(request, &body, &url)?;
    v["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| anyhow!("the AI's answer has no text ({})", short(&v.to_string())))
}

fn anthropic(
    key: Option<&str>,
    config: &AiConfig,
    system: &str,
    prompt: &str,
    timeout: Duration,
) -> Result<String> {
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
    });
    let request = crate::atlassian::agent_with_timeout(timeout)
        .post(&url)
        .header("Content-Type", "application/json")
        .header("x-api-key", key)
        .header("anthropic-version", "2023-06-01");
    let v = send(request, &body, &url)?;
    let text: Vec<&str> = v["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["type"] == "text")
        .filter_map(|c| c["text"].as_str())
        .collect();
    if text.is_empty() {
        bail!("the AI's answer has no text ({})", short(&v.to_string()));
    }
    Ok(text.join("\n"))
}

/// Sends a JSON request; errors carry the API's message.
fn send(
    request: ureq::RequestBuilder<ureq::typestate::WithBody>,
    body: &Value,
    url: &str,
) -> Result<Value> {
    let mut response = request
        .send_json(body)
        .map_err(|e| anyhow!("cannot reach the AI at {url}: {e} (is it running?)"))?;
    let status = response.status().as_u16();
    let text = response.body_mut().read_to_string().unwrap_or_default();
    let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        let message = value["error"]["message"]
            .as_str()
            .or_else(|| value["error"].as_str())
            .or_else(|| value["message"].as_str())
            .map(str::to_string)
            .unwrap_or_else(|| short(&text));
        bail!("the AI answered with status {status}: {message}");
    }
    if value.is_null() {
        bail!("the AI sent an unreadable answer: {}", short(&text));
    }
    Ok(value)
}

/// Runs the command (`sh -c`), the prompt on stdin, the answer on stdout.
fn command(config: &AiConfig, system: &str, prompt: &str, timeout: Duration) -> Result<String> {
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
    // Read the output while waiting (a full pipe would block the program).
    let mut stdout = child.stdout.take().context("no stdout")?;
    let mut stderr = child.stderr.take().context("no stderr")?;
    let out = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stdout.read_to_string(&mut s);
        s
    });
    let err = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    let started = Instant::now();
    let status = loop {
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
    let stdout = out.join().unwrap_or_default();
    let stderr = err.join().unwrap_or_default();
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
    Ok(stdout)
}

/// Removes a leading `<think>…</think>` block (reasoning models).
fn strip_thinking(answer: &str) -> String {
    let trimmed = answer.trim_start();
    if let Some(rest) = trimmed.strip_prefix("<think>")
        && let Some(end) = rest.find("</think>")
    {
        return rest[end + "</think>".len()..].to_string();
    }
    answer.to_string()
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
            strip_thinking("<think>hmm</think>\n\nSummary"),
            "\n\nSummary"
        );
    }

    #[test]
    fn runs_commands() {
        let dir = tempfile::tempdir().unwrap();
        let home = MedusaHome::at(dir.path());
        let mut c = config("command");
        // The prompt arrives on stdin.
        c.command = "tr a-z A-Z".into();
        assert_eq!(complete(&home, &c, "sys", "hello").unwrap(), "SYS\n\nHELLO");
        c.command = "echo oops >&2; exit 3".into();
        let e = complete(&home, &c, "s", "p").unwrap_err().to_string();
        assert!(e.contains("oops"), "{e}");
        c.command = "no-such-program-medusa".into();
        let e = complete(&home, &c, "s", "p").unwrap_err().to_string();
        assert!(e.contains("PATH"), "{e}");
        c.command = "cat >/dev/null; echo done".into();
        assert_eq!(complete(&home, &c, "s", "p").unwrap(), "done");
    }
}
