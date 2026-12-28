//! Speaks to herdr-core through `herdr-core connect`, which carries its
//! [protocol](https://github.com/herdrdev/herdr-core/blob/main/schema/README.md) over stdin and
//! stdout, and finds the core by itself.

use std::future::Future;
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

const SCREEN_TIMEOUT: Duration = Duration::from_secs(10);
const CONTROL: u32 = 0;
const DATA: u8 = 0;
const HEADER: usize = 9;
/// The protocol's own limit.
const LARGEST_FRAME: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub kind: String,
    pub message: String,
}

impl Refusal {
    pub fn new(kind: &str, message: &impl ToString) -> Self {
        Self {
            kind: kind.to_owned(),
            message: message.to_string(),
        }
    }
}

impl From<std::io::Error> for Refusal {
    fn from(error: std::io::Error) -> Self {
        Self::new("not_run", &error)
    }
}

#[cfg_attr(test, mockall::automock)]
pub trait Core: Send + Sync {
    fn call(
        &self,
        method: &'static str,
        params: Value,
    ) -> impl Future<Output = Result<Value, Refusal>> + Send;

    /// The visible part of a terminal, with its styles, which `terminal.read` leaves out.
    fn screen(
        &self,
        terminal: String,
        size: (u16, u16),
    ) -> impl Future<Output = Result<String, Refusal>> + Send;
}

pub struct Process;

#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    result: Value,
    error: Option<Failure>,
}

#[derive(Deserialize)]
struct Failure {
    message: String,
    #[serde(default)]
    data: Value,
}

struct Connection {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    /// Kills the process when the connection drops.
    _process: Child,
}

impl Connection {
    fn open() -> Result<Self, Refusal> {
        let mut process = Command::new("herdr-core")
            .arg("connect")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let piped = || Refusal::new("not_run", &"no pipe to herdr-core");
        Ok(Self {
            input: process.stdin.take().ok_or_else(piped)?,
            output: BufReader::new(process.stdout.take().ok_or_else(piped)?),
            _process: process,
        })
    }

    async fn ask(&mut self, method: &str, params: Value) -> Result<Value, Refusal> {
        let mut line = request(method, &params);
        line.push(b'\n');
        self.input.write_all(&line).await?;
        self.input.flush().await?;
        let mut answer = String::new();
        self.output.read_line(&mut answer).await?;
        if answer.is_empty() {
            return Err(Refusal::new("not_run", &"herdr-core does not answer"));
        }
        parse(answer.as_bytes())
    }

    async fn send_frame(&mut self, payload: &[u8]) -> Result<(), Refusal> {
        self.input.write_all(&frame(payload)?).await?;
        Ok(self.input.flush().await?)
    }

    async fn frame(&mut self) -> Result<(u32, u8, Vec<u8>), Refusal> {
        let mut header = [0; HEADER];
        self.output.read_exact(&mut header).await?;
        let (channel, kind, length) = read_header(header);
        if length > LARGEST_FRAME {
            return Err(Refusal::new("unreadable", &"frame too large"));
        }
        let mut payload = vec![0; length];
        self.output.read_exact(&mut payload).await?;
        Ok((channel, kind, payload))
    }

    /// The first paint of an attached terminal is its current screen, row by row.
    async fn paint(&mut self, terminal: &str, (cols, rows): (u16, u16)) -> Result<String, Refusal> {
        self.ask("hello", json!({"framed": true})).await?;
        let params = json!({"terminal": terminal, "observe": true, "cols": cols, "rows": rows});
        self.send_frame(&request("terminal.attach", &params))
            .await?;
        loop {
            let (channel, kind, payload) = self.frame().await?;
            match (channel, kind) {
                (CONTROL, DATA) => {
                    parse(&payload)?;
                }
                (_, DATA) => return Ok(String::from_utf8_lossy(&payload).into_owned()),
                _ => {}
            }
        }
    }
}

impl Core for Process {
    async fn call(&self, method: &'static str, params: Value) -> Result<Value, Refusal> {
        Connection::open()?.ask(method, params).await
    }

    async fn screen(&self, terminal: String, size: (u16, u16)) -> Result<String, Refusal> {
        let mut connection = Connection::open()?;
        tokio::time::timeout(SCREEN_TIMEOUT, connection.paint(&terminal, size))
            .await
            .map_err(|_| Refusal::new("unavailable", &"no screen in time"))?
    }
}

fn request(method: &str, params: &Value) -> Vec<u8> {
    json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
        .to_string()
        .into_bytes()
}

fn frame(payload: &[u8]) -> Result<Vec<u8>, Refusal> {
    let length =
        u32::try_from(payload.len()).map_err(|error| Refusal::new("invalid_params", &error))?;
    let mut frame = CONTROL.to_le_bytes().to_vec();
    frame.push(DATA);
    frame.extend(length.to_le_bytes());
    frame.extend(payload);
    Ok(frame)
}

fn read_header(header: [u8; HEADER]) -> (u32, u8, usize) {
    let [c0, c1, c2, c3, kind, l0, l1, l2, l3] = header;
    let length = u32::from_le_bytes([l0, l1, l2, l3]);
    (
        u32::from_le_bytes([c0, c1, c2, c3]),
        kind,
        usize::try_from(length).unwrap_or(usize::MAX),
    )
}

fn parse(answer: &[u8]) -> Result<Value, Refusal> {
    match serde_json::from_slice::<Answer>(answer) {
        Ok(Answer {
            error: Some(error), ..
        }) => Err(Refusal {
            kind: error.data["kind"].as_str().unwrap_or("unknown").to_owned(),
            message: error.message,
        }),
        Ok(answer) => Ok(answer.result),
        Err(error) => Err(Refusal::new("unreadable", &error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_keeps_the_kind_herdr_core_gives_it() {
        let answer = br#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"no terminal \"t9\"","data":{"kind":"not_found","hint":"see `hc ls --all`"}}}"#;

        let refused = parse(answer);

        assert_eq!(
            refused,
            Err(Refusal::new("not_found", &"no terminal \"t9\""))
        );
    }

    #[test]
    fn an_answer_that_is_not_json_is_refused() {
        let refused = parse(b"command not found");

        assert_eq!(refused.unwrap_err().kind, "unreadable");
    }

    #[test]
    fn a_frame_says_its_channel_its_kind_and_its_length() {
        let framed = frame(b"hello").unwrap();

        let (header, payload) = framed.split_at(HEADER);
        assert_eq!(read_header(header.try_into().unwrap()), (CONTROL, DATA, 5));
        assert_eq!(payload, b"hello");
    }
}
