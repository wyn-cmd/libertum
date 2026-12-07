//! A bridge from MCP's stdio transport to Libertum's local web server.
//!
//! Some assistants (Claude Desktop) start a program and talk to it over its standard input and
//! output instead of calling a web address. `libertum --mcp-stdio` is that program: it reads one
//! JSON-RPC message per line from standard input, posts each to the running Libertum's server
//! with the bearer token, and writes the replies, one per line, to standard output. Nothing else
//! may be written to standard output.
//!
//! It only talks to a loopback address, so the token is never sent anywhere else.

use std::collections::HashMap;
use std::io::{BufRead, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use serde_json::{Value, json};

/// How long to wait for a reply. An edit may wait for the writer to approve it (up to 120 s).
const REPLY_TIMEOUT: Duration = Duration::from_secs(150);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// A server address split into what a request needs.
struct Endpoint {
    /// `host:port`.
    authority: String,
    path: String,
}

fn parse_url(url: &str) -> Result<Endpoint, String> {
    let rest = url
        .trim()
        .strip_prefix("http://")
        .ok_or("the address must start with http://")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/mcp"),
    };
    let loopback = ["127.0.0.1:", "localhost:", "[::1]:"]
        .iter()
        .any(|prefix| authority.starts_with(prefix));
    if !loopback {
        return Err("only an address on this computer (127.0.0.1) is allowed".into());
    }
    Ok(Endpoint {
        authority: authority.to_owned(),
        path: path.to_owned(),
    })
}

struct Reply {
    status: u16,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

/// Undoes HTTP chunked transfer encoding.
fn dechunk(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(end) = data.windows(2).position(|w| w == b"\r\n") {
        let size_text = String::from_utf8_lossy(&data[..end]);
        let size_text = size_text.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size_text, 16) else {
            break;
        };
        data = &data[end + 2..];
        if size == 0 || data.len() < size {
            if size > 0 {
                out.extend_from_slice(data);
            }
            break;
        }
        out.extend_from_slice(&data[..size]);
        data = data.get(size + 2..).unwrap_or_default();
    }
    out
}

fn post(
    endpoint: &Endpoint,
    token: &str,
    session: Option<&str>,
    body: &str,
) -> std::io::Result<Reply> {
    use std::net::ToSocketAddrs;
    let addr = endpoint
        .authority
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| std::io::Error::other("no address"))?;
    let mut stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)?;
    stream.set_read_timeout(Some(REPLY_TIMEOUT))?;
    let session = session
        .map(|id| format!("Mcp-Session-Id: {id}\r\n"))
        .unwrap_or_default();
    write!(
        stream,
        "POST {} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\n\
         {session}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        endpoint.path,
        endpoint.authority,
        body.len()
    )?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| std::io::Error::other("the server sent no reply"))?;
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    let headers: HashMap<String, String> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let body = &raw[split + 4..];
    let body = if headers
        .get("transfer-encoding")
        .is_some_and(|v| v.eq_ignore_ascii_case("chunked"))
    {
        dechunk(body)
    } else {
        body.to_vec()
    };
    Ok(Reply {
        status,
        headers,
        body,
    })
}

fn error_message(id: &Value, text: &str) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": text } }).to_string()
}

/// Forwards every line of `input` to the server at `url` and writes its replies to `output`.
/// Returns an error only for a bad address; a server that cannot be reached turns into JSON-RPC
/// errors for the messages that expect an answer.
pub fn bridge(
    url: &str,
    token: &str,
    input: impl BufRead,
    mut output: impl Write,
) -> Result<(), String> {
    let endpoint = parse_url(url)?;
    let mut session: Option<String> = None;
    for line in input.lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let id = message.get("id").cloned();
        let mut emit = |text: &str| {
            let _ = writeln!(output, "{text}");
            let _ = output.flush();
        };
        match post(&endpoint, token, session.as_deref(), line) {
            Err(error) => {
                if let Some(id) = &id {
                    emit(&error_message(
                        id,
                        &format!(
                            "Libertum is not reachable ({error}). Open Libertum and switch on \
                             Developer mode and MCP connectors in Settings."
                        ),
                    ));
                }
            }
            Ok(reply) => {
                if let Some(value) = reply.headers.get("mcp-session-id") {
                    session = Some(value.clone());
                }
                match reply.status {
                    202 | 204 => {}
                    200 => {
                        let text = String::from_utf8_lossy(&reply.body);
                        let sse = reply
                            .headers
                            .get("content-type")
                            .is_some_and(|t| t.contains("event-stream"));
                        if sse {
                            for data in text.lines().filter_map(|l| l.strip_prefix("data:")) {
                                let data = data.trim();
                                if serde_json::from_str::<Value>(data).is_ok() {
                                    emit(data);
                                }
                            }
                        } else if let Ok(value) = serde_json::from_str::<Value>(text.trim()) {
                            emit(&value.to_string());
                        }
                    }
                    status => {
                        if let Some(id) = &id {
                            let why = if status == 401 {
                                "Libertum refused the token. Press New token or Copy token in Settings, or restart this connection"
                                    .to_owned()
                            } else {
                                format!("Libertum answered with HTTP status {status}")
                            };
                            emit(&error_message(id, &why));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Runs the bridge on standard input and output.
pub fn run_stdio(url: &str, token: &str) -> Result<(), String> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    bridge(url, token, stdin.lock(), stdout.lock())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Host;
    use crate::protocol::{ClientInfo, HostResult, Reply as HostReply, Request};
    use crate::server::{RunningServer, new_token};
    use std::sync::Arc;

    struct NoDocuments;

    impl Host for NoDocuments {
        fn request(&self, _client: &ClientInfo, request: Request) -> HostResult {
            match request {
                Request::ListDocuments => Ok(HostReply::Documents(Vec::new())),
                _ => Err(crate::protocol::HostError::NoDocument),
            }
        }
    }

    fn lines(output: &[u8]) -> Vec<Value> {
        String::from_utf8_lossy(output)
            .lines()
            .map(|l| serde_json::from_str(l).expect("one JSON message per line"))
            .collect()
    }

    #[test]
    fn a_session_is_carried_through_the_bridge() {
        let token = new_token().expect("token");
        let server = RunningServer::start_with_token(Arc::new(NoDocuments), 0, token.clone())
            .expect("start");
        let input = [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"bridge-test","version":"1"}}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_documents","arguments":{}}}"#,
        ]
        .join("\n");
        let mut output = Vec::new();
        bridge(&server.url(), &token, input.as_bytes(), &mut output).expect("bridge");
        let replies = lines(&output);
        assert_eq!(
            replies.len(),
            3,
            "the notification has no reply: {replies:?}"
        );
        assert_eq!(replies[0]["id"], 1);
        assert_eq!(replies[0]["result"]["serverInfo"]["name"], "libertum");
        assert_eq!(replies[1]["id"], 2);
        let names: Vec<&str> = replies[1]["result"]["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert!(names.contains(&"format_range") && names.contains(&"set_header_footer"));
        assert_eq!(replies[2]["id"], 3);
        assert!(
            replies[2]["result"]["content"][0]["text"]
                .as_str()
                .is_some_and(|t| t.contains("documents"))
        );
    }

    #[test]
    fn a_wrong_token_or_a_missing_server_is_an_error_the_client_can_read() {
        let token = new_token().expect("token");
        let server =
            RunningServer::start_with_token(Arc::new(NoDocuments), 0, token).expect("start");
        let call = r#"{"jsonrpc":"2.0","id":7,"method":"tools/list"}"#;
        let mut output = Vec::new();
        bridge(&server.url(), "not-the-token", call.as_bytes(), &mut output).expect("bridge");
        let replies = lines(&output);
        assert_eq!(replies[0]["id"], 7);
        assert!(
            replies[0]["error"]["message"]
                .as_str()
                .unwrap_or("")
                .contains("token")
        );
        let url = server.url();
        drop(server);
        let mut output = Vec::new();
        bridge(&url, "x", call.as_bytes(), &mut output).expect("bridge");
        let replies = lines(&output);
        assert!(
            replies[0]["error"]["message"]
                .as_str()
                .unwrap_or("")
                .contains("not reachable")
        );
    }

    #[test]
    fn only_a_loopback_address_is_accepted() {
        assert!(parse_url("http://127.0.0.1:49821/mcp").is_ok());
        assert!(parse_url("http://localhost:1/mcp").is_ok());
        assert!(parse_url("http://example.com:80/mcp").is_err());
        assert!(parse_url("https://127.0.0.1:1/mcp").is_err());
        assert!(parse_url("http://127.0.0.1.evil.com:80/mcp").is_err());
    }

    #[test]
    fn chunked_bodies_are_joined() {
        assert_eq!(
            dechunk(b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n"),
            b"hello world"
        );
    }
}
